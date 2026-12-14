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
    register_vtable, warn_qi_failed_once, write_null_out, ComPtr, Guid, IID_IUnknown,
};
use crate::d3d11::types::{IID_ID3D11Texture2D, IID_IDXGISurface};
use crate::misc::mfplat::representations::VideoFormat;
use crate::misc::mfplat::video_formats::SampleLease;
use crate::misc::mfplat::sample::{fill_sample_slots, SampleObj};
use crate::misc::mfplat::{
    IID_IMFAttributes, IID_IMFSample, MFCreateAsyncResult, MFCreateDXGISurfaceBuffer,
    MFInvokeCallback, MF_E_NOTACCEPTING, MF_E_NOT_INITIALIZED,
};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, FALSE, HRESULT, S_OK};

mod retail;
pub use retail::MFCreateVideoPresenter2;
// @exports MFCreateVideoPresenter2

// EVR forwards these image helpers to mfplat in Wine 12.0-rc2 evr.spec.
#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    // Windows 7 and later expose this helper through both DLLs (mfapi.h).
    crate::Export { name: "MFInitVideoFormat", ptr: crate::Ptr(crate::misc::mfplat::MFInitVideoFormat as *const ()) },
    crate::Export { name: "MFCreateDXSurfaceBuffer", ptr: crate::Ptr(crate::misc::mfplat::video_formats::MFCreateDXSurfaceBuffer as *const ()) },
    crate::Export { name: "MFCreateVideoMediaType", ptr: crate::Ptr(crate::misc::mfplat::MFCreateVideoMediaType as *const ()) },
    crate::Export { name: "MFCreateVideoMediaTypeFromSubtype", ptr: crate::Ptr(crate::misc::mfplat::MFCreateVideoMediaTypeFromSubtype as *const ()) },
    crate::Export { name: "MFCreateVideoMediaTypeFromVideoInfoHeader", ptr: crate::Ptr(crate::misc::mfplat::MFCreateVideoMediaTypeFromVideoInfoHeader as *const ()) },
    crate::Export { name: "MFCopyImage", ptr: crate::Ptr(crate::misc::mfplat::MFCopyImage as *const ()) },
    crate::Export { name: "MFGetPlaneSize", ptr: crate::Ptr(crate::misc::mfplat::MFGetPlaneSize as *const ()) },
    crate::Export { name: "MFGetStrideForBitmapInfoHeader", ptr: crate::Ptr(crate::misc::mfplat::MFGetStrideForBitmapInfoHeader as *const ()) },
];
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
    lease: Option<SampleLease>,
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
    } else if iid == IID_IMFDesiredSample && !obj.vtbl_desired.is_null() {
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

    let (alloc, lease) = {
        let mut extra = obj.evr.lock().unwrap_or_else(|e| e.into_inner());
        if extra.lease.is_some() {
            extra.desired = None;
        }
        (extra.allocator.take(), extra.lease.take())
    };
    if let Some(lease) = lease {
        // Transfer the final reference into the allocator's free queue.
        // Nothing may touch the object after recycle, which can invoke a
        // callback, check the same sample back out, or free a stale lease.
        obj.base.hdr.refs.store(1, Ordering::Release);
        obj.base.clear_metadata();
        let _ = com_call_slot(base_ptr.cast(), 20, 0, 0, 0); // DeleteAllItems
        lease.recycle(ComPtr::from_raw(base_ptr.cast()).unwrap());
        return 0;
    }

    // A caller-owned IMFTrackedSample callback uses the MF work queue.
    if let Some(alloc) = alloc {
        // Restore a temporary ref so MFCreateAsyncResult can AddRef `this` safely.
        obj.base.hdr.refs.store(1, Ordering::Release);
        let mut ar: *mut c_void = std::ptr::null_mut();
        let hr = MFCreateAsyncResult(
            base_ptr as *mut c_void,
            alloc.callback as *mut c_void,
            alloc.state as *mut c_void,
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
        if extra.allocator.is_some() || extra.lease.is_some() {
            return MF_E_NOTACCEPTING;
        }
    }
    if p_sample_allocator.is_null() {
        return S_OK;
    }

    let base_addr = this - OFFSET_TRACKED;
    com_call_add_ref(p_sample_allocator);
    // IMFAsyncResult must return exactly the state interface passed in.
    // Any of our embedded interfaces lives as long as the sample and an
    // extra reference here would prevent the last Release from firing.
    // Retain independent objects, including external COM tear-offs.
    let state = punk_state as usize;
    let state_is_self = state == base_addr
        || state == this
        || (!obj.vtbl_desired.is_null() && state == base_addr + OFFSET_DESIRED);
    if !punk_state.is_null() && !state_is_self {
        com_call_add_ref(punk_state);
    }
    let new_alloc = TrackedAllocator {
        callback: p_sample_allocator as usize,
        state,
        state_is_self,
    };

    let rejected = {
        let mut extra = obj.evr.lock().unwrap_or_else(|e| e.into_inner());
        if extra.allocator.is_some() || extra.lease.is_some() {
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

pub unsafe extern "win64" fn MFCreateVideoSampleAllocator(
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    crate::misc::mfplat::video_formats::create_allocator(riid, out, false)
}

// EVR exposes IMFDesiredSample. The MFplat tracked sample has the same
// lifetime and IMFSample implementation, but omits this optional interface.
pub(crate) fn new_video_sample(expose_desired: bool) -> ComPtr {
    let obj = Box::new(VideoSampleObj {
        base: SampleObj::new_with_vtable(vsample_primary_vtable().as_ptr()),
        vtbl_desired: if expose_desired {
            desired_vtable().as_ptr()
        } else {
            std::ptr::null()
        },
        vtbl_tracked: tracked_vtable().as_ptr(),
        evr: Mutex::new(VideoSampleExtra::default()),
    });
    // Box always returns a non-null, initially owned COM reference.
    unsafe { ComPtr::from_raw(Box::into_raw(obj).cast()).unwrap() }
}

/// The allocator exclusively owns a sample returned by new_video_sample.
pub(crate) unsafe fn attach_sample_lease(sample: *mut c_void, lease: SampleLease) {
    let obj = &*sample.cast::<VideoSampleObj>();
    let mut extra = obj.evr.lock().unwrap_or_else(|e| e.into_inner());
    debug_assert!(extra.lease.is_none() && extra.allocator.is_none());
    extra.lease = Some(lease);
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
        // Probe a different surface family only if this interface is
        // absent. In particular, preserve IDXGISurface::GetDesc failures.
        if hr == E_NOINTERFACE {
            hr = MFCreateDXGISurfaceBuffer(
                &IID_ID3D11Texture2D,
                p_unk_surface,
                0,
                FALSE,
                &mut surf_buf,
            );
        }
        if hr == E_NOINTERFACE {
            // A D3D9 surface has its own pitched LockRect contract. A
            // failed descriptor or unsupported pixel format must propagate
            // instead of falling through to an untyped DXGI wrapper.
            hr = crate::misc::mfplat::video_formats::MFCreateDXSurfaceBuffer(
                &crate::misc::d3d9::IID_IDirect3DSurface9,
                p_unk_surface,
                FALSE,
                &mut surf_buf,
            );
        }
        if hr == E_NOINTERFACE {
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

    let sample_ptr = new_video_sample(true).into_raw();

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
// EVR Presenter, Video Display Control & Video Mixer
// Based on Wine 11.23 dlls/evr/presenter.c & dlls/evr/mixer.c (LGPL-2.1-or-later)
// ============================================================================

/// `IID_IMFVideoPresenter` (`evr.idl`).
pub const IID_IMFVideoPresenter: Guid = guid("29aff080-182a-4a5d-af3b-448f3a6346cb");
/// `IID_IMFVideoRenderer` (`evr.idl`).
pub const IID_IMFVideoRenderer: Guid = guid("dfdfd197-a9ca-43d8-b341-6af3503792cd");
/// `IID_IMFVideoDisplayControl` (`evr.idl`).
pub const IID_IMFVideoDisplayControl: Guid = guid("a490b1e4-ab84-4d31-a1b2-181e03b1077a");
/// `IID_IMFVideoMixerControl` (`evr.idl`).
pub const IID_IMFVideoMixerControl: Guid = guid("a5c6c53f-c202-4aa5-9695-175ba8c508a5");
/// `IID_IMFVideoMixerControl2` (`evr.idl`).
pub const IID_IMFVideoMixerControl2: Guid = guid("8459616d-966e-4930-b658-54fa7e5a16d3");
/// `IID_IMFVideoDeviceID` (`evr.idl`).
pub const IID_IMFVideoDeviceID: Guid = guid("a38d9567-5a9c-4f3c-b293-8eb415b279ba");
/// `IID_IMFTopologyServiceLookup` (`evr.idl`).
pub const IID_IMFTopologyServiceLookup: Guid = guid("fa993889-4383-415a-a930-dd472a8cf6f7");
/// `IID_IMFTopologyServiceLookupClient` (`evr.idl`).
pub const IID_IMFTopologyServiceLookupClient: Guid = guid("fa99388a-4383-415a-a930-dd472a8cf6f7");

/// EVR service GUIDs (`evr.idl`).
pub const MR_VIDEO_RENDER_SERVICE: Guid = guid("1092a86c-ab1a-459a-a336-831fbc4d11ff");
pub const MR_VIDEO_MIXER_SERVICE: Guid = guid("073cd2fc-6cf4-40b7-8859-e89552c841f8");
pub const MR_VIDEO_ACCELERATION_SERVICE: Guid = guid("efef5175-5c7d-4ce2-bbbd-34ff8bca6554");
pub const VIDEO_ZOOM_RECT: Guid = guid("7aaa1638-1b7f-4c93-bd89-5b9c9fb6fcf0");

/// `IID_IDirect3DDevice9` (`d3d9.h`) — default EVR device ID.
const IID_IDIRECT3DDEVICE9: Guid = guid("d0223b96-bf7a-43fd-92bd-a43b0d82b9eb");

// MFVP_MESSAGE_TYPE
pub const MFVP_MESSAGE_FLUSH: u32 = 0;
pub const MFVP_MESSAGE_INVALIDATEMEDIATYPE: u32 = 1;
pub const MFVP_MESSAGE_PROCESSINPUTNOTIFY: u32 = 2;
pub const MFVP_MESSAGE_BEGINSTREAMING: u32 = 3;
pub const MFVP_MESSAGE_ENDSTREAMING: u32 = 4;
pub const MFVP_MESSAGE_ENDOFSTREAM: u32 = 5;
pub const MFVP_MESSAGE_STEP: u32 = 6;
pub const MFVP_MESSAGE_CANCELSTEP: u32 = 7;

// MFVideoAspectRatioMode
pub const MF_VIDEO_AR_MODE_NONE: u32 = 0x0000_0000;
pub const MF_VIDEO_AR_MODE_PRESERVE_PICTURE: u32 = 0x0000_0001;
pub const MF_VIDEO_AR_MODE_PRESERVE_PIXEL: u32 = 0x0000_0002;
pub const MF_VIDEO_AR_MODE_NON_LINEAR_STRETCH: u32 = 0x0000_0004;
pub const MF_VIDEO_AR_MODE_MASK: u32 = 0x0000_0007;

// MFVideoRenderPrefs
pub const MF_VIDEO_RENDER_PREFS_MASK: u32 = 0x0000_01FF;
// MFVideoMixPrefs
pub const MF_VIDEO_MIX_PREFS_MASK: u32 = 0x0000_001F;

// MF_SERVICE_LOOKUP_TYPE
const MF_SERVICE_LOOKUP_GLOBAL: u32 = 5;

const MF_E_TRANSFORM_TYPE_NOT_SET: HRESULT = 0xC00D_6D60u32 as HRESULT;
const MF_E_TRANSFORM_NEED_MORE_INPUT: HRESULT = 0xC00D_6D72u32 as HRESULT;
const MFT_SET_TYPE_TEST_ONLY: u32 = 0x0000_0001;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MfVideoNormalizedRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}
const _: () = assert!(std::mem::size_of::<MfVideoNormalizedRect>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvrSize {
    pub cx: i32,
    pub cy: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EvrRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let m = a % b;
        a = b;
        b = m;
    }
    a
}

fn validate_normalized_rect(r: &MfVideoNormalizedRect) -> bool {
    !(r.left.is_nan()
        || r.top.is_nan()
        || r.right.is_nan()
        || r.bottom.is_nan()
        || r.left < 0.0
        || r.top < 0.0
        || r.right > 1.0
        || r.bottom > 1.0
        || r.left > r.right
        || r.top > r.bottom)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PresenterState {
    Initial,
    Stopped,
    Started,
    Paused,
    ShutDown,
}

struct PresenterInner {
    state: PresenterState,
    video_window: usize,
    src_rect: MfVideoNormalizedRect,
    dst_rect: EvrRect,
    ar_mode: u32,
    border_color: u32,
    rendering_prefs: u32,
    fullscreen: bool,
    native_size: EvrSize,
    native_ratio: EvrSize,
    mixer: usize,          // AddRef'd IMFTransform*
    clock: usize,          // AddRef'd IMFClock*
    media_type: usize,     // AddRef'd IMFMediaType*
    device_manager: usize, // AddRef'd IMFDXGIDeviceManager*
    last_presented: usize, // AddRef'd IMFSample*
    presented_count: u32,
    mixer_has_input: bool,
}

impl Drop for PresenterInner {
    fn drop(&mut self) {
        unsafe {
            for ptr in [
                std::mem::replace(&mut self.last_presented, 0),
                std::mem::replace(&mut self.media_type, 0),
                std::mem::replace(&mut self.clock, 0),
                std::mem::replace(&mut self.mixer, 0),
                std::mem::replace(&mut self.device_manager, 0),
            ] {
                if ptr != 0 {
                    com_call_release(ptr as *mut c_void);
                }
            }
        }
    }
}

#[repr(C)]
struct EvrVideoPresenterObj {
    /// Offset 0: `IMFVideoPresenter` (inherits `IMFClockStateSink`, slots 0..10).
    vtbl_presenter: *const usize,
    vtbl_display_control: *const usize,
    vtbl_get_service: *const usize,
    vtbl_service_client: *const usize,
    vtbl_device_id: *const usize,
    refs: std::sync::atomic::AtomicU32,
    inner: Mutex<PresenterInner>,
}

const PRES_OFF_DISPLAY: usize = std::mem::offset_of!(EvrVideoPresenterObj, vtbl_display_control);
const PRES_OFF_GET_SVC: usize = std::mem::offset_of!(EvrVideoPresenterObj, vtbl_get_service);
const PRES_OFF_SVC_CLIENT: usize = std::mem::offset_of!(EvrVideoPresenterObj, vtbl_service_client);
const PRES_OFF_DEV_ID: usize = std::mem::offset_of!(EvrVideoPresenterObj, vtbl_device_id);

#[inline]
unsafe fn presenter_from_offset<'a>(this: usize, off: usize) -> Option<&'a EvrVideoPresenterObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const EvrVideoPresenterObj))
    }
}

unsafe fn presenter_qi_inner(
    obj: &EvrVideoPresenterObj,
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
    let base = obj as *const EvrVideoPresenterObj as usize;
    let out_ptr = if iid == IID_IUnknown
        || iid == IID_IMFVideoPresenter
        || iid == crate::misc::mf::IID_IMFClockStateSink
    {
        base
    } else if iid == IID_IMFVideoDisplayControl {
        base + PRES_OFF_DISPLAY
    } else if iid == crate::misc::mfplat::IID_IMFGetService {
        base + PRES_OFF_GET_SVC
    } else if iid == IID_IMFTopologyServiceLookupClient {
        base + PRES_OFF_SVC_CLIENT
    } else if iid == IID_IMFVideoDeviceID {
        base + PRES_OFF_DEV_ID
    } else {
        warn_qi_failed_once("EvrVideoPresenter", &iid);
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, out_ptr as *mut c_void);
    S_OK
}

unsafe fn presenter_release_inner(base_ptr: *mut EvrVideoPresenterObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let obj = &*base_ptr;
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe fn presenter_update_native_size_from_mt(st: &mut PresenterInner, mt: *mut c_void) {
    if mt.is_null() {
        return;
    }
    let mut packed: u64 = 0;
    // IMFAttributes::GetUINT64 = slot 8
    if com_call_slot(
        mt,
        8,
        (&crate::misc::mfplat::format_helpers::MF_MT_FRAME_SIZE as *const Guid) as u64,
        (&mut packed as *mut u64) as u64,
        0,
    ) >= 0
    {
        let w = (packed >> 32) as u32;
        let h = (packed & 0xFFFF_FFFF) as u32;
        st.native_size = EvrSize {
            cx: w as i32,
            cy: h as i32,
        };
        let g = gcd_u32(w, h);
        if g != 0 {
            st.native_ratio = EvrSize {
                cx: (w / g) as i32,
                cy: (h / g) as i32,
            };
        } else {
            st.native_ratio = EvrSize::default();
        }
    }
}

unsafe fn presenter_sync_mixer_zoom_rect(mixer: usize, src_rect: &MfVideoNormalizedRect) {
    if mixer == 0 {
        return;
    }
    let mut attrs: *mut c_void = std::ptr::null_mut();
    // IMFTransform::GetAttributes = slot 8
    if com_call_slot(
        mixer as *mut c_void,
        8,
        (&mut attrs as *mut *mut c_void) as u64,
        0,
        0,
    ) >= 0
        && !attrs.is_null()
    {
        // IMFAttributes::SetBlob = slot 26
        let _ = com_call_slot(
            attrs,
            26,
            (&VIDEO_ZOOM_RECT as *const Guid) as u64,
            (src_rect as *const MfVideoNormalizedRect) as u64,
            std::mem::size_of::<MfVideoNormalizedRect>() as u64,
        );
        com_call_release(attrs);
    }
}

/// Internal hook for `mf::video_renderer` to record a delivered sample & media type on our
/// default EVR presenter (supports `GetCurrentImage` and `GetNativeVideoSize`).
pub(crate) unsafe fn presenter_record_sample(
    presenter_ptr: *mut c_void,
    sample: *mut c_void,
    media_type: *mut c_void,
) {
    if presenter_ptr.is_null() {
        return;
    }
    let presenter_ptr = retail::unwrap_presenter(presenter_ptr);
    let vtbl = std::ptr::read_unaligned(presenter_ptr as *const *const usize);
    if vtbl != presenter_vtable().as_ptr() {
        return;
    }
    let obj = &*(presenter_ptr as *const EvrVideoPresenterObj);
    let mut old_sample = 0usize;
    let mut old_mt = 0usize;
    {
        let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !media_type.is_null() {
            presenter_update_native_size_from_mt(&mut st, media_type);
            com_call_add_ref(media_type);
            old_mt = std::mem::replace(&mut st.media_type, media_type as usize);
        }
        if !sample.is_null() {
            com_call_add_ref(sample);
            old_sample = std::mem::replace(&mut st.last_presented, sample as usize);
            st.presented_count = st.presented_count.wrapping_add(1);
        }
    }
    if old_sample != 0 {
        com_call_release(old_sample as *mut c_void);
    }
    if old_mt != 0 {
        com_call_release(old_mt as *mut c_void);
    }
}

unsafe fn presenter_invalidate_media_type(obj: &EvrVideoPresenterObj) -> HRESULT {
    let (mixer, dst_rect) = {
        let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.mixer == 0 {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        com_call_add_ref(st.mixer as *mut c_void);
        (st.mixer as *mut c_void, st.dst_rect)
    };

    // Read mixer's input type to refresh native video size.
    let mut in_mt: *mut c_void = std::ptr::null_mut();
    let in_hr = com_call_slot(mixer, 17, 0, (&mut in_mt as *mut *mut c_void) as u64, 0);
    if in_hr >= 0 && !in_mt.is_null() {
        {
            let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
            presenter_update_native_size_from_mt(&mut st, in_mt);
        }
        com_call_release(in_mt);
    }

    let native_size = obj.inner.lock().unwrap_or_else(|e| e.into_inner()).native_size;

    let mut media_type: *mut c_void = std::ptr::null_mut();
    let hr = crate::misc::mfplat::MFCreateMediaType(&mut media_type);
    if hr < 0 {
        com_call_release(mixer);
        return hr;
    }

    let mut idx = 0u32;
    let last_hr;
    loop {
        let mut cand: *mut c_void = std::ptr::null_mut();
        // IMFTransform::GetOutputAvailableType = slot 14
        let ghr = com_call_slot(mixer, 14, 0, idx as u64, (&mut cand as *mut *mut c_void) as u64);
        if ghr < 0 || cand.is_null() {
            last_hr = ghr;
            break;
        }
        idx += 1;

        let mut aperture = crate::misc::mfplat::format_helpers::MfVideoAreaRaw::default();
        if dst_rect.right > dst_rect.left && dst_rect.bottom > dst_rect.top {
            aperture.cx = dst_rect.right - dst_rect.left;
            aperture.cy = dst_rect.bottom - dst_rect.top;
        } else {
            aperture.cx = native_size.cx;
            aperture.cy = native_size.cy;
        }

        let _ = com_call_slot(media_type, 20, 0, 0, 0); // DeleteAllItems
        let _ = com_call_slot(cand, 32, media_type as usize as u64, 0, 0);

        if aperture.cx > 0 && aperture.cy > 0 {
            let packed = ((aperture.cx as u64) << 32) | (aperture.cy as u32 as u64);
            let _ = com_call_slot(
                media_type,
                22,
                (&crate::misc::mfplat::format_helpers::MF_MT_FRAME_SIZE as *const Guid) as u64,
                packed,
                0,
            );
            let _ = com_call_slot(
                media_type,
                26,
                (&crate::misc::mfplat::format_helpers::MF_MT_GEOMETRIC_APERTURE as *const Guid)
                    as u64,
                (&aperture as *const _ as usize) as u64,
                std::mem::size_of::<crate::misc::mfplat::format_helpers::MfVideoAreaRaw>() as u64,
            );
            let _ = com_call_slot(
                media_type,
                26,
                (&crate::misc::mfplat::format_helpers::MF_MT_MINIMUM_DISPLAY_APERTURE
                    as *const Guid) as u64,
                (&aperture as *const _ as usize) as u64,
                std::mem::size_of::<crate::misc::mfplat::format_helpers::MfVideoAreaRaw>() as u64,
            );

            let mut sub = Guid::ZERO;
            if com_call_slot(
                media_type,
                10,
                (&crate::misc::mfplat::MF_MT_SUBTYPE as *const Guid) as u64,
                (&mut sub as *mut Guid) as u64,
                0,
            ) >= 0
            {
                let mut stride: i32 = 0;
                if crate::misc::mfplat::MFGetStrideForBitmapInfoHeader(
                    sub.d1,
                    aperture.cx as u32,
                    &mut stride,
                ) >= 0
                {
                    let _ = com_call_slot(
                        media_type,
                        21,
                        (&crate::misc::mfplat::format_helpers::MF_MT_DEFAULT_STRIDE
                            as *const Guid) as u64,
                        stride.unsigned_abs() as u64,
                        0,
                    );
                }
                let mut plane_sz: u32 = 0;
                if crate::misc::mfplat::MFGetPlaneSize(
                    sub.d1,
                    aperture.cx as u32,
                    aperture.cy as u32,
                    &mut plane_sz,
                ) >= 0
                {
                    let _ = com_call_slot(
                        media_type,
                        21,
                        (&crate::misc::mfplat::format_helpers::MF_MT_SAMPLE_SIZE as *const Guid)
                            as u64,
                        plane_sz as u64,
                        0,
                    );
                }
            }
        }

        // IMFTransform::SetOutputType = slot 16 (TEST_ONLY then commit).
        // If the mixer does not support scaling to `dst_rect`, fall back to its unscaled native
        // candidate `cand` so pass-through mixers negotiate cleanly without silent format corruption.
        let negotiated = if com_call_slot(
            mixer,
            16,
            0,
            media_type as usize as u64,
            MFT_SET_TYPE_TEST_ONLY as u64,
        ) >= 0
            && com_call_slot(mixer, 16, 0, media_type as usize as u64, 0) >= 0
        {
            Some(media_type)
        } else if com_call_slot(
            mixer,
            16,
            0,
            cand as usize as u64,
            MFT_SET_TYPE_TEST_ONLY as u64,
        ) >= 0
            && com_call_slot(mixer, 16, 0, cand as usize as u64, 0) >= 0
        {
            Some(cand)
        } else {
            None
        };
        if let Some(chosen) = negotiated {
            com_call_add_ref(chosen);
            let old = {
                let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut st.media_type, chosen as usize)
            };
            if old != 0 {
                com_call_release(old as *mut c_void);
            }
            com_call_release(cand);
            last_hr = S_OK;
            break;
        }
        com_call_release(cand);
    }

    com_call_release(media_type);
    com_call_release(mixer);
    last_hr
}

// Primary IMFVideoPresenter (slots 0..10)
unsafe extern "win64" fn pres_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    presenter_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn pres_add_ref(this: usize) -> u32 {
    let Some(obj) = presenter_from_offset(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn pres_release(this: usize) -> u32 {
    presenter_release_inner(this as *mut EvrVideoPresenterObj)
}

unsafe extern "win64" fn pres_on_clock_start(this: usize, _sys: i64, _off: i64) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    st.state = PresenterState::Started;
    S_OK
}

unsafe extern "win64" fn pres_on_clock_stop(this: usize, _sys: i64) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    st.state = PresenterState::Stopped;
    S_OK
}

unsafe extern "win64" fn pres_on_clock_pause(this: usize, _sys: i64) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    st.state = PresenterState::Paused;
    S_OK
}

unsafe extern "win64" fn pres_on_clock_restart(this: usize, _sys: i64) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    st.state = PresenterState::Started;
    S_OK
}

unsafe extern "win64" fn pres_on_clock_set_rate(this: usize, _sys: i64, _rate: f32) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    S_OK
}
crate::win64_bridge!(fn pres_on_clock_set_rate(usize, i64, f32) -> HRESULT);

