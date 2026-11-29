//! `evr.dll`: Enhanced Video Renderer (EVR) video sample creation.
//!
//! Implements `MFCreateVideoSampleFromSurface`, returning a real ref-counted
//! `IMFSample` + `IMFAttributes` + `IMFDesiredSample` + `IMFTrackedSample`
//! COM object whose optional surface buffer exposes `IMFMediaBuffer`,
//! `IMF2DBuffer2`, `IMFDXGIBuffer`, and `IMFGetService` (`MR_BUFFER_SERVICE`).

use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, guid, read_guid,
    register_vtable, warn_qi_failed_once, write_null_out, Guid, IID_IUnknown,
};
use crate::d3d11::types::{IID_ID3D11Texture2D, IID_IDXGISurface};
use crate::misc::mfplat::sample::{fill_sample_slots, SampleObj};
use crate::misc::mfplat::{
    IID_IMFAttributes, IID_IMFSample, MFCreateAsyncResult, MFCreateDXGISurfaceBuffer,
    MFInvokeCallback, MF_E_NOTACCEPTING, MF_E_NOT_INITIALIZED,
};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, FALSE, HRESULT, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

/// `IID_IMFDesiredSample` (`evr.h`).
pub const IID_IMFDesiredSample: Guid = guid("56c294d0-753e-4260-8d61-a3d8820b1d54");
/// `IID_IMFTrackedSample` (`mfidl.h`).
pub const IID_IMFTrackedSample: Guid = guid("245bf8e9-0755-40f7-88a5-ae0f18d55e17");

struct TrackedAllocator {
    callback: usize, // AddRef'd IMFAsyncCallback*
    state: usize,    // AddRef'd IUnknown* (unless `state_is_self`, to avoid a refcount cycle)
    state_is_self: bool,
}

#[derive(Default)]
struct VideoSampleExtra {
    desired: Option<(i64, i64)>,
    allocator: Option<TrackedAllocator>,
}

impl Drop for VideoSampleExtra {
    fn drop(&mut self) {
        if let Some(alloc) = self.allocator.take() {
            unsafe {
                if alloc.callback != 0 {
                    com_call_release(alloc.callback as *mut c_void);
                }
                if !alloc.state_is_self && alloc.state != 0 {
                    com_call_release(alloc.state as *mut c_void);
                }
            }
        }
    }
}

#[repr(C)]
struct VideoSampleObj {
    /// Offset 0: `IMFSample` + `IMFAttributes` + canonical `IUnknown`.
    base: SampleObj,
    vtbl_desired: *const usize,
    vtbl_tracked: *const usize,
    evr: Mutex<VideoSampleExtra>,
}

const OFFSET_DESIRED: usize = std::mem::offset_of!(VideoSampleObj, vtbl_desired);
const OFFSET_TRACKED: usize = std::mem::offset_of!(VideoSampleObj, vtbl_tracked);

#[inline]
unsafe fn vsample_from_offset<'a>(this: usize, off: usize) -> Option<&'a VideoSampleObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const VideoSampleObj))
    }
}

unsafe fn vsample_qi_inner(
    obj: &VideoSampleObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const VideoSampleObj as usize;
    if iid == IID_IUnknown || iid == IID_IMFAttributes || iid == IID_IMFSample {
        obj.base.hdr.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_IMFDesiredSample {
        obj.base.hdr.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + OFFSET_DESIRED) as *mut c_void);
        S_OK
    } else if iid == IID_IMFTrackedSample {
        obj.base.hdr.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + OFFSET_TRACKED) as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("EVRVideoSample", &iid);
        E_NOINTERFACE
    }
}