unsafe extern "win64" fn pres_process_message(
    this: usize,
    msg: u32,
    _param: usize,
) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    {
        let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == PresenterState::ShutDown {
            return crate::misc::mfplat::MF_E_SHUTDOWN;
        }
    }
    match msg {
        MFVP_MESSAGE_FLUSH => {
            let old = {
                let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
                st.mixer_has_input = false;
                std::mem::replace(&mut st.last_presented, 0)
            };
            if old != 0 {
                com_call_release(old as *mut c_void);
            }
            S_OK
        }
        MFVP_MESSAGE_INVALIDATEMEDIATYPE => presenter_invalidate_media_type(obj),
        MFVP_MESSAGE_PROCESSINPUTNOTIFY => {
            let mixer = {
                let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
                st.mixer_has_input = true;
                if st.mixer != 0 {
                    com_call_add_ref(st.mixer as *mut c_void);
                    st.mixer as *mut c_void
                } else {
                    std::ptr::null_mut()
                }
            };
            if !mixer.is_null() {
                // Pull mixed samples from mixer via ProcessOutput and record last presented frame.
                loop {
                    let mut out_buf = crate::misc::mf::source_reader::MftOutputDataBuffer {
                        dw_stream_id: 0,
                        _pad0: 0,
                        p_sample: std::ptr::null_mut(),
                        dw_status: 0,
                        _pad1: 0,
                        p_events: std::ptr::null_mut(),
                    };
                    let mut status: u32 = 0;
                    let hr = match crate::com::com_call_slot_raw(
                        mixer,
                        25,
                        &[
                            0,
                            1,
                            (&mut out_buf as *mut _ as usize) as u64,
                            (&mut status as *mut u32 as usize) as u64,
                        ],
                    ) {
                        Some(v) => v as u32 as HRESULT,
                        None => crate::types::E_FAIL,
                    };
                    if hr < 0 {
                        let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
                        st.mixer_has_input = false;
                        break;
                    }
                    if !out_buf.p_events.is_null() {
                        com_call_release(out_buf.p_events);
                    }
                    if !out_buf.p_sample.is_null() {
                        let old = {
                            let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
                            st.presented_count = st.presented_count.wrapping_add(1);
                            std::mem::replace(&mut st.last_presented, out_buf.p_sample as usize)
                        };
                        if old != 0 {
                            com_call_release(old as *mut c_void);
                        }
                    } else {
                        break;
                    }
                }
                com_call_release(mixer);
            }
            S_OK
        }
        MFVP_MESSAGE_BEGINSTREAMING
        | MFVP_MESSAGE_ENDSTREAMING
        | MFVP_MESSAGE_ENDOFSTREAM
        | MFVP_MESSAGE_STEP
        | MFVP_MESSAGE_CANCELSTEP => S_OK,
        _ => E_INVALIDARG,
    }
}

unsafe extern "win64" fn pres_get_current_media_type(
    this: usize,
    pp_mt: *mut *mut c_void,
) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    let Some(obj) = presenter_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    if st.media_type == 0 {
        return crate::misc::mfplat::MF_E_INVALIDREQUEST;
    }
    let mt = st.media_type as *mut c_void;
    com_call_add_ref(mt);
    std::ptr::write_unaligned(pp_mt, mt);
    S_OK
}

fn presenter_vtable() -> &'static [usize; 10] {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres_qi as *const () as usize,
            pres_add_ref as *const () as usize,
            pres_release as *const () as usize,
            pres_on_clock_start as *const () as usize,
            pres_on_clock_stop as *const () as usize,
            pres_on_clock_pause as *const () as usize,
            pres_on_clock_restart as *const () as usize,
            crate::bridge_entry!(pres_on_clock_set_rate) as usize,
            pres_process_message as *const () as usize,
            pres_get_current_media_type as *const () as usize,
        ])
    })
}

// Secondary IMFVideoDisplayControl (slots 0..19)
unsafe extern "win64" fn vdc_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    presenter_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn vdc_add_ref(this: usize) -> u32 {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn vdc_release(this: usize) -> u32 {
    if this < PRES_OFF_DISPLAY {
        return 0;
    }
    presenter_release_inner((this - PRES_OFF_DISPLAY) as *mut EvrVideoPresenterObj)
}

unsafe extern "win64" fn vdc_get_native_video_size(
    this: usize,
    psz_video: *mut EvrSize,
    psz_ar_video: *mut EvrSize,
) -> HRESULT {
    if psz_video.is_null() && psz_ar_video.is_null() {
        return E_POINTER;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    if !psz_video.is_null() {
        std::ptr::write_unaligned(psz_video, st.native_size);
    }
    if !psz_ar_video.is_null() {
        std::ptr::write_unaligned(psz_ar_video, st.native_ratio);
    }
    S_OK
}

unsafe extern "win64" fn vdc_get_ideal_video_size(
    this: usize,
    psz_min: *mut EvrSize,
    psz_max: *mut EvrSize,
) -> HRESULT {
    if psz_min.is_null() && psz_max.is_null() {
        return E_POINTER;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    if !psz_min.is_null() {
        std::ptr::write_unaligned(psz_min, EvrSize { cx: 1, cy: 1 });
    }
    if !psz_max.is_null() {
        let max_sz = if st.native_size.cx > 0 && st.native_size.cy > 0 {
            EvrSize {
                cx: st.native_size.cx.max(4096),
                cy: st.native_size.cy.max(2160),
            }
        } else {
            EvrSize { cx: 4096, cy: 2160 }
        };
        std::ptr::write_unaligned(psz_max, max_sz);
    }
    S_OK
}

unsafe extern "win64" fn vdc_set_video_position(
    this: usize,
    pnrc_source: *const MfVideoNormalizedRect,
    prc_dest: *const EvrRect,
) -> HRESULT {
    if pnrc_source.is_null() && prc_dest.is_null() {
        return E_POINTER;
    }
    let src_opt = if pnrc_source.is_null() {
        None
    } else {
        let r = std::ptr::read_unaligned(pnrc_source);
        if !validate_normalized_rect(&r) {
            return E_INVALIDARG;
        }
        Some(r)
    };
    let dst_opt = if prc_dest.is_null() {
        None
    } else {
        let r = std::ptr::read_unaligned(prc_dest);
        if r.left > r.right || r.top > r.bottom {
            return E_INVALIDARG;
        }
        Some(r)
    };

    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };

    let (mixer_for_zoom, new_src, dst_changed) = {
        let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == PresenterState::ShutDown {
            return crate::misc::mfplat::MF_E_SHUTDOWN;
        }
        if st.video_window == 0 {
            return E_POINTER;
        }
        let mut mixer_zoom = 0usize;
        let mut zoom_rect = st.src_rect;
        if let Some(sr) = src_opt {
            if st.src_rect != sr {
                st.src_rect = sr;
                zoom_rect = sr;
                if st.mixer != 0 {
                    com_call_add_ref(st.mixer as *mut c_void);
                    mixer_zoom = st.mixer;
                }
            }
        }
        let mut dst_ch = false;
        if let Some(dr) = dst_opt {
            if st.dst_rect != dr {
                st.dst_rect = dr;
                dst_ch = true;
            }
        }
        (mixer_zoom, zoom_rect, dst_ch)
    };

    if mixer_for_zoom != 0 {
        presenter_sync_mixer_zoom_rect(mixer_for_zoom, &new_src);
        com_call_release(mixer_for_zoom as *mut c_void);
    }
    if dst_changed {
        let hr = presenter_invalidate_media_type(obj);
        if hr < 0 && hr != MF_E_TRANSFORM_TYPE_NOT_SET {
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn vdc_get_video_position(
    this: usize,
    pnrc_source: *mut MfVideoNormalizedRect,
    prc_dest: *mut EvrRect,
) -> HRESULT {
    if pnrc_source.is_null() || prc_dest.is_null() {
        return E_POINTER;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pnrc_source, st.src_rect);
    std::ptr::write_unaligned(prc_dest, st.dst_rect);
    S_OK
}

unsafe extern "win64" fn vdc_set_aspect_ratio_mode(this: usize, mode: u32) -> HRESULT {
    if (mode & !MF_VIDEO_AR_MODE_MASK) != 0 {
        return E_INVALIDARG;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    st.ar_mode = mode;
    S_OK
}

unsafe extern "win64" fn vdc_get_aspect_ratio_mode(this: usize, p_mode: *mut u32) -> HRESULT {
    if p_mode.is_null() {
        return E_POINTER;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_mode, st.ar_mode);
    S_OK
}

unsafe extern "win64" fn vdc_set_video_window(this: usize, hwnd_video: usize) -> HRESULT {
    if hwnd_video == 0 {
        return E_INVALIDARG;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    st.video_window = hwnd_video;
    S_OK
}

unsafe extern "win64" fn vdc_get_video_window(this: usize, phwnd_video: *mut usize) -> HRESULT {
    if phwnd_video.is_null() {
        return E_POINTER;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(phwnd_video, st.video_window);
    S_OK
}

unsafe extern "win64" fn vdc_repaint_video(this: usize) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    S_OK
}

unsafe extern "win64" fn vdc_get_current_image(
    this: usize,
    p_bih: *mut crate::misc::mfplat::format_helpers::BitmapInfoHeaderRaw,
    p_dib: *mut *mut u8,
    pcb_dib: *mut u32,
    p_timestamp: *mut i64,
) -> HRESULT {
    if p_bih.is_null() || p_dib.is_null() || pcb_dib.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_dib, std::ptr::null_mut());
    std::ptr::write_unaligned(pcb_dib, 0);

    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };

    let (sample, width, height, mt_opt) = {
        let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == PresenterState::ShutDown {
            return crate::misc::mfplat::MF_E_SHUTDOWN;
        }
        if st.last_presented == 0 {
            return crate::misc::mfplat::MF_E_INVALIDREQUEST;
        }
        let s = st.last_presented as *mut c_void;
        com_call_add_ref(s);
        let mt = if st.media_type != 0 {
            let p = st.media_type as *mut c_void;
            com_call_add_ref(p);
            Some(p)
        } else {
            None
        };
        (s, st.native_size.cx.max(0) as u32, st.native_size.cy.max(0) as u32, mt)
    };

    let mut src_stride: i32 = (width.min((i32::MAX / 4) as u32) as i32) * 4;
    if let Some(mt) = mt_opt {
        let mut st_val: u32 = 0;
        if com_call_slot(
            mt,
            7,
            (&crate::misc::mfplat::format_helpers::MF_MT_DEFAULT_STRIDE as *const Guid) as u64,
            (&mut st_val as *mut u32) as u64,
            0,
        ) >= 0
            && st_val != 0
        {
            src_stride = st_val as i32;
        }
        com_call_release(mt);
    }

    // Extract contiguous buffer from the last presented sample.
    let mut buf: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(sample, 41, (&mut buf as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 || buf.is_null() {
        com_call_release(sample);
        return if hr < 0 { hr } else { crate::types::E_FAIL };
    }

    let mut data_ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    let lhr = com_call_slot(
        buf,
        3,
        (&mut data_ptr as *mut *mut u8) as u64,
        (&mut max_len as *mut u32) as u64,
        (&mut cur_len as *mut u32) as u64,
    );
    if lhr < 0 || data_ptr.is_null() {
        com_call_release(buf);
        com_call_release(sample);
        return if lhr < 0 { lhr } else { crate::types::E_FAIL };
    }

    // Derive dimensions if native_size was not configured (assume 1xN 32bpp row fallback).
    let (w, h) = if width > 0 && height > 0 {
        (width, height)
    } else if cur_len >= 4 {
        (cur_len / 4, 1)
    } else {
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        com_call_release(buf);
        com_call_release(sample);
        return crate::misc::mfplat::MF_E_INVALIDREQUEST;
    };

    let mut dib_stride: i32 = 0;
    let _ = crate::misc::mfplat::MFGetStrideForBitmapInfoHeader(
        crate::misc::mfplat::format_helpers::D3DFMT_X8R8G8B8,
        w,
        &mut dib_stride,
    );
    let Some(min_stride) = w.checked_mul(4) else {
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        com_call_release(buf);
        com_call_release(sample);
        return crate::types::E_OUTOFMEMORY;
    };
    let abs_stride = dib_stride.unsigned_abs().max(min_stride);
    if abs_stride == 0 || abs_stride > i32::MAX as u32 {
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        com_call_release(buf);
        com_call_release(sample);
        return crate::types::E_OUTOFMEMORY;
    }
    let eff_dib_stride = if dib_stride < 0 {
        -(abs_stride as i32)
    } else {
        abs_stride as i32
    };
    let dib_size = match abs_stride.checked_mul(h) {
        Some(n) if n > 0 => n,
        _ => {
            let _ = com_call_slot(buf, 4, 0, 0, 0);
            com_call_release(buf);
            com_call_release(sample);
            return crate::types::E_OUTOFMEMORY;
        }
    };

    let out_mem = crate::misc::ole32::CoTaskMemAlloc(dib_size as usize) as *mut u8;
    if out_mem.is_null() {
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        com_call_release(buf);
        com_call_release(sample);
        return crate::types::E_OUTOFMEMORY;
    }
    std::ptr::write_bytes(out_mem, 0, dib_size as usize);

    let abs_src_stride = if src_stride == 0 || src_stride == i32::MIN {
        abs_stride
    } else {
        src_stride.unsigned_abs()
    };
    let copy_row_bytes = abs_stride.min(abs_src_stride);
    let copy_rows = if abs_src_stride > 0 {
        h.min(cur_len / abs_src_stride)
    } else {
        0
    };
    if copy_rows > 0 && copy_row_bytes > 0 {
        // Flip top-down source into bottom-up Windows DIB when `eff_dib_stride < 0`
        // (exact Wine presenter.c logic, strictly bounds-checked against `cur_len` and `dib_size`).
        let dst_start = if eff_dib_stride < 0 {
            out_mem.add((dib_size - abs_stride) as usize)
        } else {
            out_mem
        };
        let (src_start, eff_src_stride) = if src_stride < 0 && src_stride != i32::MIN {
            let last_row_off = ((copy_rows - 1) as usize) * (abs_src_stride as usize);
            (data_ptr.add(last_row_off), -(abs_src_stride as i32))
        } else {
            (data_ptr, abs_src_stride as i32)
        };
        let _ = crate::misc::mfplat::MFCopyImage(
            dst_start,
            eff_dib_stride,
            src_start,
            eff_src_stride,
            copy_row_bytes,
            copy_rows,
        );
    }

    let _ = com_call_slot(buf, 4, 0, 0, 0);
    com_call_release(buf);

    let bih = crate::misc::mfplat::format_helpers::BitmapInfoHeaderRaw {
        bi_size: std::mem::size_of::<crate::misc::mfplat::format_helpers::BitmapInfoHeaderRaw>()
            as u32,
        bi_width: w as i32,
        bi_height: h as i32,
        bi_planes: 1,
        bi_bit_count: 32,
        bi_compression: 0,
        bi_size_image: dib_size,
        bi_x_pels_per_meter: 0,
        bi_y_pels_per_meter: 0,
        bi_clr_used: 0,
        bi_clr_important: 0,
    };
    std::ptr::write_unaligned(p_bih, bih);
    std::ptr::write_unaligned(p_dib, out_mem);
    std::ptr::write_unaligned(pcb_dib, dib_size);
    if !p_timestamp.is_null() {
        let mut ts: i64 = 0;
        let _ = com_call_slot(sample, 35, (&mut ts as *mut i64) as u64, 0, 0);
        std::ptr::write_unaligned(p_timestamp, ts);
    }
    com_call_release(sample);
    S_OK
}

unsafe extern "win64" fn vdc_set_border_color(this: usize, clr: u32) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    st.border_color = clr;
    S_OK
}

unsafe extern "win64" fn vdc_get_border_color(this: usize, p_clr: *mut u32) -> HRESULT {
    if p_clr.is_null() {
        return E_POINTER;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_clr, st.border_color);
    S_OK
}

unsafe extern "win64" fn vdc_set_rendering_prefs(this: usize, flags: u32) -> HRESULT {
    if (flags & !MF_VIDEO_RENDER_PREFS_MASK) != 0 {
        return E_INVALIDARG;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    st.rendering_prefs = flags;
    S_OK
}

unsafe extern "win64" fn vdc_get_rendering_prefs(this: usize, p_flags: *mut u32) -> HRESULT {
    if p_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_flags, st.rendering_prefs);
    S_OK
}

unsafe extern "win64" fn vdc_set_fullscreen(this: usize, fullscreen: crate::types::BOOL) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    st.fullscreen = fullscreen != FALSE;
    S_OK
}

unsafe extern "win64" fn vdc_get_fullscreen(
    this: usize,
    p_fullscreen: *mut crate::types::BOOL,
) -> HRESULT {
    if p_fullscreen.is_null() {
        return E_POINTER;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == PresenterState::ShutDown {
        return crate::misc::mfplat::MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(
        p_fullscreen,
        if st.fullscreen {
            crate::types::TRUE
        } else {
            FALSE
        },
    );
    S_OK
}

fn display_control_vtable() -> &'static [usize; 19] {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            vdc_qi as *const () as usize,
            vdc_add_ref as *const () as usize,
            vdc_release as *const () as usize,
            vdc_get_native_video_size as *const () as usize,
            vdc_get_ideal_video_size as *const () as usize,
            vdc_set_video_position as *const () as usize,
            vdc_get_video_position as *const () as usize,
            vdc_set_aspect_ratio_mode as *const () as usize,
            vdc_get_aspect_ratio_mode as *const () as usize,
            vdc_set_video_window as *const () as usize,
            vdc_get_video_window as *const () as usize,
            vdc_repaint_video as *const () as usize,
            vdc_get_current_image as *const () as usize,
            vdc_set_border_color as *const () as usize,
            vdc_get_border_color as *const () as usize,
            vdc_set_rendering_prefs as *const () as usize,
            vdc_get_rendering_prefs as *const () as usize,
            vdc_set_fullscreen as *const () as usize,
            vdc_get_fullscreen as *const () as usize,
        ])
    })
}

// Secondary IMFGetService on presenter (slots 0..4)
unsafe extern "win64" fn pres_svc_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_GET_SVC) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    presenter_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn pres_svc_add_ref(this: usize) -> u32 {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_GET_SVC) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn pres_svc_release(this: usize) -> u32 {
    if this < PRES_OFF_GET_SVC {
        return 0;
    }
    presenter_release_inner((this - PRES_OFF_GET_SVC) as *mut EvrVideoPresenterObj)
}

unsafe extern "win64" fn pres_get_service(
    this: usize,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(obj) = presenter_from_offset(this, PRES_OFF_GET_SVC) else {
        return E_INVALIDARG;
    };
    let (Some(svc), Some(iid)) = (read_guid(guid_service), read_guid(riid)) else {
        return E_POINTER;
    };
    if svc == MR_VIDEO_RENDER_SERVICE {
        return presenter_qi_inner(obj, &iid, ppv);
    }
    if svc == MR_VIDEO_ACCELERATION_SERVICE {
        let dm = {
            let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
            if st.device_manager == 0 {
                let mut token: u32 = 0;
                let mut new_dm: *mut c_void = std::ptr::null_mut();
                if crate::misc::mfplat::MFCreateDXGIDeviceManager(&mut token, &mut new_dm) >= 0
                    && !new_dm.is_null()
                {
                    st.device_manager = new_dm as usize;
                }
            }
            if st.device_manager != 0 {
                com_call_add_ref(st.device_manager as *mut c_void);
                st.device_manager as *mut c_void
            } else {
                std::ptr::null_mut()
            }
        };
        if dm.is_null() {
            return E_NOINTERFACE;
        }
        let hr = com_call_qi(dm, &iid, ppv);
        com_call_release(dm);
        return hr;
    }
    crate::misc::mfplat::MF_E_UNSUPPORTED_SERVICE
}

fn pres_get_service_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres_svc_qi as *const () as usize,
            pres_svc_add_ref as *const () as usize,
            pres_svc_release as *const () as usize,
            pres_get_service as *const () as usize,
        ])
    })
}