unsafe fn vsample_release_inner(base_ptr: *mut VideoSampleObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let obj = &*base_ptr;
    let prev = obj.base.hdr.refs.fetch_sub(1, Ordering::Release);
    if prev != 1 {
        return prev.saturating_sub(1);
    }
    std::sync::atomic::fence(Ordering::Acquire);

    // If an IMFTrackedSample allocator was registered, hand the sample back to it
    // asynchronously instead of destroying it immediately.
    let alloc = obj
        .evr
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allocator
        .take();
    if let Some(alloc) = alloc {
        // Restore a temporary ref so MFCreateAsyncResult can AddRef `this` safely.
        obj.base.hdr.refs.store(1, Ordering::Release);
        let state_ptr = if alloc.state_is_self {
            base_ptr as *mut c_void
        } else {
            alloc.state as *mut c_void
        };
        let mut ar: *mut c_void = std::ptr::null_mut();
        let hr = MFCreateAsyncResult(
            base_ptr as *mut c_void,
            alloc.callback as *mut c_void,
            state_ptr,
            &mut ar,
        );
        if alloc.callback != 0 {
            com_call_release(alloc.callback as *mut c_void);
        }
        if !alloc.state_is_self && alloc.state != 0 {
            com_call_release(alloc.state as *mut c_void);
        }
        if hr >= 0 && !ar.is_null() {
            let _ = MFInvokeCallback(ar);
            com_call_release(ar);
            // Release our temporary ref; if MFInvokeCallback succeeded, `ar` keeps the sample
            // alive until the allocator callback finishes, otherwise this drops it cleanly.
            vsample_release_inner(base_ptr);
        } else {
            drop(Box::from_raw(base_ptr));
        }
        return 0;
    }

    drop(Box::from_raw(base_ptr));
    0
}

// Primary IMFSample QI / Release overrides
unsafe extern "win64" fn vsample_primary_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = vsample_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    vsample_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn vsample_primary_release(this: usize) -> u32 {
    vsample_release_inner(this as *mut VideoSampleObj)
}