// Secondary IMFTopologyServiceLookupClient on presenter (slots 0..5)
unsafe extern "win64" fn pres_client_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_SVC_CLIENT) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    presenter_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn pres_client_add_ref(this: usize) -> u32 {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_SVC_CLIENT) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn pres_client_release(this: usize) -> u32 {
    if this < PRES_OFF_SVC_CLIENT {
        return 0;
    }
    presenter_release_inner((this - PRES_OFF_SVC_CLIENT) as *mut EvrVideoPresenterObj)
}

unsafe extern "win64" fn pres_init_service_pointers(
    this: usize,
    p_lookup: *mut c_void,
) -> HRESULT {
    if p_lookup.is_null() {
        return E_POINTER;
    }
    let Some(obj) = presenter_from_offset(this, PRES_OFF_SVC_CLIENT) else {
        return E_INVALIDARG;
    };
    {
        let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == PresenterState::Started || st.state == PresenterState::Paused {
            return crate::misc::mfplat::MF_E_INVALIDREQUEST;
        }
    }

    // Lookup clock & mixer via IMFTopologyServiceLookup::LookupService (slot 3, 6 args!)
    let mut clock_obj: *mut c_void = std::ptr::null_mut();
    let mut cnt: u32 = 1;
    let _ = crate::com::com_call_slot_raw(
        p_lookup,
        3,
        &[
            MF_SERVICE_LOOKUP_GLOBAL as u64,
            0,
            (&MR_VIDEO_RENDER_SERVICE as *const Guid) as u64,
            (&crate::misc::mf::IID_IMFClock as *const Guid) as u64,
            (&mut clock_obj as *mut *mut c_void) as u64,
            (&mut cnt as *mut u32) as u64,
        ],
    );

    let mut mixer_obj: *mut c_void = std::ptr::null_mut();
    cnt = 1;
    let _ = crate::com::com_call_slot_raw(
        p_lookup,
        3,
        &[
            MF_SERVICE_LOOKUP_GLOBAL as u64,
            0,
            (&MR_VIDEO_MIXER_SERVICE as *const Guid) as u64,
            (&crate::misc::mf::source_reader::IID_IMFTransform as *const Guid) as u64,
            (&mut mixer_obj as *mut *mut c_void) as u64,
            (&mut cnt as *mut u32) as u64,
        ],
    );

    let (old_clock, old_mixer, src_rect) = {
        let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        let oc = std::mem::replace(&mut st.clock, clock_obj as usize);
        let om = std::mem::replace(&mut st.mixer, mixer_obj as usize);
        st.state = PresenterState::Stopped;
        (oc, om, st.src_rect)
    };
    if old_clock != 0 {
        com_call_release(old_clock as *mut c_void);
    }
    if old_mixer != 0 {
        com_call_release(old_mixer as *mut c_void);
    }
    if !mixer_obj.is_null() {
        presenter_sync_mixer_zoom_rect(mixer_obj as usize, &src_rect);
    }
    S_OK
}

unsafe extern "win64" fn pres_release_service_pointers(this: usize) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_SVC_CLIENT) else {
        return E_INVALIDARG;
    };
    let (old_clock, old_mixer) = {
        let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.state = PresenterState::ShutDown;
        (
            std::mem::replace(&mut st.clock, 0),
            std::mem::replace(&mut st.mixer, 0),
        )
    };
    if old_clock != 0 {
        com_call_release(old_clock as *mut c_void);
    }
    if old_mixer != 0 {
        com_call_release(old_mixer as *mut c_void);
    }
    S_OK
}

fn pres_service_client_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres_client_qi as *const () as usize,
            pres_client_add_ref as *const () as usize,
            pres_client_release as *const () as usize,
            pres_init_service_pointers as *const () as usize,
            pres_release_service_pointers as *const () as usize,
        ])
    })
}

// Secondary IMFVideoDeviceID on presenter (slots 0..4)
unsafe extern "win64" fn pres_devid_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DEV_ID) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    presenter_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn pres_devid_add_ref(this: usize) -> u32 {
    let Some(obj) = presenter_from_offset(this, PRES_OFF_DEV_ID) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn pres_devid_release(this: usize) -> u32 {
    if this < PRES_OFF_DEV_ID {
        return 0;
    }
    presenter_release_inner((this - PRES_OFF_DEV_ID) as *mut EvrVideoPresenterObj)
}

unsafe extern "win64" fn pres_get_device_id(_this: usize, p_device_id: *mut Guid) -> HRESULT {
    if p_device_id.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_device_id, IID_IDIRECT3DDEVICE9);
    S_OK
}

fn pres_device_id_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres_devid_qi as *const () as usize,
            pres_devid_add_ref as *const () as usize,
            pres_devid_release as *const () as usize,
            pres_get_device_id as *const () as usize,
        ])
    })
}

// ============================================================================
// EvrVideoMixerObj (IMFTransform + IMFVideoMixerControl2 + IMFGetService +
// IMFTopologyServiceLookupClient + IMFVideoDeviceID)
// ============================================================================

struct MixerInner {
    input_type: usize,
    output_type: usize,
    attributes: usize,
    queued_sample: usize,
    zorders: std::collections::HashMap<u32, u32>,
    output_rects: std::collections::HashMap<u32, MfVideoNormalizedRect>,
    mixing_prefs: u32,
}

impl Drop for MixerInner {
    fn drop(&mut self) {
        unsafe {
            for ptr in [
                std::mem::replace(&mut self.queued_sample, 0),
                std::mem::replace(&mut self.output_type, 0),
                std::mem::replace(&mut self.input_type, 0),
                std::mem::replace(&mut self.attributes, 0),
            ] {
                if ptr != 0 {
                    com_call_release(ptr as *mut c_void);
                }
            }
        }
    }
}

#[repr(C)]
struct EvrVideoMixerObj {
    /// Offset 0: `IMFTransform` (slots 0..26).
    vtbl_mft: *const usize,
    vtbl_mixer_ctrl: *const usize,
    vtbl_get_service: *const usize,
    vtbl_service_client: *const usize,
    vtbl_device_id: *const usize,
    refs: std::sync::atomic::AtomicU32,
    inner: Mutex<MixerInner>,
}

const MIX_OFF_CTRL: usize = std::mem::offset_of!(EvrVideoMixerObj, vtbl_mixer_ctrl);
const MIX_OFF_GET_SVC: usize = std::mem::offset_of!(EvrVideoMixerObj, vtbl_get_service);
const MIX_OFF_SVC_CLIENT: usize = std::mem::offset_of!(EvrVideoMixerObj, vtbl_service_client);
const MIX_OFF_DEV_ID: usize = std::mem::offset_of!(EvrVideoMixerObj, vtbl_device_id);

#[inline]
unsafe fn mixer_from_offset<'a>(this: usize, off: usize) -> Option<&'a EvrVideoMixerObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const EvrVideoMixerObj))
    }
}

unsafe fn mixer_qi_inner(
    obj: &EvrVideoMixerObj,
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
    let base = obj as *const EvrVideoMixerObj as usize;
    let out_ptr = if iid == IID_IUnknown || iid == crate::misc::mf::source_reader::IID_IMFTransform
    {
        base
    } else if iid == IID_IMFVideoMixerControl || iid == IID_IMFVideoMixerControl2 {
        base + MIX_OFF_CTRL
    } else if iid == crate::misc::mfplat::IID_IMFGetService {
        base + MIX_OFF_GET_SVC
    } else if iid == IID_IMFTopologyServiceLookupClient {
        base + MIX_OFF_SVC_CLIENT
    } else if iid == IID_IMFVideoDeviceID {
        base + MIX_OFF_DEV_ID
    } else {
        warn_qi_failed_once("EvrVideoMixer", &iid);
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, out_ptr as *mut c_void);
    S_OK
}

unsafe fn mixer_release_inner(base_ptr: *mut EvrVideoMixerObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let obj = &*base_ptr;
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe fn clone_mt_for_mixer(src: *mut c_void) -> Result<*mut c_void, HRESULT> {
    let mut dst: *mut c_void = std::ptr::null_mut();
    let hr = crate::misc::mfplat::MFCreateMediaType(&mut dst);
    if hr < 0 {
        return Err(hr);
    }
    let hr = com_call_slot(src, 32, dst as usize as u64, 0, 0);
    if hr < 0 {
        com_call_release(dst);
        return Err(hr);
    }
    Ok(dst)
}

unsafe extern "win64" fn mix_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = mixer_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    mixer_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn mix_add_ref(this: usize) -> u32 {
    let Some(obj) = mixer_from_offset(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn mix_release(this: usize) -> u32 {
    mixer_release_inner(this as *mut EvrVideoMixerObj)
}

unsafe extern "win64" fn mix_get_stream_limits(
    _this: usize,
    in_min: *mut u32,
    in_max: *mut u32,
    out_min: *mut u32,
    out_max: *mut u32,
) -> HRESULT {
    if in_min.is_null() || in_max.is_null() || out_min.is_null() || out_max.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(in_min, 1);
    std::ptr::write_unaligned(in_max, 16);
    std::ptr::write_unaligned(out_min, 1);
    std::ptr::write_unaligned(out_max, 1);
    S_OK
}

unsafe extern "win64" fn mix_get_stream_count(
    _this: usize,
    inputs: *mut u32,
    outputs: *mut u32,
) -> HRESULT {
    if inputs.is_null() || outputs.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(inputs, 1);
    std::ptr::write_unaligned(outputs, 1);
    S_OK
}

unsafe extern "win64" fn mix_get_stream_ids(
    _this: usize,
    in_size: u32,
    inputs: *mut u32,
    out_size: u32,
    outputs: *mut u32,
) -> HRESULT {
    if in_size < 1 || out_size < 1 || inputs.is_null() || outputs.is_null() {
        return crate::misc::mfplat::MF_E_BUFFERTOOSMALL;
    }
    std::ptr::write_unaligned(inputs, 0);
    std::ptr::write_unaligned(outputs, 0);
    S_OK
}

unsafe extern "win64" fn mix_get_input_stream_info(
    _this: usize,
    id: u32,
    info: *mut u8,
) -> HRESULT {
    if id != 0 {
        return crate::misc::mfplat::MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    std::ptr::write_bytes(info, 0, 24);
    S_OK
}

unsafe extern "win64" fn mix_get_output_stream_info(
    _this: usize,
    id: u32,
    info: *mut crate::misc::mf::source_reader::MftOutputStreamInfo,
) -> HRESULT {
    if id != 0 {
        return crate::misc::mfplat::MF_E_INVALIDSTREAMNUMBER;
    }
    if info.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        info,
        crate::misc::mf::source_reader::MftOutputStreamInfo {
            dw_flags: crate::misc::mf::source_reader::MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
            cb_size: 0,
            cb_alignment: 0,
        },
    );
    S_OK
}

unsafe extern "win64" fn mix_get_attributes(this: usize, pp_attrs: *mut *mut c_void) -> HRESULT {
    if pp_attrs.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_attrs);
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.attributes == 0 {
        return crate::types::E_FAIL;
    }
    com_call_add_ref(st.attributes as *mut c_void);
    std::ptr::write_unaligned(pp_attrs, st.attributes as *mut c_void);
    S_OK
}

unsafe extern "win64" fn mix_get_stream_attributes(
    _this: usize,
    _id: u32,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_attrs);
    crate::types::E_NOTIMPL
}

unsafe extern "win64" fn mix_delete_input_stream(_this: usize, _id: u32) -> HRESULT {
    crate::types::E_NOTIMPL
}

unsafe extern "win64" fn mix_add_input_streams(
    _this: usize,
    _count: u32,
    _ids: *mut u32,
) -> HRESULT {
    crate::types::E_NOTIMPL
}

unsafe extern "win64" fn mix_get_input_available_type(
    _this: usize,
    id: u32,
    _index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_type);
    if id != 0 {
        return crate::misc::mfplat::MF_E_INVALIDSTREAMNUMBER;
    }
    crate::misc::mfplat::MF_E_NO_MORE_TYPES
}

unsafe extern "win64" fn mix_get_output_available_type(
    this: usize,
    id: u32,
    index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if id != 0 {
        return crate::misc::mfplat::MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let in_mt = {
        let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type == 0 {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        if index > 0 {
            return crate::misc::mfplat::MF_E_NO_MORE_TYPES;
        }
        com_call_add_ref(st.input_type as *mut c_void);
        st.input_type as *mut c_void
    };
    let res = match clone_mt_for_mixer(in_mt) {
        Ok(c) => {
            std::ptr::write_unaligned(pp_type, c);
            S_OK
        }
        Err(hr) => hr,
    };
    com_call_release(in_mt);
    res
}

unsafe fn mixer_media_type_key(
    mt: *mut c_void,
) -> (Guid, Option<Guid>, Option<u64>, Option<u32>) {
    let mut major = Guid::ZERO;
    let _ = com_call_slot(mt, 33, (&mut major as *mut Guid) as u64, 0, 0);

    let mut sub = Guid::ZERO;
    let sub_opt = if com_call_slot(
        mt,
        10,
        (&crate::misc::mfplat::MF_MT_SUBTYPE as *const Guid) as u64,
        (&mut sub as *mut Guid) as u64,
        0,
    ) >= 0
    {
        Some(sub)
    } else {
        None
    };

    let mut frame_size = 0u64;
    let frame_size_opt = if com_call_slot(
        mt,
        8,
        (&crate::misc::mfplat::format_helpers::MF_MT_FRAME_SIZE as *const Guid) as u64,
        (&mut frame_size as *mut u64) as u64,
        0,
    ) >= 0
    {
        Some(frame_size)
    } else {
        None
    };

    let mut stride = 0u32;
    let stride_opt = if com_call_slot(
        mt,
        7,
        (&crate::misc::mfplat::format_helpers::MF_MT_DEFAULT_STRIDE as *const Guid) as u64,
        (&mut stride as *mut u32) as u64,
        0,
    ) >= 0
    {
        Some(stride)
    } else {
        None
    };

    (major, sub_opt, frame_size_opt, stride_opt)
}

/// Pass-through mixer compatibility check: because `mix_process_output` forwards samples without
/// colorspace conversion, scaling, or stride re-packing, reject any output media type whose
/// major type, subtype, frame size, or stride differs from the configured input media type.
unsafe fn mixer_output_type_compatible(in_mt: *mut c_void, out_mt: *mut c_void) -> bool {
    if in_mt.is_null() || out_mt.is_null() {
        return false;
    }
    let (in_major, in_sub, in_size, in_stride) = mixer_media_type_key(in_mt);
    let (out_major, out_sub, out_size, out_stride) = mixer_media_type_key(out_mt);

    if out_major != Guid::ZERO && out_major != crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_VIDEO
    {
        return false;
    }
    if in_major != Guid::ZERO && out_major != Guid::ZERO && in_major != out_major {
        return false;
    }
    if let Some(sub) = out_sub {
        if crate::misc::mfplat::format_helpers::is_mediatype_base_guid(&sub)
            && crate::misc::mfplat::format_helpers::lookup_video_format(&sub).is_none()
        {
            return false;
        }
    }
    if in_sub != out_sub {
        return false;
    }
    if let (Some(is), Some(os)) = (in_size, out_size) {
        if is != os {
            return false;
        }
    }
    if let (Some(ist), Some(ost)) = (in_stride, out_stride) {
        if ist != ost {
            return false;
        }
    }
    true
}

unsafe extern "win64" fn mix_set_input_type(
    this: usize,
    id: u32,
    p_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    if id != 0 {
        return crate::misc::mfplat::MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let (old_in, old_out) = {
                let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
                (
                    std::mem::replace(&mut st.input_type, 0),
                    std::mem::replace(&mut st.output_type, 0),
                )
            };
            if old_in != 0 {
                com_call_release(old_in as *mut c_void);
            }
            if old_out != 0 {
                com_call_release(old_out as *mut c_void);
            }
        }
        return S_OK;
    }

    // Validate video major type & known uncompressed format subtype (if specified).
    let mut major = Guid::ZERO;
    let _ = com_call_slot(p_type, 33, (&mut major as *mut Guid) as u64, 0, 0);
    if major != Guid::ZERO && major != crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_VIDEO {
        return crate::misc::mfplat::MF_E_INVALIDMEDIATYPE;
    }
    let mut sub = Guid::ZERO;
    if com_call_slot(
        p_type,
        10,
        (&crate::misc::mfplat::MF_MT_SUBTYPE as *const Guid) as u64,
        (&mut sub as *mut Guid) as u64,
        0,
    ) >= 0
        && crate::misc::mfplat::format_helpers::is_mediatype_base_guid(&sub)
        && crate::misc::mfplat::format_helpers::lookup_video_format(&sub).is_none()
    {
        return crate::misc::mfplat::MF_E_INVALIDMEDIATYPE;
    }

    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        return S_OK;
    }
    let cloned = match clone_mt_for_mixer(p_type) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let (old_in, cur_out) = {
        let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        let old_in = std::mem::replace(&mut st.input_type, cloned as usize);
        let cur_out = st.output_type;
        if cur_out != 0 {
            com_call_add_ref(cur_out as *mut c_void);
        }
        (old_in, cur_out)
    };
    if old_in != 0 {
        com_call_release(old_in as *mut c_void);
    }
    if cur_out != 0 {
        let still_compat = mixer_output_type_compatible(cloned, cur_out as *mut c_void);
        com_call_release(cur_out as *mut c_void);
        if !still_compat {
            let cleared = {
                let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
                if st.output_type == cur_out {
                    std::mem::replace(&mut st.output_type, 0)
                } else {
                    0
                }
            };
            if cleared != 0 {
                com_call_release(cleared as *mut c_void);
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn mix_set_output_type(
    this: usize,
    id: u32,
    p_type: *mut c_void,
    flags: u32,
) -> HRESULT {
    if id != 0 {
        return crate::misc::mfplat::MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if p_type.is_null() {
        if (flags & MFT_SET_TYPE_TEST_ONLY) == 0 {
            let old = {
                let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut st.output_type, 0)
            };
            if old != 0 {
                com_call_release(old as *mut c_void);
            }
        }
        return S_OK;
    }

    let in_mt = {
        let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type == 0 {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        com_call_add_ref(st.input_type as *mut c_void);
        st.input_type as *mut c_void
    };
    let compat = mixer_output_type_compatible(in_mt, p_type);
    if !compat {
        com_call_release(in_mt);
        return crate::misc::mfplat::MF_E_INVALIDMEDIATYPE;
    }
    if (flags & MFT_SET_TYPE_TEST_ONLY) != 0 {
        com_call_release(in_mt);
        return S_OK;
    }
    let cloned = match clone_mt_for_mixer(p_type) {
        Ok(c) => c,
        Err(hr) => {
            com_call_release(in_mt);
            return hr;
        }
    };
    let (res, old) = {
        let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type == 0 {
            (MF_E_TRANSFORM_TYPE_NOT_SET, cloned as usize)
        } else if st.input_type != in_mt as usize {
            (crate::misc::mfplat::MF_E_INVALIDMEDIATYPE, cloned as usize)
        } else {
            (S_OK, std::mem::replace(&mut st.output_type, cloned as usize))
        }
    };
    com_call_release(in_mt);
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    res
}

unsafe extern "win64" fn mix_get_input_current_type(
    this: usize,
    id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if id != 0 {
        return crate::misc::mfplat::MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mt = {
        let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type == 0 {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        com_call_add_ref(st.input_type as *mut c_void);
        st.input_type as *mut c_void
    };
    let res = match clone_mt_for_mixer(mt) {
        Ok(c) => {
            std::ptr::write_unaligned(pp_type, c);
            S_OK
        }
        Err(hr) => hr,
    };
    com_call_release(mt);
    res
}

unsafe extern "win64" fn mix_get_output_current_type(
    this: usize,
    id: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    if id != 0 {
        return crate::misc::mfplat::MF_E_INVALIDSTREAMNUMBER;
    }
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mt = {
        let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.output_type == 0 {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        com_call_add_ref(st.output_type as *mut c_void);
        st.output_type as *mut c_void
    };
    let res = match clone_mt_for_mixer(mt) {
        Ok(c) => {
            std::ptr::write_unaligned(pp_type, c);
            S_OK
        }
        Err(hr) => hr,
    };
    com_call_release(mt);
    res
}

unsafe extern "win64" fn mix_get_input_status(this: usize, id: u32, flags: *mut u32) -> HRESULT {
    if id != 0 {
        return crate::misc::mfplat::MF_E_INVALIDSTREAMNUMBER;
    }
    if flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(flags, if st.queued_sample == 0 { 1 } else { 0 });
    S_OK
}

unsafe extern "win64" fn mix_get_output_status(this: usize, flags: *mut u32) -> HRESULT {
    if flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(flags, if st.queued_sample != 0 { 1 } else { 0 });
    S_OK
}

unsafe extern "win64" fn mix_set_output_bounds(_this: usize, _lower: i64, _upper: i64) -> HRESULT {
    crate::types::E_NOTIMPL
}

unsafe extern "win64" fn mix_process_event(
    _this: usize,
    _id: u32,
    _event: *mut c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn mix_process_message(
    this: usize,
    msg: u32,
    _param: usize,
) -> HRESULT {
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if msg == crate::misc::mf::source_reader::MFT_MESSAGE_COMMAND_FLUSH {
        let old = {
            let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut st.queued_sample, 0)
        };
        if old != 0 {
            com_call_release(old as *mut c_void);
        }
    }
    S_OK
}

unsafe extern "win64" fn mix_process_input(
    this: usize,
    id: u32,
    sample: *mut c_void,
    _flags: u32,
) -> HRESULT {
    if id != 0 {
        return crate::misc::mfplat::MF_E_INVALIDSTREAMNUMBER;
    }
    if sample.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.queued_sample != 0 {
        return MF_E_NOTACCEPTING;
    }
    com_call_add_ref(sample);
    st.queued_sample = sample as usize;
    S_OK
}

unsafe extern "win64" fn mix_process_output(
    this: usize,
    _flags: u32,
    count: u32,
    buffers: *mut crate::misc::mf::source_reader::MftOutputDataBuffer,
    status: *mut u32,
) -> HRESULT {
    if count == 0 || buffers.is_null() || status.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(status, 0);
    let Some(obj) = mixer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (in_mt, out_mt) = {
        let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type == 0 || st.output_type == 0 {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        com_call_add_ref(st.input_type as *mut c_void);
        com_call_add_ref(st.output_type as *mut c_void);
        (st.input_type as *mut c_void, st.output_type as *mut c_void)
    };
    let compat = mixer_output_type_compatible(in_mt, out_mt);
    com_call_release(in_mt);
    com_call_release(out_mt);
    if !compat {
        return crate::misc::mfplat::MF_E_INVALIDMEDIATYPE;
    }
    let sample = {
        let mut st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.input_type == 0 || st.output_type == 0 {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        std::mem::replace(&mut st.queued_sample, 0)
    };
    if sample == 0 {
        return MF_E_TRANSFORM_NEED_MORE_INPUT;
    }
    let mut out = std::ptr::read_unaligned(buffers);
    if !out.p_sample.is_null() {
        // Release caller-provided empty sample and pass the mixed sample (or copy if needed).
        com_call_release(out.p_sample);
    }
    out.p_sample = sample as *mut c_void;
    out.dw_status = 0;
    out.p_events = std::ptr::null_mut();
    std::ptr::write_unaligned(buffers, out);
    S_OK
}

fn mixer_mft_vtable() -> &'static [usize; 26] {
    static VTBL: OnceLock<[usize; 26]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            mix_qi as *const () as usize,
            mix_add_ref as *const () as usize,
            mix_release as *const () as usize,
            mix_get_stream_limits as *const () as usize,
            mix_get_stream_count as *const () as usize,
            mix_get_stream_ids as *const () as usize,
            mix_get_input_stream_info as *const () as usize,
            mix_get_output_stream_info as *const () as usize,
            mix_get_attributes as *const () as usize,
            mix_get_stream_attributes as *const () as usize,
            mix_get_stream_attributes as *const () as usize,
            mix_delete_input_stream as *const () as usize,
            mix_add_input_streams as *const () as usize,
            mix_get_input_available_type as *const () as usize,
            mix_get_output_available_type as *const () as usize,
            mix_set_input_type as *const () as usize,
            mix_set_output_type as *const () as usize,
            mix_get_input_current_type as *const () as usize,
            mix_get_output_current_type as *const () as usize,
            mix_get_input_status as *const () as usize,
            mix_get_output_status as *const () as usize,
            mix_set_output_bounds as *const () as usize,
            mix_process_event as *const () as usize,
            mix_process_message as *const () as usize,
            mix_process_input as *const () as usize,
            mix_process_output as *const () as usize,
        ])
    })
}

// Secondary IMFVideoMixerControl2 (slots 0..9)
unsafe extern "win64" fn mix_ctrl_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = mixer_from_offset(this, MIX_OFF_CTRL) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    mixer_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn mix_ctrl_add_ref(this: usize) -> u32 {
    let Some(obj) = mixer_from_offset(this, MIX_OFF_CTRL) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn mix_ctrl_release(this: usize) -> u32 {
    if this < MIX_OFF_CTRL {
        return 0;
    }
    mixer_release_inner((this - MIX_OFF_CTRL) as *mut EvrVideoMixerObj)
}

unsafe extern "win64" fn mix_ctrl_set_zorder(
    this: usize,
    stream_id: u32,
    zorder: u32,
) -> HRESULT {
    let Some(obj) = mixer_from_offset(this, MIX_OFF_CTRL) else {
        return E_INVALIDARG;
    };
    if stream_id == 0 && zorder != 0 {
        return E_INVALIDARG;
    }
    obj.inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .zorders
        .insert(stream_id, zorder);
    S_OK
}

unsafe extern "win64" fn mix_ctrl_get_zorder(
    this: usize,
    stream_id: u32,
    p_zorder: *mut u32,
) -> HRESULT {
    if p_zorder.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mixer_from_offset(this, MIX_OFF_CTRL) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    let z = st.zorders.get(&stream_id).copied().unwrap_or(0);
    std::ptr::write_unaligned(p_zorder, z);
    S_OK
}

unsafe extern "win64" fn mix_ctrl_set_output_rect(
    this: usize,
    stream_id: u32,
    p_rect: *const MfVideoNormalizedRect,
) -> HRESULT {
    if p_rect.is_null() {
        return E_POINTER;
    }
    let r = std::ptr::read_unaligned(p_rect);
    if !validate_normalized_rect(&r) {
        return E_INVALIDARG;
    }
    let Some(obj) = mixer_from_offset(this, MIX_OFF_CTRL) else {
        return E_INVALIDARG;
    };
    obj.inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_rects
        .insert(stream_id, r);
    S_OK
}

unsafe extern "win64" fn mix_ctrl_get_output_rect(
    this: usize,
    stream_id: u32,
    p_rect: *mut MfVideoNormalizedRect,
) -> HRESULT {
    if p_rect.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mixer_from_offset(this, MIX_OFF_CTRL) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    let r = st
        .output_rects
        .get(&stream_id)
        .copied()
        .unwrap_or(MfVideoNormalizedRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        });
    std::ptr::write_unaligned(p_rect, r);
    S_OK
}

unsafe extern "win64" fn mix_ctrl_set_mixing_prefs(this: usize, flags: u32) -> HRESULT {
    if (flags & !MF_VIDEO_MIX_PREFS_MASK) != 0 {
        return E_INVALIDARG;
    }
    let Some(obj) = mixer_from_offset(this, MIX_OFF_CTRL) else {
        return E_INVALIDARG;
    };
    obj.inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mixing_prefs = flags;
    S_OK
}

unsafe extern "win64" fn mix_ctrl_get_mixing_prefs(this: usize, p_flags: *mut u32) -> HRESULT {
    if p_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = mixer_from_offset(this, MIX_OFF_CTRL) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_flags, st.mixing_prefs);
    S_OK
}

fn mixer_ctrl_vtable() -> &'static [usize; 9] {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            mix_ctrl_qi as *const () as usize,
            mix_ctrl_add_ref as *const () as usize,
            mix_ctrl_release as *const () as usize,
            mix_ctrl_set_zorder as *const () as usize,
            mix_ctrl_get_zorder as *const () as usize,
            mix_ctrl_set_output_rect as *const () as usize,
            mix_ctrl_get_output_rect as *const () as usize,
            mix_ctrl_set_mixing_prefs as *const () as usize,
            mix_ctrl_get_mixing_prefs as *const () as usize,
        ])
    })
}

// Secondary IMFGetService on mixer (slots 0..4)
unsafe extern "win64" fn mix_svc_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = mixer_from_offset(this, MIX_OFF_GET_SVC) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    mixer_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn mix_svc_add_ref(this: usize) -> u32 {
    let Some(obj) = mixer_from_offset(this, MIX_OFF_GET_SVC) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn mix_svc_release(this: usize) -> u32 {
    if this < MIX_OFF_GET_SVC {
        return 0;
    }
    mixer_release_inner((this - MIX_OFF_GET_SVC) as *mut EvrVideoMixerObj)
}

unsafe extern "win64" fn mix_get_service(
    this: usize,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(obj) = mixer_from_offset(this, MIX_OFF_GET_SVC) else {
        return E_INVALIDARG;
    };
    let (Some(svc), Some(iid)) = (read_guid(guid_service), read_guid(riid)) else {
        return E_POINTER;
    };
    if svc == MR_VIDEO_MIXER_SERVICE {
        return mixer_qi_inner(obj, &iid, ppv);
    }
    crate::misc::mfplat::MF_E_UNSUPPORTED_SERVICE
}

fn mixer_get_service_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            mix_svc_qi as *const () as usize,
            mix_svc_add_ref as *const () as usize,
            mix_svc_release as *const () as usize,
            mix_get_service as *const () as usize,
        ])
    })
}