// Secondary IMFDesiredSample (slots 0..6)
unsafe extern "win64" fn desired_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = vsample_from_offset(this, OFFSET_DESIRED) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    vsample_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn desired_add_ref(this: usize) -> u32 {
    let Some(obj) = vsample_from_offset(this, OFFSET_DESIRED) else {
        return 0;
    };
    obj.base.hdr.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn desired_release(this: usize) -> u32 {
    if this < OFFSET_DESIRED {
        return 0;
    }
    vsample_release_inner((this - OFFSET_DESIRED) as *mut VideoSampleObj)
}

unsafe extern "win64" fn desired_get_time_and_dur(
    this: usize,
    phns_time: *mut i64,
    phns_dur: *mut i64,
) -> HRESULT {
    if phns_time.is_null() || phns_dur.is_null() {
        return E_POINTER;
    }
    let Some(obj) = vsample_from_offset(this, OFFSET_DESIRED) else {
        return E_INVALIDARG;
    };
    match obj.evr.lock().unwrap_or_else(|e| e.into_inner()).desired {
        Some((t, d)) => {
            std::ptr::write_unaligned(phns_time, t);
            std::ptr::write_unaligned(phns_dur, d);
            S_OK
        }
        None => MF_E_NOT_INITIALIZED,
    }
}

unsafe extern "win64" fn desired_set_time_and_dur(this: usize, hns_time: i64, hns_dur: i64) {
    let Some(obj) = vsample_from_offset(this, OFFSET_DESIRED) else {
        return;
    };
    obj.evr.lock().unwrap_or_else(|e| e.into_inner()).desired = Some((hns_time, hns_dur));
}

unsafe extern "win64" fn desired_clear(this: usize) {
    let Some(obj) = vsample_from_offset(this, OFFSET_DESIRED) else {
        return;
    };
    obj.evr.lock().unwrap_or_else(|e| e.into_inner()).desired = None;
    obj.base.clear_metadata();
    // IMFAttributes::DeleteAllItems is vtable slot 20 on the primary interface.
    let base_ptr = (this - OFFSET_DESIRED) as *mut c_void;
    let _ = com_call_slot(base_ptr, 20, 0, 0, 0);
}

// Secondary IMFTrackedSample (slots 0..4)
unsafe extern "win64" fn tracked_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = vsample_from_offset(this, OFFSET_TRACKED) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    vsample_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn tracked_add_ref(this: usize) -> u32 {
    let Some(obj) = vsample_from_offset(this, OFFSET_TRACKED) else {
        return 0;
    };
    obj.base.hdr.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn tracked_release(this: usize) -> u32 {
    if this < OFFSET_TRACKED {
        return 0;
    }
    vsample_release_inner((this - OFFSET_TRACKED) as *mut VideoSampleObj)
}

unsafe extern "win64" fn tracked_set_allocator(
    this: usize,
    p_sample_allocator: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(obj) = vsample_from_offset(this, OFFSET_TRACKED) else {
        return E_INVALIDARG;
    };
    // Per IMFTrackedSample::SetAllocator, fail with MF_E_NOTACCEPTING if the sample already
    // has an owner; another allocator may only be registered after the callback has fired.
    {
        let extra = obj.evr.lock().unwrap_or_else(|e| e.into_inner());
        if extra.allocator.is_some() {
            return MF_E_NOTACCEPTING;
        }
    }
    if p_sample_allocator.is_null() {
        return S_OK;
    }

    let base_addr = this - OFFSET_TRACKED;
    com_call_add_ref(p_sample_allocator);
    // Detect the common pattern where callers pass the sample itself as `pUnkState`
    // so we do not create a self-reference cycle preventing Release from reaching 0.
    let mut state_is_self = false;
    let mut retained_state = 0usize;
    if !punk_state.is_null() {
        let mut state_unk: *mut c_void = std::ptr::null_mut();
        if com_call_qi(punk_state, &IID_IUnknown, &mut state_unk) == S_OK && !state_unk.is_null() {
            let same = state_unk as usize == base_addr;
            com_call_release(state_unk);
            if same {
                state_is_self = true;
            } else {
                com_call_add_ref(punk_state);
                retained_state = punk_state as usize;
            }
        } else {
            com_call_add_ref(punk_state);
            retained_state = punk_state as usize;
        }
    }
    let new_alloc = TrackedAllocator {
        callback: p_sample_allocator as usize,
        state: retained_state,
        state_is_self,
    };

    let rejected = {
        let mut extra = obj.evr.lock().unwrap_or_else(|e| e.into_inner());
        if extra.allocator.is_some() {
            Some(new_alloc)
        } else {
            extra.allocator = Some(new_alloc);
            None
        }
    };
    if let Some(alloc) = rejected {
        if alloc.callback != 0 {
            com_call_release(alloc.callback as *mut c_void);
        }
        if !alloc.state_is_self && alloc.state != 0 {
            com_call_release(alloc.state as *mut c_void);
        }
        return MF_E_NOTACCEPTING;
    }
    S_OK
}

fn vsample_primary_vtable() -> &'static [usize; 47] {
    static VTBL: OnceLock<[usize; 47]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable(fill_sample_slots::<VideoSampleObj>(
            vsample_primary_qi as *const () as usize,
            Some(vsample_primary_release as *const () as usize),
        ))
    })
}

fn desired_vtable() -> &'static [usize; 6] {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            desired_qi as *const () as usize,
            desired_add_ref as *const () as usize,
            desired_release as *const () as usize,
            desired_get_time_and_dur as *const () as usize,
            desired_set_time_and_dur as *const () as usize,
            desired_clear as *const () as usize,
        ])
    })
}

fn tracked_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            tracked_qi as *const () as usize,
            tracked_add_ref as *const () as usize,
            tracked_release as *const () as usize,
            tracked_set_allocator as *const () as usize,
        ])
    })
}