// Secondary IMFTopologyServiceLookupClient on mixer (slots 0..5)
unsafe extern "win64" fn mix_client_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = mixer_from_offset(this, MIX_OFF_SVC_CLIENT) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    mixer_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn mix_client_add_ref(this: usize) -> u32 {
    let Some(obj) = mixer_from_offset(this, MIX_OFF_SVC_CLIENT) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn mix_client_release(this: usize) -> u32 {
    if this < MIX_OFF_SVC_CLIENT {
        return 0;
    }
    mixer_release_inner((this - MIX_OFF_SVC_CLIENT) as *mut EvrVideoMixerObj)
}

unsafe extern "win64" fn mix_init_service_pointers(
    _this: usize,
    p_lookup: *mut c_void,
) -> HRESULT {
    if p_lookup.is_null() {
        return E_POINTER;
    }
    S_OK
}

unsafe extern "win64" fn mix_release_service_pointers(_this: usize) -> HRESULT {
    S_OK
}

fn mixer_service_client_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            mix_client_qi as *const () as usize,
            mix_client_add_ref as *const () as usize,
            mix_client_release as *const () as usize,
            mix_init_service_pointers as *const () as usize,
            mix_release_service_pointers as *const () as usize,
        ])
    })
}

// Secondary IMFVideoDeviceID on mixer (slots 0..4)
unsafe extern "win64" fn mix_devid_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = mixer_from_offset(this, MIX_OFF_DEV_ID) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    mixer_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn mix_devid_add_ref(this: usize) -> u32 {
    let Some(obj) = mixer_from_offset(this, MIX_OFF_DEV_ID) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn mix_devid_release(this: usize) -> u32 {
    if this < MIX_OFF_DEV_ID {
        return 0;
    }
    mixer_release_inner((this - MIX_OFF_DEV_ID) as *mut EvrVideoMixerObj)
}

unsafe extern "win64" fn mix_get_device_id(_this: usize, p_device_id: *mut Guid) -> HRESULT {
    if p_device_id.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_device_id, IID_IDIRECT3DDEVICE9);
    S_OK
}

fn mixer_device_id_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            mix_devid_qi as *const () as usize,
            mix_devid_add_ref as *const () as usize,
            mix_devid_release as *const () as usize,
            mix_get_device_id as *const () as usize,
        ])
    })
}

// ============================================================================
// evr.dll Win64 Exports
// ============================================================================

/// `HRESULT MFCreateVideoPresenter(IUnknown *pOwner, REFIID riidDevice, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn MFCreateVideoPresenter(
    _p_owner: *mut c_void,
    riid_device: *const Guid,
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
    if let Some(dev_iid) = read_guid(riid_device) {
        if dev_iid != Guid::ZERO && dev_iid != IID_IDIRECT3DDEVICE9 {
            return E_INVALIDARG;
        }
    }

    let raw = Box::into_raw(Box::new(EvrVideoPresenterObj {
        vtbl_presenter: presenter_vtable().as_ptr(),
        vtbl_display_control: display_control_vtable().as_ptr(),
        vtbl_get_service: pres_get_service_vtable().as_ptr(),
        vtbl_service_client: pres_service_client_vtable().as_ptr(),
        vtbl_device_id: pres_device_id_vtable().as_ptr(),
        refs: std::sync::atomic::AtomicU32::new(1),
        inner: Mutex::new(PresenterInner {
            state: PresenterState::Initial,
            video_window: 0,
            src_rect: MfVideoNormalizedRect {
                left: 0.0,
                top: 0.0,
                right: 1.0,
                bottom: 1.0,
            },
            dst_rect: EvrRect::default(),
            ar_mode: MF_VIDEO_AR_MODE_PRESERVE_PICTURE,
            border_color: 0,
            rendering_prefs: 0,
            fullscreen: false,
            native_size: EvrSize::default(),
            native_ratio: EvrSize::default(),
            mixer: 0,
            clock: 0,
            media_type: 0,
            device_manager: 0,
            last_presented: 0,
            presented_count: 0,
            mixer_has_input: false,
        }),
    })) as *mut c_void;

    let hr = com_call_qi(raw, &iid, ppv);
    com_call_release(raw);
    hr
}

/// `HRESULT MFCreateVideoMixer(IUnknown *pOwner, REFIID riidDevice, REFIID riid, void **ppv)`.
pub unsafe extern "win64" fn MFCreateVideoMixer(
    _p_owner: *mut c_void,
    riid_device: *const Guid,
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
    if let Some(dev_iid) = read_guid(riid_device) {
        if dev_iid != Guid::ZERO && dev_iid != IID_IDIRECT3DDEVICE9 {
            return E_INVALIDARG;
        }
    }

    let mut attrs: *mut c_void = std::ptr::null_mut();
    let hr = crate::misc::mfplat::MFCreateAttributes(&mut attrs, 4);
    if hr < 0 {
        return hr;
    }

    let raw = Box::into_raw(Box::new(EvrVideoMixerObj {
        vtbl_mft: mixer_mft_vtable().as_ptr(),
        vtbl_mixer_ctrl: mixer_ctrl_vtable().as_ptr(),
        vtbl_get_service: mixer_get_service_vtable().as_ptr(),
        vtbl_service_client: mixer_service_client_vtable().as_ptr(),
        vtbl_device_id: mixer_device_id_vtable().as_ptr(),
        refs: std::sync::atomic::AtomicU32::new(1),
        inner: Mutex::new(MixerInner {
            input_type: 0,
            output_type: 0,
            attributes: attrs as usize,
            queued_sample: 0,
            zorders: std::collections::HashMap::new(),
            output_rects: std::collections::HashMap::new(),
            mixing_prefs: 0,
        }),
    })) as *mut c_void;

    let hr = com_call_qi(raw, &iid, ppv);
    com_call_release(raw);
    hr
}

/// `HRESULT MFCreateVideoMixerAndPresenter(...)`.
pub unsafe extern "win64" fn MFCreateVideoMixerAndPresenter(
    p_mixer_outer: *mut c_void,
    p_presenter_outer: *mut c_void,
    riid_mixer: *const Guid,
    ppv_mixer: *mut *mut c_void,
    riid_presenter: *const Guid,
    ppv_presenter: *mut *mut c_void,
) -> HRESULT {
    if ppv_mixer.is_null() || ppv_presenter.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_mixer);
    write_null_out(ppv_presenter);

    let mut mixer: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateVideoMixer(p_mixer_outer, &IID_IDIRECT3DDEVICE9, riid_mixer, &mut mixer);
    if hr < 0 {
        return hr;
    }
    let mut presenter: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateVideoPresenter(
        p_presenter_outer,
        &IID_IDIRECT3DDEVICE9,
        riid_presenter,
        &mut presenter,
    );
    if hr < 0 {
        com_call_release(mixer);
        return hr;
    }
    std::ptr::write_unaligned(ppv_mixer, mixer);
    std::ptr::write_unaligned(ppv_presenter, presenter);
    S_OK
}

// Format initialization and DXVA packing adapted from Wine 12.0-rc2,
// dlls/mfplat/mediatype.c (Copyright 2017 Alistair Leslie-Hughes,
// LGPL-2.1-or-later), include/mfobjects.idl and include/dxva2api.idl.
pub unsafe extern "win64" fn MFInitVideoFormat_RGB(
    format: *mut u8,
    width: u32,
    height: u32,
    d3d_format: u32,
) -> HRESULT {
    use crate::misc::mfplat::format_helpers::{
        mediatype_guid, D3DFMT_A2B10G10R10, D3DFMT_A2R10G10B10, D3DFMT_A8R8G8B8, D3DFMT_P8,
        D3DFMT_R5G6B5, D3DFMT_R8G8B8, D3DFMT_X1R5G5B5, D3DFMT_X8R8G8B8,
    };
    if format.is_null() {
        return E_INVALIDARG;
    }
    let surface = if d3d_format == 0 {
        D3DFMT_X8R8G8B8
    } else {
        d3d_format
    };
    let transfer = match surface {
        D3DFMT_X8R8G8B8 | D3DFMT_R8G8B8 | D3DFMT_A8R8G8B8 | D3DFMT_R5G6B5 | D3DFMT_X1R5G5B5
        | D3DFMT_A2B10G10R10 | D3DFMT_A2R10G10B10 | D3DFMT_P8 => 7, // sRGB
        _ => 1, // Linear
    };
    let area = [0, 0, width, height];
    format.cast::<VideoFormat>().write_unaligned(VideoFormat {
        size: std::mem::size_of::<VideoFormat>() as u32,
        width,
        height,
        aspect: [1, 1],
        interlace: 2, // Progressive
        transfer,
        primaries: 2, // BT.709
        lighting: 2,  // Office
        fps: [60, 1],
        nominal_range: 1, // Normal
        geometric: area,
        minimum: area,
        subtype: mediatype_guid(surface),
        surface,
        ..VideoFormat::default()
    });
    S_OK
}

pub unsafe extern "win64" fn MFConvertColorInfoToDXVA(
    dxva: *mut u32,
    format: *const u8,
) -> HRESULT {
    if dxva.is_null() || format.is_null() {
        return E_POINTER;
    }
    // Only touch the fields used by DXVA2_ExtendedFormat. Other fields and
    // the palette can be uninitialized when callers supply their own format.
    let input = format.cast::<VideoFormat>();
    let interlace = std::ptr::addr_of!((*input).interlace).read_unaligned();
    let sample = if interlace == 7 { 3 } else { interlace & 0xff };
    let color = sample
        | ((std::ptr::addr_of!((*input).chroma).read_unaligned() & 0xf) << 8)
        | ((std::ptr::addr_of!((*input).nominal_range).read_unaligned() & 0x7) << 12)
        | ((std::ptr::addr_of!((*input).matrix).read_unaligned() & 0x7) << 15)
        | ((std::ptr::addr_of!((*input).lighting).read_unaligned() & 0xf) << 18)
        | ((std::ptr::addr_of!((*input).primaries).read_unaligned() & 0x1f) << 22)
        | ((std::ptr::addr_of!((*input).transfer).read_unaligned() & 0x1f) << 27);
    dxva.write_unaligned(color);
    S_OK
}

/// Only the six color fields are inputs to this conversion. In particular
/// the low DXVA byte is a sample format and must not replace InterlaceMode.
pub unsafe extern "win64" fn MFConvertColorInfoFromDXVA(format: *mut u8, dxva: u32) -> HRESULT {
    if format.is_null() {
        return E_POINTER;
    }
    let out = format.cast::<VideoFormat>();
    std::ptr::addr_of_mut!((*out).chroma).write_unaligned((dxva >> 8) & 0xf);
    std::ptr::addr_of_mut!((*out).nominal_range).write_unaligned((dxva >> 12) & 0x7);
    std::ptr::addr_of_mut!((*out).matrix).write_unaligned((dxva >> 15) & 0x7);
    std::ptr::addr_of_mut!((*out).lighting).write_unaligned((dxva >> 18) & 0xf);
    std::ptr::addr_of_mut!((*out).primaries).write_unaligned((dxva >> 22) & 0x1f);
    std::ptr::addr_of_mut!((*out).transfer).write_unaligned(dxva >> 27);
    S_OK
}

pub unsafe extern "win64" fn MFGetUncompressedVideoFormat(format: *const u8) -> u32 {
    use crate::misc::mfplat::format_helpers::is_uncompressed_video_format;
    if format.is_null() {
        return 0;
    }
    let subtype = std::ptr::addr_of!((*format.cast::<VideoFormat>()).subtype).read_unaligned();
    if is_uncompressed_video_format(&subtype) {
        subtype.d1
    } else {
        0 // D3DFMT_UNKNOWN, including compressed FOURCCs
    }
}

// Convert using integer rounding so this operation is independent of the
// host rounding mode and of flush-to-zero settings. Preserve NaN payloads
// where representable and never narrow a NaN to infinity.
fn to_fp16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = (bits >> 23) & 0xff;
    let fraction = bits & 0x007f_ffff;
    let (mantissa, shift) = match exponent {
        255 if fraction != 0 => return sign | 0x7c00 | ((fraction >> 13) as u16).max(1),
        143.. => return sign | 0x7c00,
        113..=142 => (((exponent - 112) << 23) | fraction, 13),
        102..=112 => (0x0080_0000 | fraction, 126 - exponent),
        _ => return sign,
    };
    // Round to nearest, ties to even. Carry into the exponent is intentional.
    let half = 1 << (shift - 1);
    let retained = mantissa >> shift;
    let discarded = mantissa & ((half << 1) - 1);
    let up = discarded > half || (discarded == half && retained & 1 != 0);
    sign | (retained as u16 + u16::from(up))
}

pub unsafe extern "win64" fn MFConvertFromFP16Array(
    dst: *mut f32,
    src: *const u16,
    count: u32,
) -> HRESULT {
    if dst.is_null() || src.is_null() {
        return E_POINTER;
    }
    let count = count as usize;
    if (dst as usize).checked_add(4 * count).is_none()
        || (src as usize).checked_add(2 * count).is_none()
    {
        return E_INVALIDARG;
    }
    // Each output gains two bytes on the corresponding source. Convert
    // towards the crossing point from both ends to support overlapping arrays.
    let split = ((src as usize).saturating_sub(dst as usize) / 2).min(count);
    for i in (0..split).chain((split..count).rev()) {
        let value = crate::d3d11::sm5::f16_to_f32(src.add(i).read_unaligned());
        dst.add(i).write_unaligned(value);
    }
    S_OK
}

pub unsafe extern "win64" fn MFConvertToFP16Array(
    dst: *mut u16,
    src: *const f32,
    count: u32,
) -> HRESULT {
    if dst.is_null() || src.is_null() {
        return E_POINTER;
    }
    let count = count as usize;
    if (dst as usize).checked_add(2 * count).is_none()
        || (src as usize).checked_add(4 * count).is_none()
    {
        return E_INVALIDARG;
    }
    // Narrowing is the reverse case. Convert away from the crossing point.
    let split = (dst as usize).saturating_sub(src as usize).div_ceil(2).min(count);
    for i in (0..split).rev().chain(split..count) {
        dst.add(i).write_unaligned(to_fp16(src.add(i).read_unaligned()));
    }
    S_OK
}

pub unsafe extern "win64" fn MFCreateVideoMediaTypeFromVideoInfoHeader2(
    header: *const u8,
    size: u32,
    flags: u64,
    subtype: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    crate::misc::mfplat::format_helpers::create_video_type_from_header2(
        header, size, flags, subtype, out,
    )
}

// The SDK reserves all nine arguments and specifies unconditional E_FAIL
// for this legacy API. Only the Ex version takes a bitmap buffer size.
// https://learn.microsoft.com/windows/win32/api/mfapi/nf-mfapi-mfcreatevideomediatypefrombitmapinfoheader
pub unsafe extern "win64" fn MFCreateVideoMediaTypeFromBitMapInfoHeader(
    _bitmap: *const u8,
    _aspect_x: u32,
    _aspect_y: u32,
    _interlace: u32,
    _flags: u64,
    _fps_numerator: u64,
    _fps_denominator: u64,
    _bitrate: u32,
    _out: *mut *mut c_void,
) -> HRESULT {
    crate::types::E_FAIL
}