/// `HRESULT MFCreateVideoSampleFromSurface(IUnknown *pUnkSurface, IMFSample **ppSample)`
pub unsafe extern "win64" fn MFCreateVideoSampleFromSurface(
    p_unk_surface: *mut c_void,
    pp_sample: *mut *mut c_void,
) -> HRESULT {
    if pp_sample.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sample);

    // If a surface was supplied, wrap it in a surface buffer first so we fail cleanly
    // without allocating the sample if the surface pointer is unusable.
    let mut surf_buf: *mut c_void = std::ptr::null_mut();
    if !p_unk_surface.is_null() {
        let mut hr = MFCreateDXGISurfaceBuffer(
            &IID_IDXGISurface,
            p_unk_surface,
            0,
            FALSE,
            &mut surf_buf,
        );
        if hr < 0 {
            hr = MFCreateDXGISurfaceBuffer(
                &IID_ID3D11Texture2D,
                p_unk_surface,
                0,
                FALSE,
                &mut surf_buf,
            );
        }
        if hr < 0 {
            hr = MFCreateDXGISurfaceBuffer(
                &IID_IUnknown,
                p_unk_surface,
                0,
                FALSE,
                &mut surf_buf,
            );
        }
        if hr < 0 {
            return hr;
        }
    }

    let obj = Box::new(VideoSampleObj {
        base: SampleObj::new_with_vtable(vsample_primary_vtable().as_ptr()),
        vtbl_desired: desired_vtable().as_ptr(),
        vtbl_tracked: tracked_vtable().as_ptr(),
        evr: Mutex::new(VideoSampleExtra::default()),
    });
    let sample_ptr = Box::into_raw(obj) as *mut c_void;

    if !surf_buf.is_null() {
        // IMFSample::AddBuffer is vtable slot 42.
        let add_hr = com_call_slot(sample_ptr, 42, surf_buf as u64, 0, 0);
        com_call_release(surf_buf);
        if add_hr < 0 {
            com_call_release(sample_ptr);
            return add_hr;
        }
    }

    std::ptr::write_unaligned(pp_sample, sample_ptr);
    S_OK
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::mfplat::{
        IID_IMFAsyncCallback, IID_IMFDXGIBuffer, IID_IMFGetService, MFCreateAttributes,
        MR_BUFFER_SERVICE, MF_E_UNSUPPORTED_SERVICE,
    };
    use std::sync::atomic::AtomicU32;
    use std::sync::{Arc, Condvar};

    unsafe fn vslot<F: Copy>(obj: *mut c_void, idx: usize) -> F {
        let vt = std::ptr::read_unaligned(obj as *const *const usize);
        std::mem::transmute_copy(&std::ptr::read_unaligned(vt.add(idx)))
    }

    #[test]
    fn video_sample_null_surface_desired_and_tracked_lifecycle() {
        unsafe {
            assert!(crate::lookup("evr.dll", "MFCreateVideoSampleFromSurface").is_some());

            // 1. NULL surface creates an empty IMFSample exposing IMFDesiredSample & IMFTrackedSample.
            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateVideoSampleFromSurface(std::ptr::null_mut(), &mut sample), S_OK);
            assert!(!sample.is_null());

            let get_buf_cnt: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                vslot(sample, 39);
            let mut cnt = 99u32;
            assert_eq!(get_buf_cnt(sample, &mut cnt), S_OK);
            assert_eq!(cnt, 0);

            // IMFDesiredSample round-trip + Clear()
            let mut desired: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(sample, &IID_IMFDesiredSample, &mut desired), S_OK);
            assert_ne!(desired, sample);
            let get_des: unsafe extern "win64" fn(*mut c_void, *mut i64, *mut i64) -> HRESULT =
                vslot(desired, 3);
            let set_des: unsafe extern "win64" fn(*mut c_void, i64, i64) = vslot(desired, 4);
            let clear_des: unsafe extern "win64" fn(*mut c_void) = vslot(desired, 5);

            let (mut t, mut d) = (0i64, 0i64);
            assert_eq!(get_des(desired, &mut t, &mut d), MF_E_NOT_INITIALIZED);
            set_des(desired, 123_456, 333_333);
            assert_eq!(get_des(desired, &mut t, &mut d), S_OK);
            assert_eq!((t, d), (123_456, 333_333));

            // Set an attribute and verify Clear() removes it too.
            let set_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, u32) -> HRESULT =
                vslot(sample, 21);
            let get_cnt: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                vslot(sample, 30);
            let k = guid("12345678-1234-1234-1234-123456789abc");
            assert_eq!(set_u32(sample, &k, 7), S_OK);
            clear_des(desired);
            assert_eq!(get_des(desired, &mut t, &mut d), MF_E_NOT_INITIALIZED);
            let mut acnt = 99u32;
            assert_eq!(get_cnt(sample, &mut acnt), S_OK);
            assert_eq!(acnt, 0);

            // COM identity check back to IUnknown
            let mut unk: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(desired, &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(unk, sample);
            com_call_release(unk);
            com_call_release(desired);

            // IMFTrackedSample::SetAllocator with `pUnkState == sample` (self-state pattern!)
            #[repr(C)]
            struct AllocCb {
                vtbl: *const usize,
                refs: AtomicU32,
                notified: Arc<(Mutex<Option<(usize, usize)>>, Condvar)>,
            }
            unsafe extern "win64" fn acb_qi(
                this: usize,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                write_null_out(ppv);
                let g = read_guid(riid).unwrap();
                if g == IID_IUnknown || g == IID_IMFAsyncCallback {
                    let cb = &*(this as *const AllocCb);
                    cb.refs.fetch_add(1, Ordering::Relaxed);
                    std::ptr::write_unaligned(ppv, this as *mut c_void);
                    return S_OK;
                }
                E_NOINTERFACE
            }
            unsafe extern "win64" fn acb_add_ref(this: usize) -> u32 {
                (&*(this as *const AllocCb)).refs.fetch_add(1, Ordering::Relaxed) + 1
            }
            unsafe extern "win64" fn acb_release(this: usize) -> u32 {
                let cb = &*(this as *const AllocCb);
                let prev = cb.refs.fetch_sub(1, Ordering::Release);
                if prev == 1 {
                    std::sync::atomic::fence(Ordering::Acquire);
                    drop(Box::from_raw(this as *mut AllocCb));
                    0
                } else {
                    prev.saturating_sub(1)
                }
            }
            unsafe extern "win64" fn acb_get_params(
                _this: usize,
                _f: *mut u32,
                _q: *mut u32,
            ) -> HRESULT {
                crate::types::E_NOTIMPL
            }
            unsafe extern "win64" fn acb_invoke(this: usize, ar: *mut c_void) -> HRESULT {
                let cb = &*(this as *const AllocCb);
                let mut got_obj: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_slot(ar, 6, (&mut got_obj as *mut *mut c_void) as u64, 0, 0), S_OK);
                let get_st_no_ref: unsafe extern "win64" fn(*mut c_void) -> *mut c_void = vslot(ar, 7);
                let st = get_st_no_ref(ar) as usize;
                let (m, cv) = &*cb.notified;
                *m.lock().unwrap() = Some((got_obj as usize, st));
                cv.notify_all();
                S_OK
            }
            static ACB_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let vtbl = ACB_VTBL.get_or_init(|| {
                register_vtable([
                    acb_qi as *const () as usize,
                    acb_add_ref as *const () as usize,
                    acb_release as *const () as usize,
                    acb_get_params as *const () as usize,
                    acb_invoke as *const () as usize,
                ])
            });
            let notified = Arc::new((Mutex::new(None), Condvar::new()));
            let cb = Box::into_raw(Box::new(AllocCb {
                vtbl: vtbl.as_ptr(),
                refs: AtomicU32::new(1),
                notified: Arc::clone(&notified),
            })) as *mut c_void;

            let notified2 = Arc::new((Mutex::new(None), Condvar::new()));
            let cb2 = Box::into_raw(Box::new(AllocCb {
                vtbl: vtbl.as_ptr(),
                refs: AtomicU32::new(1),
                notified: Arc::clone(&notified2),
            })) as *mut c_void;

            let mut tracked: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(sample, &IID_IMFTrackedSample, &mut tracked), S_OK);
            let set_alloc: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT =
                vslot(tracked, 3);
            assert_eq!(set_alloc(tracked, cb, sample), S_OK);

            // Second registration while an owner is active must fail with MF_E_NOTACCEPTING
            // without displacing the original owner or leaking `cb2`.
            assert_eq!(set_alloc(tracked, cb2, std::ptr::null_mut()), MF_E_NOTACCEPTING);
            assert_eq!(set_alloc(tracked, std::ptr::null_mut(), std::ptr::null_mut()), MF_E_NOTACCEPTING);
            assert_eq!((*(cb2 as *const AllocCb)).refs.load(Ordering::Acquire), 1);
            com_call_release(tracked);

            // Releasing last external ref must invoke the original tracked allocator (`cb`, not `cb2`).
            let expected_sample = sample as usize;
            assert_eq!(com_call_release(sample), 0);

            let (recycled_obj, got_state) = {
                let (m, cv) = &*notified;
                let mut g = m.lock().unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while g.is_none() {
                    let rem = deadline.saturating_duration_since(std::time::Instant::now());
                    assert!(!rem.is_zero(), "timed out waiting for IMFTrackedSample allocator callback");
                    let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                    g = ng;
                }
                g.take().unwrap()
            };
            assert_eq!(recycled_obj, expected_sample);
            assert_eq!(got_state, expected_sample);
            assert!(notified2.0.lock().unwrap().is_none());

            // Now that the first callback has fired and cleared ownership, registering `cb2` succeeds!
            let recycled_sample = recycled_obj as *mut c_void;
            let mut tracked2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(recycled_sample, &IID_IMFTrackedSample, &mut tracked2), S_OK);
            assert_eq!(set_alloc(tracked2, cb2, recycled_sample), S_OK);
            com_call_release(tracked2);
            // Release our recycled reference; once the work queue also releases `ar`, refcount
            // reaches 0 and `cb2` receives the sample.
            com_call_release(recycled_sample);

            let (recycled_obj2, got_state2) = {
                let (m, cv) = &*notified2;
                let mut g = m.lock().unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while g.is_none() {
                    let rem = deadline.saturating_duration_since(std::time::Instant::now());
                    assert!(!rem.is_zero(), "timed out waiting for second IMFTrackedSample allocator callback");
                    let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                    g = ng;
                }
                g.take().unwrap()
            };
            assert_eq!(recycled_obj2, expected_sample);
            assert_eq!(got_state2, expected_sample);
            com_call_release(recycled_obj2 as *mut c_void);
            com_call_release(cb2);
            com_call_release(cb);
        }
    }

    #[test]
    fn video_sample_from_surface_exposes_mr_buffer_service_and_dxgi_buffer() {
        unsafe {
            // Wrap any COM surface object (here an IMFAttributes stand-in for a D3D surface).
            let mut fake_surf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateAttributes(&mut fake_surf, 2), S_OK);

            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateVideoSampleFromSurface(fake_surf, &mut sample), S_OK);

            let get_by_idx: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
                vslot(sample, 40);
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_by_idx(sample, 0, &mut buf), S_OK);
            assert!(!buf.is_null());

            // IMFGetService::GetService(MR_BUFFER_SERVICE, IID_IMFAttributes) recovers `fake_surf`.
            let mut svc: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(buf, &IID_IMFGetService, &mut svc), S_OK);
            let get_svc: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = vslot(svc, 3);
            let mut got_surf: *mut c_void = std::ptr::null_mut();
            let bogus_svc = guid("00000000-0000-0000-0000-000000000001");
            assert_eq!(
                get_svc(svc, &bogus_svc, &IID_IUnknown, &mut got_surf),
                MF_E_UNSUPPORTED_SERVICE
            );
            assert_eq!(
                get_svc(svc, &MR_BUFFER_SERVICE, &IID_IMFAttributes, &mut got_surf),
                S_OK
            );
            assert_eq!(got_surf, fake_surf);
            com_call_release(got_surf);
            com_call_release(svc);

            // IMFDXGIBuffer::GetResource also recovers `fake_surf`.
            let mut dxgi_buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(buf, &IID_IMFDXGIBuffer, &mut dxgi_buf), S_OK);
            let get_res: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
                vslot(dxgi_buf, 3);
            let mut got_res: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_res(dxgi_buf, &IID_IUnknown, &mut got_res), S_OK);
            assert_eq!(got_res, fake_surf);
            com_call_release(got_res);
            com_call_release(dxgi_buf);

            com_call_release(buf);
            com_call_release(sample);
            assert_eq!(com_call_release(fake_surf), 0);
        }
    }
}