/// `BOOL MFIsFormatYUV(DWORD Format)` (`evr.dll`).
pub unsafe extern "win64" fn MFIsFormatYUV(format: u32) -> crate::types::BOOL {
    if crate::misc::mfplat::format_helpers::is_yuv_fourcc(format) {
        crate::types::TRUE
    } else {
        FALSE
    }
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
    fn rgb_video_format_sets_win64_apertures_guid_and_transfer() {
        unsafe {
            assert_eq!(
                MFInitVideoFormat_RGB(std::ptr::null_mut(), 64, 32, 0),
                E_INVALIDARG
            );
            for (surface, transfer) in [
                (0, 7),
                (20, 7),
                (21, 7),
                (22, 7),
                (23, 7),
                (24, 7),
                (31, 7),
                (35, 7),
                (41, 7),
                (50, 1),
                (113, 1),
                (u32::from_le_bytes(*b"YUY2"), 1),
            ] {
                let mut storage = [0x5au8; 178];
                let out = storage.as_mut_ptr().add(1);
                assert_eq!(MFInitVideoFormat_RGB(out, 64, 32, surface), S_OK);
                let word = |offset| out.add(offset).cast::<u32>().read_unaligned();
                assert_eq!((storage[0], storage[177]), (0x5a, 0x5a));
                assert_eq!((word(0), word(8), word(12)), (176, 64, 32));
                assert_eq!((word(16), word(20), word(24)), (1, 1, 0));
                assert_eq!((word(28), word(32), word(36)), (2, transfer, 2));
                assert_eq!(
                    (word(40), word(44), word(48), word(52), word(56)),
                    (0, 2, 60, 1, 1)
                );
                assert_eq!((word(68), word(72), word(84), word(88)), (64, 32, 64, 32));
                assert!(storage[93..121].iter().all(|&byte| byte == 0));
                let expected = if surface == 0 { 22 } else { surface };
                assert_eq!(word(120), expected);
                assert_eq!(
                    &storage[125..137],
                    &[0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]
                );
                assert!(storage[137..161].iter().all(|&byte| byte == 0));
                assert_eq!(word(160), expected);
                assert!(storage[165..177].iter().all(|&byte| byte == 0));
            }
        }
    }

    #[test]
    fn dxva_extended_format_packs_fields_without_spill() {
        unsafe {
            let mut storage = [0u8; 177];
            let format = storage.as_mut_ptr().add(1);
            let mut result = [0xa5u8; 6];
            let out = result.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(MFConvertColorInfoToDXVA(out, std::ptr::null()), E_POINTER);
            assert_eq!(
                MFConvertColorInfoToDXVA(std::ptr::null_mut(), format),
                E_POINTER
            );
            assert_eq!(result, [0xa5; 6]);
            assert_eq!(MFInitVideoFormat_RGB(format, 16, 9, 0), S_OK);
            assert_eq!(MFConvertColorInfoToDXVA(out, format), S_OK);
            assert_eq!(out.read_unaligned(), 0x3888_1002);
            for (offset, value) in [
                (24, 0x15),
                (28, 7),
                (32, 0x3f),
                (36, 0x26),
                (40, 0x0d),
                (44, 0x1c),
                (56, 0x0b),
            ] {
                format.add(offset).cast::<u32>().write_unaligned(value);
            }
            assert_eq!(MFConvertColorInfoToDXVA(out, format), S_OK);
            assert_eq!(
                out.read_unaligned(),
                3 | (5 << 8) | (3 << 12) | (5 << 15) | (12 << 18) | (6 << 22) | (31 << 27)
            );
            assert_eq!((result[0], result[5]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn fp16_arrays_convert_unaligned_overlapping_and_special_values() {
        unsafe {
            let input = [
                0x0000, 0x8000, 0x0001, 0x0400, 0x3c00, 0xc000, 0x7bff, 0xfc00, 0x7e00,
            ];
            let expected = [
                0.0, -0.0, 2.0f32.powi(-24), 2.0f32.powi(-14), 1.0, -2.0, 65504.0,
                f32::NEG_INFINITY, f32::NAN,
            ];
            let n = input.len() as u32;
            // Check every relative byte offset, including the empty overlap
            // at each end. Keep both conversions away from the guard bytes.
            for half_start in 1..=55 {
                let mut storage = [0xccu8; 74];
                let fp32 = storage.as_mut_ptr().add(19).cast::<f32>();
                let fp16 = storage.as_mut_ptr().add(half_start).cast::<u16>();
                for (i, value) in input.iter().enumerate() {
                    fp16.add(i).write_unaligned(*value);
                }
                assert_eq!(MFConvertFromFP16Array(fp32, fp16, n), S_OK);
                for (i, value) in expected.iter().enumerate() {
                    assert_eq!(fp32.add(i).read_unaligned().to_bits(), value.to_bits());
                }
                assert_eq!(MFConvertToFP16Array(fp16, fp32, n), S_OK);
                for (i, value) in input.iter().enumerate() {
                    assert_eq!(fp16.add(i).read_unaligned(), *value);
                }
                assert_eq!((storage[0], storage[73]), (0xcc, 0xcc));
            }
            let mut out = 0xffff;
            assert_eq!(MFConvertToFP16Array(&mut out, expected.as_ptr(), 0), S_OK);
            assert_eq!(MFConvertToFP16Array(&mut out, std::ptr::null(), 1), E_POINTER);
            assert_eq!(out, 0xffff);
            assert_eq!(
                MFConvertFromFP16Array(std::ptr::null_mut(), input.as_ptr(), n),
                E_POINTER
            );
        }
    }

    #[test]
    fn fp16_rounds_ties_to_even_and_preserves_representable_values() {
        assert_eq!(to_fp16(2.0f32.powi(-25)), 0);
        assert_eq!(to_fp16(3.0 * 2.0f32.powi(-25)), 2);
        assert_eq!(to_fp16(1.0 + 1.0 / 2048.0), 0x3c00);
        assert_eq!(to_fp16(1.0 + 3.0 / 2048.0), 0x3c02);
        assert_eq!(to_fp16(-65520.0), 0xfc00);
        assert_ne!(to_fp16(f32::from_bits(0x7f80_0001)) & 0x3ff, 0);
        for value in 0..=u16::MAX {
            assert_eq!(to_fp16(crate::d3d11::sm5::f16_to_f32(value)), value);
        }
    }

    #[test]
    fn dxva_unpack_preserves_all_non_color_fields_and_ignores_sample_byte() {
        unsafe {
            let mut bytes = [0x5au8; 178];
            let format = bytes.as_mut_ptr().add(1);
            assert_eq!(MFConvertColorInfoFromDXVA(std::ptr::null_mut(), 0), E_POINTER);
            assert_eq!(MFConvertColorInfoFromDXVA(format, 0xf9b2_b5ff), S_OK);
            for (i, byte) in bytes.iter().enumerate() {
                if !matches!(i, 25..=28 | 33..=48 | 57..=60) {
                    assert_eq!(*byte, 0x5a, "non-color byte {i}");
                }
            }
            let mut packed = 0;
            assert_eq!(MFConvertColorInfoToDXVA(&mut packed, format), S_OK);
            assert_eq!(packed, 0xf9b2_b55a);
        }
    }

    #[test]
    fn uncompressed_format_rejects_codec_and_foreign_guids() {
        unsafe {
            let mut bytes = [0u8; 177];
            let format = bytes.as_mut_ptr().add(1);
            assert_eq!(MFGetUncompressedVideoFormat(std::ptr::null()), 0);
            for (surface, expected) in [
                (0, 22),
                (u32::from_le_bytes(*b"NV12"), u32::from_le_bytes(*b"NV12")),
                (u32::from_le_bytes(*b"P016"), u32::from_le_bytes(*b"P016")),
                (u32::from_le_bytes(*b"Y410"), u32::from_le_bytes(*b"Y410")),
                (u32::from_le_bytes(*b"v210"), u32::from_le_bytes(*b"v210")),
                (u32::from_le_bytes(*b"H264"), 0),
            ] {
                assert_eq!(MFInitVideoFormat_RGB(format, 16, 9, surface), S_OK);
                assert_eq!(MFGetUncompressedVideoFormat(format), expected);
                format.add(127).write(0xff);
                assert_eq!(MFGetUncompressedVideoFormat(format), 0);
            }
        }
    }

    #[test]
    fn legacy_bitmap_entry_is_reserved_even_with_non_null_arguments() {
        unsafe {
            let mut output = std::ptr::dangling_mut::<c_void>();
            assert_eq!(
                MFCreateVideoMediaTypeFromBitMapInfoHeader(
                    [0u8; 40].as_ptr(), 1, 1, 2, 0, 25, 1, 0, &mut output
                ),
                crate::types::E_FAIL
            );
            assert_eq!(output, std::ptr::dangling_mut());
        }
    }

    #[test]
    fn video_allocator_factories_resolve_only_their_dll_and_interface_family() {
        use crate::misc::mfplat::video_formats::MFCreateVideoSampleAllocatorEx;
        type Factory = unsafe extern "win64" fn(*const Guid, *mut *mut c_void) -> HRESULT;
        let classic: Factory = MFCreateVideoSampleAllocator;
        let extended: Factory = MFCreateVideoSampleAllocatorEx;
        assert_eq!(
            crate::lookup("evr.dll", "MFCreateVideoSampleAllocator"),
            Some(classic as *const ())
        );
        assert_eq!(
            crate::lookup("mfplat.dll", "MFCreateVideoSampleAllocatorEx"),
            Some(extended as *const ())
        );
        assert_eq!(crate::lookup("evr.dll", "MFCreateVideoSampleAllocatorEx"), None);
        assert_eq!(crate::lookup("mfplat.dll", "MFCreateVideoSampleAllocator"), None);
    }

    #[test]
    fn video_format_helpers_resolve_from_both_dlls() {
        for name in [
            "MFConvertColorInfoFromDXVA",
            "MFConvertFromFP16Array",
            "MFConvertToFP16Array",
            "MFGetUncompressedVideoFormat",
            "MFCreateVideoMediaTypeFromVideoInfoHeader2",
            "MFCreateVideoMediaTypeFromBitMapInfoHeader",
            "MFConvertColorInfoToDXVA",
            "MFInitVideoFormat",
            "MFInitVideoFormat_RGB",
            "MFCreateDXSurfaceBuffer",
            "MFCreateVideoMediaType",
            "MFCreateVideoMediaTypeFromSubtype",
            "MFCreateVideoMediaTypeFromVideoInfoHeader",
            "MFCopyImage",
            "MFGetPlaneSize",
            "MFGetStrideForBitmapInfoHeader",
        ] {
            let evr = crate::lookup("evr.dll", name).unwrap();
            let mfplat = crate::lookup("mfplat.dll", name).unwrap();
            assert_eq!(evr, mfplat, "{name}");
        }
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
            // A tracked interface has different method slots from IMFSample.
            // GetStateNoAddRef must preserve it even when both share IUnknown.
            assert_ne!(tracked2, recycled_sample);
            assert_eq!(set_alloc(tracked2, cb2, tracked2), S_OK);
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
            assert_eq!(got_state2, tracked2 as usize);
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

    #[test]
    fn evr_presenter_display_control_get_current_image_mixer_and_services() {
        use crate::misc::mfplat::format_helpers::{
            make_fourcc, BitmapInfoHeaderRaw, D3DFMT_A8R8G8B8, D3DFMT_R8G8B8, D3DFMT_X8R8G8B8,
            MF_MEDIA_TYPE_VIDEO, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_VIDEO_FORMAT_RGB32,
        };
        use crate::misc::mfplat::{
            IID_IMFDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
            MF_E_INVALIDREQUEST, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        };
        use crate::misc::ole32::CoTaskMemFree;
        use crate::types::TRUE;

        unsafe {
            // 1. Export resolution + MFIsFormatYUV
            assert!(crate::lookup("evr.dll", "MFCreateVideoPresenter").is_some());
            assert!(crate::lookup("evr.dll", "MFCreateVideoMixer").is_some());
            assert!(crate::lookup("evr.dll", "MFCreateVideoMixerAndPresenter").is_some());
            assert!(crate::lookup("evr.dll", "MFIsFormatYUV").is_some());

            assert_eq!(MFIsFormatYUV(make_fourcc(b'N', b'V', b'1', b'2')), TRUE);
            assert_eq!(MFIsFormatYUV(make_fourcc(b'Y', b'U', b'Y', b'2')), TRUE);
            assert_eq!(MFIsFormatYUV(make_fourcc(b'Y', b'V', b'1', b'2')), TRUE);
            assert_eq!(MFIsFormatYUV(make_fourcc(b'I', b'4', b'2', b'0')), TRUE);
            assert_eq!(MFIsFormatYUV(make_fourcc(b'P', b'0', b'1', b'0')), TRUE);
            assert_eq!(MFIsFormatYUV(u32::from_le_bytes(*b"Y210")), TRUE);
            assert_eq!(MFIsFormatYUV(u32::from_le_bytes(*b"Y216")), TRUE);
            assert_eq!(MFIsFormatYUV(u32::from_le_bytes(*b"Y410")), FALSE);
            assert_eq!(MFIsFormatYUV(D3DFMT_R8G8B8), FALSE);
            assert_eq!(MFIsFormatYUV(D3DFMT_X8R8G8B8), FALSE);
            assert_eq!(MFIsFormatYUV(D3DFMT_A8R8G8B8), FALSE);

            // 2. MFCreateVideoMixerAndPresenter
            let mut mixer: *mut c_void = std::ptr::null_mut();
            let mut presenter: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                MFCreateVideoMixerAndPresenter(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &crate::misc::mf::source_reader::IID_IMFTransform,
                    &mut mixer,
                    &IID_IMFVideoPresenter,
                    &mut presenter,
                ),
                S_OK
            );
            assert!(!mixer.is_null());
            assert!(!presenter.is_null());

            // 3. IMFGetService routing on presenter & mixer
            let mut pres_gs: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(presenter, &IID_IMFGetService, &mut pres_gs), S_OK);
            let get_svc: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = vslot(pres_gs, 3);

            let mut vdc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                get_svc(pres_gs, &MR_VIDEO_RENDER_SERVICE, &IID_IMFVideoDisplayControl, &mut vdc),
                S_OK
            );
            assert!(!vdc.is_null());

            let mut dxgi_dm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                get_svc(
                    pres_gs,
                    &MR_VIDEO_ACCELERATION_SERVICE,
                    &IID_IMFDXGIDeviceManager,
                    &mut dxgi_dm,
                ),
                S_OK
            );
            assert!(!dxgi_dm.is_null());
            com_call_release(dxgi_dm);

            let bogus = guid("11111111-2222-3333-4444-555555555555");
            let mut dummy: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                get_svc(pres_gs, &bogus, &IID_IUnknown, &mut dummy),
                MF_E_UNSUPPORTED_SERVICE
            );
            com_call_release(pres_gs);

            // 4. IMFVideoDisplayControl validation & getters/setters
            let get_native: unsafe extern "win64" fn(*mut c_void, *mut EvrSize, *mut EvrSize) -> HRESULT =
                vslot(vdc, 3);
            let get_ideal: unsafe extern "win64" fn(*mut c_void, *mut EvrSize, *mut EvrSize) -> HRESULT =
                vslot(vdc, 4);
            let set_pos: unsafe extern "win64" fn(*mut c_void, *const MfVideoNormalizedRect, *const EvrRect) -> HRESULT =
                vslot(vdc, 5);
            let get_pos: unsafe extern "win64" fn(*mut c_void, *mut MfVideoNormalizedRect, *mut EvrRect) -> HRESULT =
                vslot(vdc, 6);
            let set_ar: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(vdc, 7);
            let get_ar: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(vdc, 8);
            let set_hwnd: unsafe extern "win64" fn(*mut c_void, usize) -> HRESULT = vslot(vdc, 9);
            let get_hwnd: unsafe extern "win64" fn(*mut c_void, *mut usize) -> HRESULT = vslot(vdc, 10);
            let repaint: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(vdc, 11);
            let get_img: unsafe extern "win64" fn(
                *mut c_void,
                *mut BitmapInfoHeaderRaw,
                *mut *mut u8,
                *mut u32,
                *mut i64,
            ) -> HRESULT = vslot(vdc, 12);
            let set_border: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(vdc, 13);
            let get_border: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(vdc, 14);
            let set_prefs: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(vdc, 15);
            let get_prefs: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(vdc, 16);
            let set_fs: unsafe extern "win64" fn(*mut c_void, crate::types::BOOL) -> HRESULT = vslot(vdc, 17);
            let get_fs: unsafe extern "win64" fn(*mut c_void, *mut crate::types::BOOL) -> HRESULT = vslot(vdc, 18);

            // SetVideoPosition rejects missing window, null args, invalid normalized/dest rects
            assert_eq!(set_pos(vdc, std::ptr::null(), std::ptr::null()), E_POINTER);
            let valid_src = MfVideoNormalizedRect { left: 0.1, top: 0.2, right: 0.9, bottom: 0.8 };
            let valid_dst = EvrRect { left: 0, top: 0, right: 640, bottom: 360 };
            assert_eq!(set_pos(vdc, &valid_src, &valid_dst), E_POINTER); // no hwnd yet
            assert_eq!(set_hwnd(vdc, 0), E_INVALIDARG);
            assert_eq!(set_hwnd(vdc, 0xCAFE_1234), S_OK);
            let mut got_hwnd = 0usize;
            assert_eq!(get_hwnd(vdc, &mut got_hwnd), S_OK);
            assert_eq!(got_hwnd, 0xCAFE_1234);

            let bad_src = MfVideoNormalizedRect { left: -0.1, top: 0.0, right: 1.0, bottom: 1.0 };
            assert_eq!(set_pos(vdc, &bad_src, &valid_dst), E_INVALIDARG);
            let bad_dst = EvrRect { left: 100, top: 0, right: 50, bottom: 100 };
            assert_eq!(set_pos(vdc, &valid_src, &bad_dst), E_INVALIDARG);

            assert_eq!(set_pos(vdc, &valid_src, &valid_dst), S_OK);
            let mut got_src = MfVideoNormalizedRect { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            let mut got_dst = EvrRect::default();
            assert_eq!(get_pos(vdc, &mut got_src, &mut got_dst), S_OK);
            assert_eq!(got_src, valid_src);
            assert_eq!(got_dst, valid_dst);

            assert_eq!(set_ar(vdc, 0x100), E_INVALIDARG);
            assert_eq!(set_ar(vdc, MF_VIDEO_AR_MODE_PRESERVE_PIXEL), S_OK);
            let mut ar = 0u32;
            assert_eq!(get_ar(vdc, &mut ar), S_OK);
            assert_eq!(ar, MF_VIDEO_AR_MODE_PRESERVE_PIXEL);

            assert_eq!(set_border(vdc, 0x00112233), S_OK);
            let mut clr = 0u32;
            assert_eq!(get_border(vdc, &mut clr), S_OK);
            assert_eq!(clr, 0x00112233);

            assert_eq!(set_prefs(vdc, 0xFFFF), E_INVALIDARG);
            assert_eq!(set_prefs(vdc, 0x0001), S_OK);
            let mut prefs = 0u32;
            assert_eq!(get_prefs(vdc, &mut prefs), S_OK);
            assert_eq!(prefs, 0x0001);

            assert_eq!(set_fs(vdc, TRUE), S_OK);
            let mut fs = FALSE;
            assert_eq!(get_fs(vdc, &mut fs), S_OK);
            assert_eq!(fs, TRUE);
            assert_eq!(repaint(vdc), S_OK);

            // GetCurrentImage returns MF_E_INVALIDREQUEST before any frame is presented
            let mut bih = BitmapInfoHeaderRaw::default();
            let mut dib_ptr: *mut u8 = std::ptr::null_mut();
            let mut dib_sz = 0u32;
            let mut ts = 0i64;
            assert_eq!(get_img(vdc, &mut bih, &mut dib_ptr, &mut dib_sz, &mut ts), MF_E_INVALIDREQUEST);

            // Record a 4x2 32-bit sample + 1920x1080/4x2 media type and verify GetNativeVideoSize,
            // GetIdealVideoSize, and GetCurrentImage bottom-up DIB flip!
            let mut mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt), S_OK);
            assert_eq!(com_call_slot(mt, 24, (&MF_MT_MAJOR_TYPE as *const Guid) as u64, (&MF_MEDIA_TYPE_VIDEO as *const Guid) as u64, 0), S_OK);
            assert_eq!(com_call_slot(mt, 24, (&MF_MT_SUBTYPE as *const Guid) as u64, (&MF_VIDEO_FORMAT_RGB32 as *const Guid) as u64, 0), S_OK);
            let size_4x2 = (4u64 << 32) | 2u64;
            assert_eq!(com_call_slot(mt, 22, (&MF_MT_FRAME_SIZE as *const Guid) as u64, size_4x2, 0), S_OK);
            assert_eq!(com_call_slot(mt, 21, (&MF_MT_DEFAULT_STRIDE as *const Guid) as u64, 16, 0), S_OK);

            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSample(&mut sample), S_OK);
            assert_eq!(com_call_slot(sample, 36, 123_456, 0, 0), S_OK); // SetSampleTime
            let mut mb: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMemoryBuffer(32, &mut mb), S_OK);
            let mut p: *mut u8 = std::ptr::null_mut();
            assert_eq!(com_call_slot(mb, 3, (&mut p as *mut *mut u8) as u64, 0, 0), S_OK);
            // Row 0 = 0x11, Row 1 = 0x22
            std::ptr::write_bytes(p, 0x11, 16);
            std::ptr::write_bytes(p.add(16), 0x22, 16);
            assert_eq!(com_call_slot(mb, 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(mb, 6, 32, 0, 0), S_OK);
            assert_eq!(com_call_slot(sample, 42, mb as usize as u64, 0, 0), S_OK);
            com_call_release(mb);

            presenter_record_sample(presenter, sample, mt);

            let (mut nat_sz, mut nat_ar) = (EvrSize::default(), EvrSize::default());
            assert_eq!(get_native(vdc, &mut nat_sz, &mut nat_ar), S_OK);
            assert_eq!(nat_sz, EvrSize { cx: 4, cy: 2 });
            assert_eq!(nat_ar, EvrSize { cx: 2, cy: 1 });
            let (mut min_sz, mut max_sz) = (EvrSize::default(), EvrSize::default());
            assert_eq!(get_ideal(vdc, &mut min_sz, &mut max_sz), S_OK);
            assert_eq!(min_sz, EvrSize { cx: 1, cy: 1 });
            assert!(max_sz.cx >= 4 && max_sz.cy >= 2);

            assert_eq!(get_img(vdc, &mut bih, &mut dib_ptr, &mut dib_sz, &mut ts), S_OK);
            assert_eq!({ bih.bi_size }, 40);
            assert_eq!({ bih.bi_width }, 4);
            assert_eq!({ bih.bi_height }, 2);
            assert_eq!({ bih.bi_bit_count }, 32);
            assert_eq!(dib_sz, 32);
            assert_eq!(ts, 123_456);
            // Bottom-up DIB: first 16 bytes are row 1 (0x22), second 16 bytes are row 0 (0x11)
            let dib_slice = std::slice::from_raw_parts(dib_ptr, 32);
            assert!(dib_slice[0..16].iter().all(|&b| b == 0x22));
            assert!(dib_slice[16..32].iter().all(|&b| b == 0x11));
            CoTaskMemFree(dib_ptr as *mut c_void);

            // 5. IMFVideoMixerControl2 via MR_VIDEO_MIXER_SERVICE
            let mut mix_gs: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(mixer, &IID_IMFGetService, &mut mix_gs), S_OK);
            let mut mctrl: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    mix_gs,
                    3,
                    (&MR_VIDEO_MIXER_SERVICE as *const Guid) as u64,
                    (&IID_IMFVideoMixerControl2 as *const Guid) as u64,
                    (&mut mctrl as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            let set_z: unsafe extern "win64" fn(*mut c_void, u32, u32) -> HRESULT = vslot(mctrl, 3);
            let get_z: unsafe extern "win64" fn(*mut c_void, u32, *mut u32) -> HRESULT = vslot(mctrl, 4);
            let set_mp: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(mctrl, 7);
            let get_mp: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(mctrl, 8);
            assert_eq!(set_z(mctrl, 0, 1), E_INVALIDARG); // reference stream 0 must stay zorder 0
            assert_eq!(set_z(mctrl, 1, 2), S_OK);
            let mut z = 0u32;
            assert_eq!(get_z(mctrl, 1, &mut z), S_OK);
            assert_eq!(z, 2);
            assert_eq!(set_mp(mctrl, 0xFF), E_INVALIDARG);
            assert_eq!(set_mp(mctrl, 0x10), S_OK);
            let mut mp = 0u32;
            assert_eq!(get_mp(mctrl, &mut mp), S_OK);
            assert_eq!(mp, 0x10);

            com_call_release(mctrl);
            com_call_release(mix_gs);
            com_call_release(sample);
            com_call_release(mt);
            com_call_release(vdc);
            com_call_release(presenter);
            com_call_release(mixer);
        }
    }

    #[test]
    fn evr_mixer_rejects_unconverted_output_types_and_invalidates_on_input_change() {
        use crate::misc::mf::source_reader::{IID_IMFTransform, MftOutputDataBuffer};
        use crate::misc::mfplat::format_helpers::{
            MF_MEDIA_TYPE_VIDEO, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_VIDEO_FORMAT_NV12,
            MF_VIDEO_FORMAT_RGB32,
        };
        use crate::misc::mfplat::{
            MFCreateMediaType, MFCreateSample, MF_E_INVALIDMEDIATYPE, MF_MT_MAJOR_TYPE,
            MF_MT_SUBTYPE,
        };

        unsafe {
            let make_mt = |sub: &Guid, w: u32, h: u32, stride: u32| -> *mut c_void {
                let mut mt: *mut c_void = std::ptr::null_mut();
                assert_eq!(MFCreateMediaType(&mut mt), S_OK);
                assert_eq!(
                    com_call_slot(mt, 24, (&MF_MT_MAJOR_TYPE as *const Guid) as u64, (&MF_MEDIA_TYPE_VIDEO as *const Guid) as u64, 0),
                    S_OK
                );
                assert_eq!(
                    com_call_slot(mt, 24, (&MF_MT_SUBTYPE as *const Guid) as u64, (sub as *const Guid) as u64, 0),
                    S_OK
                );
                let packed = ((w as u64) << 32) | (h as u64);
                assert_eq!(com_call_slot(mt, 22, (&MF_MT_FRAME_SIZE as *const Guid) as u64, packed, 0), S_OK);
                assert_eq!(com_call_slot(mt, 21, (&MF_MT_DEFAULT_STRIDE as *const Guid) as u64, stride as u64, 0), S_OK);
                mt
            };

            let mut mixer: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                MFCreateVideoMixer(
                    std::ptr::null_mut(),
                    &IID_IDIRECT3DDEVICE9,
                    &IID_IMFTransform,
                    &mut mixer,
                ),
                S_OK
            );
            let nv12_640 = make_mt(&MF_VIDEO_FORMAT_NV12, 640, 480, 640);
            let rgb32_640 = make_mt(&MF_VIDEO_FORMAT_RGB32, 640, 480, 2560);
            let nv12_320 = make_mt(&MF_VIDEO_FORMAT_NV12, 320, 240, 320);
            let nv12_640_bad_stride = make_mt(&MF_VIDEO_FORMAT_NV12, 640, 480, 768);

            // SetOutputType before SetInputType must return MF_E_TRANSFORM_TYPE_NOT_SET.
            assert_eq!(com_call_slot(mixer, 16, 0, nv12_640 as usize as u64, 0), MF_E_TRANSFORM_TYPE_NOT_SET);

            // Configure NV12 640x480 input.
            assert_eq!(com_call_slot(mixer, 15, 0, nv12_640 as usize as u64, 0), S_OK);

            // Mismatched subtype (NV12 -> RGB32), frame size, and stride must all be rejected.
            assert_eq!(
                com_call_slot(mixer, 16, 0, rgb32_640 as usize as u64, MFT_SET_TYPE_TEST_ONLY as u64),
                MF_E_INVALIDMEDIATYPE
            );
            assert_eq!(com_call_slot(mixer, 16, 0, rgb32_640 as usize as u64, 0), MF_E_INVALIDMEDIATYPE);
            assert_eq!(com_call_slot(mixer, 16, 0, nv12_320 as usize as u64, 0), MF_E_INVALIDMEDIATYPE);
            assert_eq!(com_call_slot(mixer, 16, 0, nv12_640_bad_stride as usize as u64, 0), MF_E_INVALIDMEDIATYPE);

            // ProcessOutput without an accepted output type must return MF_E_TRANSFORM_TYPE_NOT_SET.
            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSample(&mut sample), S_OK);
            assert_eq!(com_call_slot(mixer, 24, 0, sample as usize as u64, 0), S_OK);
            let mut out_buf = MftOutputDataBuffer {
                dw_stream_id: 0,
                _pad0: 0,
                p_sample: std::ptr::null_mut(),
                dw_status: 0,
                _pad1: 0,
                p_events: std::ptr::null_mut(),
            };
            let mut status = 0u32;
            let hr_unconfigured = crate::com::com_call_slot_raw(
                mixer,
                25,
                &[0, 1, (&mut out_buf as *mut _ as usize) as u64, (&mut status as *mut u32 as usize) as u64],
            )
            .unwrap() as u32 as HRESULT;
            assert_eq!(hr_unconfigured, MF_E_TRANSFORM_TYPE_NOT_SET);

            // Matching NV12 640x480 output succeeds and produces the queued sample.
            assert_eq!(com_call_slot(mixer, 16, 0, nv12_640 as usize as u64, MFT_SET_TYPE_TEST_ONLY as u64), S_OK);
            assert_eq!(com_call_slot(mixer, 16, 0, nv12_640 as usize as u64, 0), S_OK);
            let hr_ok = crate::com::com_call_slot_raw(
                mixer,
                25,
                &[0, 1, (&mut out_buf as *mut _ as usize) as u64, (&mut status as *mut u32 as usize) as u64],
            )
            .unwrap() as u32 as HRESULT;
            assert_eq!(hr_ok, S_OK);
            assert_eq!(out_buf.p_sample, sample);
            com_call_release(out_buf.p_sample);

            // Switching input to RGB32 invalidates the previous NV12 output type.
            assert_eq!(com_call_slot(mixer, 15, 0, rgb32_640 as usize as u64, 0), S_OK);
            let mut cur_out: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mixer, 18, 0, (&mut cur_out as *mut *mut c_void) as u64, 0),
                MF_E_TRANSFORM_TYPE_NOT_SET
            );
            assert_eq!(com_call_slot(mixer, 16, 0, rgb32_640 as usize as u64, 0), S_OK);

            com_call_release(sample);
            com_call_release(nv12_640_bad_stride);
            com_call_release(nv12_320);
            com_call_release(rgb32_640);
            com_call_release(nv12_640);
            com_call_release(mixer);
        }
    }
}
