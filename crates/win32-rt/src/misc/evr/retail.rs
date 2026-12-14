//! Win64 x64 `evr.dll` retail exports (Windows 10/11 10.0.26100):
//! - `MFCreateVideoPresenter2` (ordinal 21, RVA `0x51830`): validates
//!   `ppVideoPresenter` (`E_POINTER`) and `*riidDevice == IID_IDirect3DDevice9`
//!   (`E_INVALIDARG`, preserving `*ppVideoPresenter`), then instantiates
//!   `CLSID_MFVideoPresenter2` (`{F7AFD75B-BF8C-4A11-BDB9-04AD66182F84}`) via
//!   `CoCreateInstance(CLSID, pOwner, CLSCTX_INPROC_SERVER, riid, ppv)` with
//!   standard COM aggregation (`pOwner != NULL` requires `IID_IUnknown`, else
//!   `E_NOINTERFACE`) and Presenter2's queue-stats interface
//!   `{7BA3CD5D-42E4-4486-845C-E02CA893FAE9}`.
//! - `MFCreateVideoOTA` (ordinal 19, RVA `0x1a920`) is intentionally withheld:
//!   it instantiates `MediaFoundation.EVROTA` (`{33BD34D4-7D76-424A-845D-92FE5813D1FD}`)
//!   for hardware DRM/OPM/COPP/HDCP output protection enforcement.

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, guid, register_vtable, warn_qi_failed_once,
    Guid, IID_IUnknown,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::mf::IID_IMFClockStateSink;
use crate::misc::mfplat::format_helpers::BitmapInfoHeaderRaw;
use crate::misc::mfplat::IID_IMFGetService;
use crate::types::{BOOL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::{
    pres_get_current_media_type, pres_get_service, pres_init_service_pointers, pres_on_clock_pause,
    pres_on_clock_restart, pres_on_clock_set_rate, pres_on_clock_start, pres_on_clock_stop,
    pres_process_message, pres_release_service_pointers, vdc_get_aspect_ratio_mode,
    vdc_get_border_color, vdc_get_current_image, vdc_get_fullscreen, vdc_get_ideal_video_size,
    vdc_get_native_video_size, vdc_get_rendering_prefs, vdc_get_video_position,
    vdc_get_video_window, vdc_repaint_video, vdc_set_aspect_ratio_mode, vdc_set_border_color,
    vdc_set_fullscreen, vdc_set_rendering_prefs, vdc_set_video_position, vdc_set_video_window,
    EvrRect, EvrSize, IID_IMFTopologyServiceLookupClient, IID_IMFVideoDeviceID,
    IID_IMFVideoDisplayControl, IID_IMFVideoPresenter, MFCreateVideoPresenter,
    MfVideoNormalizedRect, IID_IDIRECT3DDEVICE9, MR_VIDEO_RENDER_SERVICE, PRES_OFF_DISPLAY,
    PRES_OFF_GET_SVC, PRES_OFF_SVC_CLIENT,
};

/// `CLSID_MFVideoPresenter2` (retail `evr.dll` RVA `0x942f8`).
#[allow(dead_code, non_upper_case_globals)]
pub(crate) const CLSID_MFVideoPresenter2: Guid = guid("f7afd75b-bf8c-4a11-bdb9-04ad66182f84");

/// Presenter2 extra interface queried in `CVideoPresenter2::NonDelegatingQueryInterface`
/// (retail `evr.dll` RVA `0x8fd58`, vtable RVA `0x88c48`, slot 3 RVA `0x51d80`).
#[allow(non_upper_case_globals)]
pub const IID_IMFVideoPresenter2QueueStats: Guid = guid("7ba3cd5d-42e4-4486-845c-e02ca893fae9");

#[inline]
fn readable<T>(ptr: *const T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, size_of::<T>(), false).is_none()
}

#[inline]
fn writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, size_of::<T>(), true).is_none()
}

#[inline]
unsafe fn valid_com_slot(obj: *mut c_void, slot: usize) -> bool {
    crate::misc::combase::interface::method(obj, slot).is_ok()
}

#[inline]
unsafe fn valid_iunknown_target(obj: *mut c_void) -> bool {
    valid_com_slot(obj, 0) && valid_com_slot(obj, 1) && valid_com_slot(obj, 2)
}

#[repr(C)]
struct EvrVideoPresenter2Obj {
    /// Offset 0: Non-delegating `IUnknown` (canonical `IUnknown` when non-aggregated;
    /// inner controlling `IUnknown` when aggregated under `outer`).
    #[allow(dead_code)]
    vtbl_unknown: *const usize,
    vtbl_presenter: *const usize,
    vtbl_display_control: *const usize,
    vtbl_get_service: *const usize,
    vtbl_service_client: *const usize,
    vtbl_device_id: *const usize,
    vtbl_queue_stats: *const usize,
    /// Non-owning controlling outer `IUnknown*` (`0` when non-aggregated).
    /// Per COM aggregation rules, the inner object never `AddRef`s `outer`.
    outer: usize,
    refs: AtomicU32,
    /// Owned inner `EvrVideoPresenterObj*` (created with refcount 1, released on drop).
    inner_presenter: usize,
}

// The renderer retains the IMFVideoPresenter interface throughout delivery.
// Only unwrap our own tear-off; the parent checks the inner presenter vtable.
pub(super) unsafe fn unwrap_presenter(p: *mut c_void) -> *mut c_void {
    if p.cast::<*const usize>().read_unaligned() == pres2_presenter_vtable().as_ptr() {
        if let Some(obj) = pres2_from_offset(p as usize, PRES2_OFF_PRESENTER) {
            return obj.inner_presenter as *mut c_void;
        }
    }
    p
}

impl Drop for EvrVideoPresenter2Obj {
    fn drop(&mut self) {
        let inner = self.inner_presenter;
        self.inner_presenter = 0;
        if inner != 0 {
            unsafe {
                com_call_release(inner as *mut c_void);
            }
        }
    }
}

const PRES2_OFF_PRESENTER: usize = offset_of!(EvrVideoPresenter2Obj, vtbl_presenter);
const PRES2_OFF_DISPLAY: usize = offset_of!(EvrVideoPresenter2Obj, vtbl_display_control);
const PRES2_OFF_GET_SVC: usize = offset_of!(EvrVideoPresenter2Obj, vtbl_get_service);
const PRES2_OFF_SVC_CLIENT: usize = offset_of!(EvrVideoPresenter2Obj, vtbl_service_client);
const PRES2_OFF_DEV_ID: usize = offset_of!(EvrVideoPresenter2Obj, vtbl_device_id);
const PRES2_OFF_QUEUE_STATS: usize = offset_of!(EvrVideoPresenter2Obj, vtbl_queue_stats);

#[inline]
unsafe fn pres2_from_offset<'a>(this: usize, off: usize) -> Option<&'a EvrVideoPresenter2Obj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const EvrVideoPresenter2Obj))
    }
}

#[inline]
unsafe fn pres2_nondelegating_add_ref(obj: &EvrVideoPresenter2Obj) -> u32 {
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

#[inline]
unsafe fn pres2_nondelegating_release(base_ptr: *mut EvrVideoPresenter2Obj) -> u32 {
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

#[inline]
unsafe fn pres2_delegating_add_ref(obj: &EvrVideoPresenter2Obj) -> u32 {
    if obj.outer != 0 {
        let outer = obj.outer as *mut c_void;
        if valid_com_slot(outer, 1) {
            com_call_add_ref(outer)
        } else {
            0
        }
    } else {
        pres2_nondelegating_add_ref(obj)
    }
}

#[inline]
unsafe fn pres2_delegating_release(obj: &EvrVideoPresenter2Obj) -> u32 {
    if obj.outer != 0 {
        let outer = obj.outer as *mut c_void;
        if valid_com_slot(outer, 2) {
            com_call_release(outer)
        } else {
            0
        }
    } else {
        pres2_nondelegating_release(
            obj as *const EvrVideoPresenter2Obj as *mut EvrVideoPresenter2Obj,
        )
    }
}

unsafe fn pres2_nondelegating_qi_inner(
    obj: &EvrVideoPresenter2Obj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv) {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, null_mut());
    if !readable(riid) {
        return E_POINTER;
    }
    let iid = std::ptr::read_unaligned(riid);
    let base = obj as *const EvrVideoPresenter2Obj as usize;
    if iid == IID_IUnknown {
        pres2_nondelegating_add_ref(obj);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        return S_OK;
    }

    let out_ptr = if iid == IID_IMFVideoPresenter || iid == IID_IMFClockStateSink {
        base + PRES2_OFF_PRESENTER
    } else if iid == IID_IMFVideoDisplayControl {
        base + PRES2_OFF_DISPLAY
    } else if iid == IID_IMFGetService {
        base + PRES2_OFF_GET_SVC
    } else if iid == IID_IMFTopologyServiceLookupClient {
        base + PRES2_OFF_SVC_CLIENT
    } else if iid == IID_IMFVideoDeviceID {
        base + PRES2_OFF_DEV_ID
    } else if iid == IID_IMFVideoPresenter2QueueStats {
        base + PRES2_OFF_QUEUE_STATS
    } else {
        warn_qi_failed_once("EvrVideoPresenter2", &iid);
        return E_NOINTERFACE;
    };

    // Per COM aggregation (and retail `GetInterface` at RVA 0x62f4), AddRef runs
    // through the returned interface's AddRef, which delegates to `outer` when
    // aggregated and increments `obj.refs` otherwise.
    pres2_delegating_add_ref(obj);
    std::ptr::write_unaligned(ppv, out_ptr as *mut c_void);
    S_OK
}

unsafe fn pres2_delegating_qi(
    obj: &EvrVideoPresenter2Obj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv) {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, null_mut());
    if !readable(riid) {
        return E_POINTER;
    }
    if obj.outer != 0 {
        let outer = obj.outer as *mut c_void;
        if !valid_com_slot(outer, 0) {
            return E_POINTER;
        }
        let iid = std::ptr::read_unaligned(riid);
        let mut out: *mut c_void = null_mut();
        let hr = com_call_qi(outer, &iid, &mut out);
        std::ptr::write_unaligned(ppv, out);
        hr
    } else {
        pres2_nondelegating_qi_inner(obj, riid, ppv)
    }
}

// ============================================================================
// Offset 0: Non-delegating IUnknown
// ============================================================================

unsafe extern "win64" fn pres2_unk_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, 0) else {
        if writable(ppv) {
            std::ptr::write_unaligned(ppv, null_mut());
        }
        return E_INVALIDARG;
    };
    pres2_nondelegating_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn pres2_unk_add_ref(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, 0) else {
        return 0;
    };
    pres2_nondelegating_add_ref(obj)
}

unsafe extern "win64" fn pres2_unk_release(this: usize) -> u32 {
    pres2_nondelegating_release(this as *mut EvrVideoPresenter2Obj)
}

fn pres2_unknown_vtable() -> &'static [usize; 3] {
    static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres2_unk_qi as *const () as usize,
            pres2_unk_add_ref as *const () as usize,
            pres2_unk_release as *const () as usize,
        ])
    })
}

// ============================================================================
// IMFVideoPresenter (inherits IMFClockStateSink, slots 0..10)
// ============================================================================

unsafe extern "win64" fn pres2_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_PRESENTER) else {
        if writable(ppv) {
            std::ptr::write_unaligned(ppv, null_mut());
        }
        return E_INVALIDARG;
    };
    pres2_delegating_qi(obj, riid, ppv)
}

unsafe extern "win64" fn pres2_add_ref(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_PRESENTER) else {
        return 0;
    };
    pres2_delegating_add_ref(obj)
}

unsafe extern "win64" fn pres2_release(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_PRESENTER) else {
        return 0;
    };
    pres2_delegating_release(obj)
}

unsafe extern "win64" fn pres2_on_clock_start(this: usize, sys: i64, off: i64) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_PRESENTER) else {
        return E_INVALIDARG;
    };
    pres_on_clock_start(obj.inner_presenter, sys, off)
}

unsafe extern "win64" fn pres2_on_clock_stop(this: usize, sys: i64) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_PRESENTER) else {
        return E_INVALIDARG;
    };
    pres_on_clock_stop(obj.inner_presenter, sys)
}

unsafe extern "win64" fn pres2_on_clock_pause(this: usize, sys: i64) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_PRESENTER) else {
        return E_INVALIDARG;
    };
    pres_on_clock_pause(obj.inner_presenter, sys)
}

unsafe extern "win64" fn pres2_on_clock_restart(this: usize, sys: i64) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_PRESENTER) else {
        return E_INVALIDARG;
    };
    pres_on_clock_restart(obj.inner_presenter, sys)
}

unsafe extern "win64" fn pres2_on_clock_set_rate(this: usize, sys: i64, rate: f32) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_PRESENTER) else {
        return E_INVALIDARG;
    };
    pres_on_clock_set_rate(obj.inner_presenter, sys, rate)
}
crate::win64_bridge!(fn pres2_on_clock_set_rate(usize, i64, f32) -> HRESULT);

unsafe extern "win64" fn pres2_process_message(this: usize, msg: u32, param: usize) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_PRESENTER) else {
        return E_INVALIDARG;
    };
    pres_process_message(obj.inner_presenter, msg, param)
}

unsafe extern "win64" fn pres2_get_current_media_type(
    this: usize,
    pp_mt: *mut *mut c_void,
) -> HRESULT {
    if !writable(pp_mt) {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_PRESENTER) else {
        std::ptr::write_unaligned(pp_mt, null_mut());
        return E_INVALIDARG;
    };
    let mut mt: *mut c_void = null_mut();
    let hr = pres_get_current_media_type(obj.inner_presenter, &mut mt);
    std::ptr::write_unaligned(pp_mt, mt);
    hr
}

fn pres2_presenter_vtable() -> &'static [usize; 10] {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres2_qi as *const () as usize,
            pres2_add_ref as *const () as usize,
            pres2_release as *const () as usize,
            pres2_on_clock_start as *const () as usize,
            pres2_on_clock_stop as *const () as usize,
            pres2_on_clock_pause as *const () as usize,
            pres2_on_clock_restart as *const () as usize,
            crate::bridge_entry!(pres2_on_clock_set_rate) as usize,
            pres2_process_message as *const () as usize,
            pres2_get_current_media_type as *const () as usize,
        ])
    })
}

// ============================================================================
// IMFVideoDisplayControl (slots 0..19)
// ============================================================================

unsafe extern "win64" fn pres2_vdc_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        if writable(ppv) {
            std::ptr::write_unaligned(ppv, null_mut());
        }
        return E_INVALIDARG;
    };
    pres2_delegating_qi(obj, riid, ppv)
}

unsafe extern "win64" fn pres2_vdc_add_ref(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return 0;
    };
    pres2_delegating_add_ref(obj)
}

unsafe extern "win64" fn pres2_vdc_release(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return 0;
    };
    pres2_delegating_release(obj)
}

unsafe extern "win64" fn pres2_vdc_get_native_video_size(
    this: usize,
    psz_video: *mut EvrSize,
    psz_ar_video: *mut EvrSize,
) -> HRESULT {
    if (!psz_video.is_null() && !writable(psz_video))
        || (!psz_ar_video.is_null() && !writable(psz_ar_video))
    {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut sz = EvrSize::default();
    let mut ar = EvrSize::default();
    let hr = vdc_get_native_video_size(
        obj.inner_presenter + PRES_OFF_DISPLAY,
        if psz_video.is_null() {
            null_mut()
        } else {
            &mut sz
        },
        if psz_ar_video.is_null() {
            null_mut()
        } else {
            &mut ar
        },
    );
    if hr >= 0 {
        if !psz_video.is_null() {
            std::ptr::write_unaligned(psz_video, sz);
        }
        if !psz_ar_video.is_null() {
            std::ptr::write_unaligned(psz_ar_video, ar);
        }
    }
    hr
}

unsafe extern "win64" fn pres2_vdc_get_ideal_video_size(
    this: usize,
    psz_min: *mut EvrSize,
    psz_max: *mut EvrSize,
) -> HRESULT {
    if (!psz_min.is_null() && !writable(psz_min)) || (!psz_max.is_null() && !writable(psz_max)) {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut min_sz = EvrSize::default();
    let mut max_sz = EvrSize::default();
    let hr = vdc_get_ideal_video_size(
        obj.inner_presenter + PRES_OFF_DISPLAY,
        if psz_min.is_null() {
            null_mut()
        } else {
            &mut min_sz
        },
        if psz_max.is_null() {
            null_mut()
        } else {
            &mut max_sz
        },
    );
    if hr >= 0 {
        if !psz_min.is_null() {
            std::ptr::write_unaligned(psz_min, min_sz);
        }
        if !psz_max.is_null() {
            std::ptr::write_unaligned(psz_max, max_sz);
        }
    }
    hr
}

unsafe extern "win64" fn pres2_vdc_set_video_position(
    this: usize,
    pnrc_source: *const MfVideoNormalizedRect,
    prc_dest: *const EvrRect,
) -> HRESULT {
    if pnrc_source.is_null() && prc_dest.is_null() {
        return E_POINTER;
    }
    if (!pnrc_source.is_null() && !readable(pnrc_source))
        || (!prc_dest.is_null() && !readable(prc_dest))
    {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let src_copy = if pnrc_source.is_null() {
        None
    } else {
        Some(std::ptr::read_unaligned(pnrc_source))
    };
    let dst_copy = if prc_dest.is_null() {
        None
    } else {
        Some(std::ptr::read_unaligned(prc_dest))
    };
    vdc_set_video_position(
        obj.inner_presenter + PRES_OFF_DISPLAY,
        src_copy.as_ref().map_or(null(), |r| r as *const _),
        dst_copy.as_ref().map_or(null(), |r| r as *const _),
    )
}

unsafe extern "win64" fn pres2_vdc_get_video_position(
    this: usize,
    pnrc_source: *mut MfVideoNormalizedRect,
    prc_dest: *mut EvrRect,
) -> HRESULT {
    if !writable(pnrc_source) || !writable(prc_dest) {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut src = MfVideoNormalizedRect {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    };
    let mut dst = EvrRect::default();
    let hr = vdc_get_video_position(obj.inner_presenter + PRES_OFF_DISPLAY, &mut src, &mut dst);
    if hr >= 0 {
        std::ptr::write_unaligned(pnrc_source, src);
        std::ptr::write_unaligned(prc_dest, dst);
    }
    hr
}

unsafe extern "win64" fn pres2_vdc_set_aspect_ratio_mode(this: usize, mode: u32) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    vdc_set_aspect_ratio_mode(obj.inner_presenter + PRES_OFF_DISPLAY, mode)
}

unsafe extern "win64" fn pres2_vdc_get_aspect_ratio_mode(this: usize, p_mode: *mut u32) -> HRESULT {
    if !writable(p_mode) {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut mode = 0u32;
    let hr = vdc_get_aspect_ratio_mode(obj.inner_presenter + PRES_OFF_DISPLAY, &mut mode);
    if hr >= 0 {
        std::ptr::write_unaligned(p_mode, mode);
    }
    hr
}

unsafe extern "win64" fn pres2_vdc_set_video_window(this: usize, hwnd_video: usize) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    vdc_set_video_window(obj.inner_presenter + PRES_OFF_DISPLAY, hwnd_video)
}

unsafe extern "win64" fn pres2_vdc_get_video_window(
    this: usize,
    phwnd_video: *mut usize,
) -> HRESULT {
    if !writable(phwnd_video) {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut hwnd = 0usize;
    let hr = vdc_get_video_window(obj.inner_presenter + PRES_OFF_DISPLAY, &mut hwnd);
    if hr >= 0 {
        std::ptr::write_unaligned(phwnd_video, hwnd);
    }
    hr
}

unsafe extern "win64" fn pres2_vdc_repaint_video(this: usize) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    vdc_repaint_video(obj.inner_presenter + PRES_OFF_DISPLAY)
}

unsafe extern "win64" fn pres2_vdc_get_current_image(
    this: usize,
    p_bih: *mut BitmapInfoHeaderRaw,
    p_dib: *mut *mut u8,
    pcb_dib: *mut u32,
    p_timestamp: *mut i64,
) -> HRESULT {
    if !writable(p_bih)
        || !writable(p_dib)
        || !writable(pcb_dib)
        || (!p_timestamp.is_null() && !writable(p_timestamp))
    {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut bih = std::ptr::read_unaligned(p_bih);
    let mut dib: *mut u8 = null_mut();
    let mut cb_dib = 0u32;
    let mut ts = 0i64;
    let hr = vdc_get_current_image(
        obj.inner_presenter + PRES_OFF_DISPLAY,
        &mut bih,
        &mut dib,
        &mut cb_dib,
        if p_timestamp.is_null() {
            null_mut()
        } else {
            &mut ts
        },
    );
    std::ptr::write_unaligned(p_dib, dib);
    std::ptr::write_unaligned(pcb_dib, cb_dib);
    if hr >= 0 {
        std::ptr::write_unaligned(p_bih, bih);
        if !p_timestamp.is_null() {
            std::ptr::write_unaligned(p_timestamp, ts);
        }
    }
    hr
}

unsafe extern "win64" fn pres2_vdc_set_border_color(this: usize, clr: u32) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    vdc_set_border_color(obj.inner_presenter + PRES_OFF_DISPLAY, clr)
}

unsafe extern "win64" fn pres2_vdc_get_border_color(this: usize, p_clr: *mut u32) -> HRESULT {
    if !writable(p_clr) {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut clr = 0u32;
    let hr = vdc_get_border_color(obj.inner_presenter + PRES_OFF_DISPLAY, &mut clr);
    if hr >= 0 {
        std::ptr::write_unaligned(p_clr, clr);
    }
    hr
}

unsafe extern "win64" fn pres2_vdc_set_rendering_prefs(this: usize, flags: u32) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    vdc_set_rendering_prefs(obj.inner_presenter + PRES_OFF_DISPLAY, flags)
}

unsafe extern "win64" fn pres2_vdc_get_rendering_prefs(this: usize, p_flags: *mut u32) -> HRESULT {
    if !writable(p_flags) {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut flags = 0u32;
    let hr = vdc_get_rendering_prefs(obj.inner_presenter + PRES_OFF_DISPLAY, &mut flags);
    if hr >= 0 {
        std::ptr::write_unaligned(p_flags, flags);
    }
    hr
}

unsafe extern "win64" fn pres2_vdc_set_fullscreen(this: usize, fullscreen: BOOL) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    vdc_set_fullscreen(obj.inner_presenter + PRES_OFF_DISPLAY, fullscreen)
}

unsafe extern "win64" fn pres2_vdc_get_fullscreen(this: usize, p_fullscreen: *mut BOOL) -> HRESULT {
    if !writable(p_fullscreen) {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DISPLAY) else {
        return E_INVALIDARG;
    };
    let mut fs: BOOL = 0;
    let hr = vdc_get_fullscreen(obj.inner_presenter + PRES_OFF_DISPLAY, &mut fs);
    if hr >= 0 {
        std::ptr::write_unaligned(p_fullscreen, fs);
    }
    hr
}

fn pres2_display_control_vtable() -> &'static [usize; 19] {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres2_vdc_qi as *const () as usize,
            pres2_vdc_add_ref as *const () as usize,
            pres2_vdc_release as *const () as usize,
            pres2_vdc_get_native_video_size as *const () as usize,
            pres2_vdc_get_ideal_video_size as *const () as usize,
            pres2_vdc_set_video_position as *const () as usize,
            pres2_vdc_get_video_position as *const () as usize,
            pres2_vdc_set_aspect_ratio_mode as *const () as usize,
            pres2_vdc_get_aspect_ratio_mode as *const () as usize,
            pres2_vdc_set_video_window as *const () as usize,
            pres2_vdc_get_video_window as *const () as usize,
            pres2_vdc_repaint_video as *const () as usize,
            pres2_vdc_get_current_image as *const () as usize,
            pres2_vdc_set_border_color as *const () as usize,
            pres2_vdc_get_border_color as *const () as usize,
            pres2_vdc_set_rendering_prefs as *const () as usize,
            pres2_vdc_get_rendering_prefs as *const () as usize,
            pres2_vdc_set_fullscreen as *const () as usize,
            pres2_vdc_get_fullscreen as *const () as usize,
        ])
    })
}

// ============================================================================
// IMFGetService (slots 0..4)
// ============================================================================

unsafe extern "win64" fn pres2_svc_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_GET_SVC) else {
        if writable(ppv) {
            std::ptr::write_unaligned(ppv, null_mut());
        }
        return E_INVALIDARG;
    };
    pres2_delegating_qi(obj, riid, ppv)
}

unsafe extern "win64" fn pres2_svc_add_ref(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_GET_SVC) else {
        return 0;
    };
    pres2_delegating_add_ref(obj)
}

unsafe extern "win64" fn pres2_svc_release(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_GET_SVC) else {
        return 0;
    };
    pres2_delegating_release(obj)
}

unsafe extern "win64" fn pres2_get_service(
    this: usize,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv) {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, null_mut());
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_GET_SVC) else {
        return E_INVALIDARG;
    };
    if !readable(guid_service) || !readable(riid) {
        return E_POINTER;
    }
    let svc = std::ptr::read_unaligned(guid_service);
    let iid = std::ptr::read_unaligned(riid);
    if svc == MR_VIDEO_RENDER_SERVICE {
        return pres2_delegating_qi(obj, &iid, ppv);
    }
    let mut out: *mut c_void = null_mut();
    let hr = pres_get_service(obj.inner_presenter + PRES_OFF_GET_SVC, &svc, &iid, &mut out);
    std::ptr::write_unaligned(ppv, out);
    hr
}

fn pres2_get_service_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres2_svc_qi as *const () as usize,
            pres2_svc_add_ref as *const () as usize,
            pres2_svc_release as *const () as usize,
            pres2_get_service as *const () as usize,
        ])
    })
}

// ============================================================================
// IMFTopologyServiceLookupClient (slots 0..5)
// ============================================================================

unsafe extern "win64" fn pres2_client_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_SVC_CLIENT) else {
        if writable(ppv) {
            std::ptr::write_unaligned(ppv, null_mut());
        }
        return E_INVALIDARG;
    };
    pres2_delegating_qi(obj, riid, ppv)
}

unsafe extern "win64" fn pres2_client_add_ref(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_SVC_CLIENT) else {
        return 0;
    };
    pres2_delegating_add_ref(obj)
}

unsafe extern "win64" fn pres2_client_release(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_SVC_CLIENT) else {
        return 0;
    };
    pres2_delegating_release(obj)
}

unsafe extern "win64" fn pres2_init_service_pointers(
    this: usize,
    p_lookup: *mut c_void,
) -> HRESULT {
    if !valid_com_slot(p_lookup, 3) {
        return E_POINTER;
    }
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_SVC_CLIENT) else {
        return E_INVALIDARG;
    };
    pres_init_service_pointers(obj.inner_presenter + PRES_OFF_SVC_CLIENT, p_lookup)
}

unsafe extern "win64" fn pres2_release_service_pointers(this: usize) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_SVC_CLIENT) else {
        return E_INVALIDARG;
    };
    pres_release_service_pointers(obj.inner_presenter + PRES_OFF_SVC_CLIENT)
}

fn pres2_service_client_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres2_client_qi as *const () as usize,
            pres2_client_add_ref as *const () as usize,
            pres2_client_release as *const () as usize,
            pres2_init_service_pointers as *const () as usize,
            pres2_release_service_pointers as *const () as usize,
        ])
    })
}

// ============================================================================
// IMFVideoDeviceID (slots 0..4)
// ============================================================================

unsafe extern "win64" fn pres2_devid_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DEV_ID) else {
        if writable(ppv) {
            std::ptr::write_unaligned(ppv, null_mut());
        }
        return E_INVALIDARG;
    };
    pres2_delegating_qi(obj, riid, ppv)
}

unsafe extern "win64" fn pres2_devid_add_ref(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DEV_ID) else {
        return 0;
    };
    pres2_delegating_add_ref(obj)
}

unsafe extern "win64" fn pres2_devid_release(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_DEV_ID) else {
        return 0;
    };
    pres2_delegating_release(obj)
}

unsafe extern "win64" fn pres2_get_device_id(this: usize, p_device_id: *mut Guid) -> HRESULT {
    if !writable(p_device_id) {
        return E_POINTER;
    }
    if pres2_from_offset(this, PRES2_OFF_DEV_ID).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p_device_id, IID_IDIRECT3DDEVICE9);
    S_OK
}

fn pres2_device_id_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres2_devid_qi as *const () as usize,
            pres2_devid_add_ref as *const () as usize,
            pres2_devid_release as *const () as usize,
            pres2_get_device_id as *const () as usize,
        ])
    })
}

// ============================================================================
// Presenter2 queue-stats interface `{7BA3CD5D-42E4-4486-845C-E02CA893FAE9}` (slots 0..4)
// ============================================================================

unsafe extern "win64" fn pres2_stats_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_QUEUE_STATS) else {
        if writable(ppv) {
            std::ptr::write_unaligned(ppv, null_mut());
        }
        return E_INVALIDARG;
    };
    pres2_delegating_qi(obj, riid, ppv)
}

unsafe extern "win64" fn pres2_stats_add_ref(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_QUEUE_STATS) else {
        return 0;
    };
    pres2_delegating_add_ref(obj)
}

unsafe extern "win64" fn pres2_stats_release(this: usize) -> u32 {
    let Some(obj) = pres2_from_offset(this, PRES2_OFF_QUEUE_STATS) else {
        return 0;
    };
    pres2_delegating_release(obj)
}

/// Retail `evr.dll` RVA `0x51d80`: when `p_queued` is NULL returns `S_OK`;
/// otherwise the two counts require a D3D9 sample pool.
unsafe extern "win64" fn pres2_get_queue_counts(
    this: usize,
    p_queued: *mut u32,
    p_free: *mut u32,
) -> HRESULT {
    if pres2_from_offset(this, PRES2_OFF_QUEUE_STATS).is_none() {
        return E_INVALIDARG;
    }
    if p_queued.is_null() {
        return S_OK;
    }
    if !writable(p_queued) || !writable(p_free) {
        return E_POINTER;
    }
    crate::types::E_NOTIMPL
}

fn pres2_queue_stats_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            pres2_stats_qi as *const () as usize,
            pres2_stats_add_ref as *const () as usize,
            pres2_stats_release as *const () as usize,
            pres2_get_queue_counts as *const () as usize,
        ])
    })
}

// ============================================================================
// Exported Win64 API
// ============================================================================

/// `HRESULT MFCreateVideoPresenter2(IUnknown *pOwner, REFIID riidDevice, REFIID riid, void **ppVideoPresenter)`
///
/// Matches retail x64 `evr.dll` (ordinal 21, RVA `0x51830`):
/// 1. Returns `E_POINTER` when `ppVideoPresenter` is null or unwritable.
/// 2. Requires `*riidDevice == IID_IDirect3DDevice9` (`E_INVALIDARG`, leaving
///    `*ppVideoPresenter` untouched; `E_POINTER` if `riidDevice` is null/unreadable).
/// 3. Zeroes `*ppVideoPresenter`, validates `riid` (`E_POINTER`), and enforces
///    COM aggregation (`pOwner != NULL` requires `*riid == IID_IUnknown`, else
///    `E_NOINTERFACE`).
pub unsafe extern "win64" fn MFCreateVideoPresenter2(
    p_owner: *mut c_void,
    riid_device: *const Guid,
    riid: *const Guid,
    pp_video_presenter: *mut *mut c_void,
) -> HRESULT {
    if !writable(pp_video_presenter) {
        return E_POINTER;
    }
    if !readable(riid_device) {
        return E_POINTER;
    }
    let dev_iid = std::ptr::read_unaligned(riid_device);
    if dev_iid != IID_IDIRECT3DDEVICE9 {
        return E_INVALIDARG;
    }

    // Entered IClassFactory::CreateInstance (RVA 0x16bf1): zero *ppv first.
    std::ptr::write_unaligned(pp_video_presenter, null_mut());
    if !readable(riid) {
        return E_POINTER;
    }
    let iid = std::ptr::read_unaligned(riid);

    if !p_owner.is_null() {
        if iid != IID_IUnknown {
            return E_NOINTERFACE;
        }
        if !valid_iunknown_target(p_owner) {
            return E_POINTER;
        }
    }

    let mut inner_pres: *mut c_void = null_mut();
    let hr = MFCreateVideoPresenter(
        null_mut(),
        &IID_IDIRECT3DDEVICE9,
        &IID_IMFVideoPresenter,
        &mut inner_pres,
    );
    if hr < 0 || inner_pres.is_null() {
        return if hr < 0 { hr } else { E_POINTER };
    }

    let raw = Box::into_raw(Box::new(EvrVideoPresenter2Obj {
        vtbl_unknown: pres2_unknown_vtable().as_ptr(),
        vtbl_presenter: pres2_presenter_vtable().as_ptr(),
        vtbl_display_control: pres2_display_control_vtable().as_ptr(),
        vtbl_get_service: pres2_get_service_vtable().as_ptr(),
        vtbl_service_client: pres2_service_client_vtable().as_ptr(),
        vtbl_device_id: pres2_device_id_vtable().as_ptr(),
        vtbl_queue_stats: pres2_queue_stats_vtable().as_ptr(),
        outer: p_owner as usize,
        refs: AtomicU32::new(1),
        inner_presenter: inner_pres as usize,
    }));

    let qi_hr = pres2_nondelegating_qi_inner(&*raw, &iid, pp_video_presenter);
    pres2_nondelegating_release(raw);
    qi_hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::evr::{MF_VIDEO_AR_MODE_PRESERVE_PIXEL, MR_VIDEO_ACCELERATION_SERVICE};
    use crate::misc::mfplat::{IID_IMFDXGIDeviceManager, MF_E_SHUTDOWN, MF_E_UNSUPPORTED_SERVICE};
    use crate::types::{FALSE, TRUE};

    unsafe fn vslot<F: Copy>(obj: *mut c_void, slot: usize) -> F {
        let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
        let addr = std::ptr::read_unaligned(vtbl.add(slot));
        std::mem::transmute_copy(&addr)
    }

    #[test]
    fn retail_exports_registered_and_withheld_stay_stubs() {
        let ptr = crate::lookup("evr.dll", "MFCreateVideoPresenter2")
            .expect("evr.dll!MFCreateVideoPresenter2");
        assert_eq!(ptr, MFCreateVideoPresenter2 as *const ());
        assert!(!crate::is_wine_stub(ptr));

        let ota = crate::lookup("evr.dll", "MFCreateVideoOTA").expect("evr.dll!MFCreateVideoOTA");
        assert!(
            crate::is_wine_stub(ota),
            "evr.dll!MFCreateVideoOTA must stay a wine stub"
        );
    }

    #[test]
    fn presenter2_validation_and_unaligned_pointers() {
        unsafe {
            // Null / inaccessible ppVideoPresenter -> E_POINTER.
            assert_eq!(
                MFCreateVideoPresenter2(
                    null_mut(),
                    &IID_IDIRECT3DDEVICE9,
                    &IID_IMFVideoPresenter,
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                MFCreateVideoPresenter2(
                    null_mut(),
                    &IID_IDIRECT3DDEVICE9,
                    &IID_IMFVideoPresenter,
                    0x1000usize as *mut *mut c_void,
                ),
                E_POINTER
            );

            // Unaligned output slot flanked by sentinel bytes.
            let mut out_buf = [0xa5u8; size_of::<*mut c_void>() + 2];
            let unaligned_out = out_buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            let sentinel = 0x1234_5678usize as *mut c_void;

            // Null / inaccessible riidDevice -> E_POINTER, *ppv untouched.
            unaligned_out.write_unaligned(sentinel);
            assert_eq!(
                MFCreateVideoPresenter2(null_mut(), null(), &IID_IMFVideoPresenter, unaligned_out,),
                E_POINTER
            );
            assert_eq!(unaligned_out.read_unaligned(), sentinel);

            assert_eq!(
                MFCreateVideoPresenter2(
                    null_mut(),
                    0x1000usize as *const Guid,
                    &IID_IMFVideoPresenter,
                    unaligned_out,
                ),
                E_POINTER
            );
            assert_eq!(unaligned_out.read_unaligned(), sentinel);

            // Non-IDirect3DDevice9 riidDevice (including Guid::ZERO) -> E_INVALIDARG, *ppv untouched.
            for bad_dev in [Guid::ZERO, IID_IUnknown, IID_IMFVideoPresenter] {
                unaligned_out.write_unaligned(sentinel);
                assert_eq!(
                    MFCreateVideoPresenter2(
                        null_mut(),
                        &bad_dev,
                        &IID_IMFVideoPresenter,
                        unaligned_out,
                    ),
                    E_INVALIDARG
                );
                assert_eq!(unaligned_out.read_unaligned(), sentinel);
            }

            // Null / inaccessible riid -> E_POINTER and zeroes *ppv.
            unaligned_out.write_unaligned(sentinel);
            assert_eq!(
                MFCreateVideoPresenter2(null_mut(), &IID_IDIRECT3DDEVICE9, null(), unaligned_out,),
                E_POINTER
            );
            assert!(unaligned_out.read_unaligned().is_null());

            unaligned_out.write_unaligned(sentinel);
            assert_eq!(
                MFCreateVideoPresenter2(
                    null_mut(),
                    &IID_IDIRECT3DDEVICE9,
                    0x1000usize as *const Guid,
                    unaligned_out,
                ),
                E_POINTER
            );
            assert!(unaligned_out.read_unaligned().is_null());

            // Unsupported riid -> E_NOINTERFACE and zeroes *ppv.
            let unknown_iid = guid("11111111-2222-3333-4444-555555555555");
            unaligned_out.write_unaligned(sentinel);
            assert_eq!(
                MFCreateVideoPresenter2(
                    null_mut(),
                    &IID_IDIRECT3DDEVICE9,
                    &unknown_iid,
                    unaligned_out,
                ),
                E_NOINTERFACE
            );
            assert!(unaligned_out.read_unaligned().is_null());

            // Positive creation with unaligned riidDevice, unaligned riid, and unaligned ppv.
            let mut dev_buf = [0x5au8; size_of::<Guid>() + 2];
            dev_buf
                .as_mut_ptr()
                .add(1)
                .cast::<Guid>()
                .write_unaligned(IID_IDIRECT3DDEVICE9);
            let mut iid_buf = [0x3cu8; size_of::<Guid>() + 2];
            iid_buf
                .as_mut_ptr()
                .add(1)
                .cast::<Guid>()
                .write_unaligned(IID_IMFVideoPresenter);

            unaligned_out.write_unaligned(sentinel);
            assert_eq!(
                MFCreateVideoPresenter2(
                    null_mut(),
                    dev_buf.as_ptr().add(1).cast::<Guid>(),
                    iid_buf.as_ptr().add(1).cast::<Guid>(),
                    unaligned_out,
                ),
                S_OK
            );
            assert_eq!(out_buf[0], 0xa5);
            assert_eq!(out_buf[size_of::<*mut c_void>() + 1], 0xa5);
            let pres = unaligned_out.read_unaligned();
            assert!(!pres.is_null());
            assert_eq!(com_call_release(pres), 0);
        }
    }

    #[test]
    fn presenter2_interfaces_services_display_control_and_stats() {
        unsafe {
            let mut pres: *mut c_void = null_mut();
            assert_eq!(
                MFCreateVideoPresenter2(
                    null_mut(),
                    &IID_IDIRECT3DDEVICE9,
                    &IID_IMFVideoPresenter,
                    &mut pres,
                ),
                S_OK
            );
            assert!(!pres.is_null());

            // Canonical IUnknown identity across every supported interface.
            let mut unk_base: *mut c_void = null_mut();
            assert_eq!(com_call_qi(pres, &IID_IUnknown, &mut unk_base), S_OK);
            assert!(!unk_base.is_null());

            let mut clock_sink: *mut c_void = null_mut();
            let mut vdc: *mut c_void = null_mut();
            let mut get_svc: *mut c_void = null_mut();
            let mut svc_client: *mut c_void = null_mut();
            let mut dev_id: *mut c_void = null_mut();
            let mut stats: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(pres, &IID_IMFClockStateSink, &mut clock_sink),
                S_OK
            );
            assert_eq!(
                com_call_qi(pres, &IID_IMFVideoDisplayControl, &mut vdc),
                S_OK
            );
            assert_eq!(com_call_qi(pres, &IID_IMFGetService, &mut get_svc), S_OK);
            assert_eq!(
                com_call_qi(pres, &IID_IMFTopologyServiceLookupClient, &mut svc_client),
                S_OK
            );
            assert_eq!(com_call_qi(pres, &IID_IMFVideoDeviceID, &mut dev_id), S_OK);
            assert_eq!(
                com_call_qi(pres, &IID_IMFVideoPresenter2QueueStats, &mut stats),
                S_OK
            );

            for iface in [clock_sink, vdc, get_svc, svc_client, dev_id, stats] {
                let mut u: *mut c_void = null_mut();
                assert_eq!(com_call_qi(iface, &IID_IUnknown, &mut u), S_OK);
                assert_eq!(u, unk_base);
                com_call_release(u);
            }

            // IMFVideoDeviceID::GetDeviceID with unaligned output.
            let get_dev_id: unsafe extern "win64" fn(*mut c_void, *mut Guid) -> HRESULT =
                vslot(dev_id, 3);
            let mut id_buf = [0xeeu8; size_of::<Guid>() + 2];
            assert_eq!(
                get_dev_id(dev_id, id_buf.as_mut_ptr().add(1).cast::<Guid>()),
                S_OK
            );
            assert_eq!(
                id_buf.as_ptr().add(1).cast::<Guid>().read_unaligned(),
                IID_IDIRECT3DDEVICE9
            );
            assert_eq!(get_dev_id(dev_id, null_mut()), E_POINTER);

            // Presenter2 queue-stats interface `{7BA3CD5D-...}` (slot 3).
            let get_counts: unsafe extern "win64" fn(*mut c_void, *mut u32, *mut u32) -> HRESULT =
                vslot(stats, 3);
            assert_eq!(get_counts(stats, null_mut(), null_mut()), S_OK);
            let mut q_buf = [0x77u8; 6];
            let mut f_buf = [0x88u8; 6];
            let q_ptr = q_buf.as_mut_ptr().add(1).cast::<u32>();
            let f_ptr = f_buf.as_mut_ptr().add(1).cast::<u32>();
            q_ptr.write_unaligned(99);
            f_ptr.write_unaligned(77);
            assert_eq!(get_counts(stats, q_ptr, null_mut()), E_POINTER);
            assert_eq!(get_counts(stats, q_ptr, f_ptr), crate::types::E_NOTIMPL);
            assert_eq!(q_ptr.read_unaligned(), 99);
            assert_eq!(f_ptr.read_unaligned(), 77);
            assert_eq!(q_buf[0], 0x77);
            assert_eq!(q_buf[5], 0x77);

            // IMFGetService routing preserves Presenter2 identity for MR_VIDEO_RENDER_SERVICE.
            let get_service: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = vslot(get_svc, 3);
            let mut svc_vdc: *mut c_void = null_mut();
            assert_eq!(
                get_service(
                    get_svc,
                    &MR_VIDEO_RENDER_SERVICE,
                    &IID_IMFVideoDisplayControl,
                    &mut svc_vdc,
                ),
                S_OK
            );
            assert_eq!(svc_vdc, vdc);
            com_call_release(svc_vdc);

            let mut dm: *mut c_void = null_mut();
            assert_eq!(
                get_service(
                    get_svc,
                    &MR_VIDEO_ACCELERATION_SERVICE,
                    &IID_IMFDXGIDeviceManager,
                    &mut dm,
                ),
                S_OK
            );
            assert!(!dm.is_null());
            com_call_release(dm);

            let bogus_svc = guid("22222222-3333-4444-5555-666666666666");
            let mut dummy: *mut c_void = null_mut();
            assert_eq!(
                get_service(get_svc, &bogus_svc, &IID_IUnknown, &mut dummy),
                MF_E_UNSUPPORTED_SERVICE
            );

            // IMFVideoDisplayControl state mutations with unaligned rects.
            let set_pos: unsafe extern "win64" fn(
                *mut c_void,
                *const MfVideoNormalizedRect,
                *const EvrRect,
            ) -> HRESULT = vslot(vdc, 5);
            let get_pos: unsafe extern "win64" fn(
                *mut c_void,
                *mut MfVideoNormalizedRect,
                *mut EvrRect,
            ) -> HRESULT = vslot(vdc, 6);
            let set_ar: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(vdc, 7);
            let get_ar: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(vdc, 8);
            let set_hwnd: unsafe extern "win64" fn(*mut c_void, usize) -> HRESULT = vslot(vdc, 9);
            let get_hwnd: unsafe extern "win64" fn(*mut c_void, *mut usize) -> HRESULT =
                vslot(vdc, 10);
            let set_border: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(vdc, 13);
            let get_border: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                vslot(vdc, 14);
            let set_fs: unsafe extern "win64" fn(*mut c_void, BOOL) -> HRESULT = vslot(vdc, 17);
            let get_fs: unsafe extern "win64" fn(*mut c_void, *mut BOOL) -> HRESULT =
                vslot(vdc, 18);

            assert_eq!(set_hwnd(vdc, 0x10042), S_OK);
            let mut hwnd_out = 0usize;
            assert_eq!(get_hwnd(vdc, &mut hwnd_out), S_OK);
            assert_eq!(hwnd_out, 0x10042);

            let want_src = MfVideoNormalizedRect {
                left: 0.125,
                top: 0.25,
                right: 0.875,
                bottom: 0.75,
            };
            let want_dst = EvrRect {
                left: 10,
                top: 20,
                right: 650,
                bottom: 380,
            };
            let mut src_in = [0u8; size_of::<MfVideoNormalizedRect>() + 2];
            let mut dst_in = [0u8; size_of::<EvrRect>() + 2];
            src_in
                .as_mut_ptr()
                .add(1)
                .cast::<MfVideoNormalizedRect>()
                .write_unaligned(want_src);
            dst_in
                .as_mut_ptr()
                .add(1)
                .cast::<EvrRect>()
                .write_unaligned(want_dst);
            assert_eq!(
                set_pos(
                    vdc,
                    src_in.as_ptr().add(1).cast::<MfVideoNormalizedRect>(),
                    dst_in.as_ptr().add(1).cast::<EvrRect>(),
                ),
                S_OK
            );

            let mut src_out = [0u8; size_of::<MfVideoNormalizedRect>() + 2];
            let mut dst_out = [0u8; size_of::<EvrRect>() + 2];
            assert_eq!(
                get_pos(
                    vdc,
                    src_out.as_mut_ptr().add(1).cast::<MfVideoNormalizedRect>(),
                    dst_out.as_mut_ptr().add(1).cast::<EvrRect>(),
                ),
                S_OK
            );
            assert_eq!(
                src_out
                    .as_ptr()
                    .add(1)
                    .cast::<MfVideoNormalizedRect>()
                    .read_unaligned(),
                want_src
            );
            assert_eq!(
                dst_out.as_ptr().add(1).cast::<EvrRect>().read_unaligned(),
                want_dst
            );

            assert_eq!(set_ar(vdc, MF_VIDEO_AR_MODE_PRESERVE_PIXEL), S_OK);
            let mut ar = 0u32;
            assert_eq!(get_ar(vdc, &mut ar), S_OK);
            assert_eq!(ar, MF_VIDEO_AR_MODE_PRESERVE_PIXEL);

            assert_eq!(set_border(vdc, 0x0011_2233), S_OK);
            let mut clr = 0u32;
            assert_eq!(get_border(vdc, &mut clr), S_OK);
            assert_eq!(clr, 0x0011_2233);

            assert_eq!(set_fs(vdc, TRUE), S_OK);
            let mut fs = FALSE;
            assert_eq!(get_fs(vdc, &mut fs), S_OK);
            assert_eq!(fs, TRUE);

            // IMFClockStateSink transitions + InitServicePointers callback check + shutdown.
            let on_start: unsafe extern "win64" fn(*mut c_void, i64, i64) -> HRESULT =
                vslot(pres, 3);
            let on_stop: unsafe extern "win64" fn(*mut c_void, i64) -> HRESULT = vslot(pres, 4);
            let on_pause: unsafe extern "win64" fn(*mut c_void, i64) -> HRESULT = vslot(pres, 5);
            let on_restart: unsafe extern "win64" fn(*mut c_void, i64) -> HRESULT = vslot(pres, 6);
            assert_eq!(on_start(pres, 0, 0), S_OK);
            assert_eq!(on_pause(pres, 0), S_OK);
            assert_eq!(on_restart(pres, 0), S_OK);
            assert_eq!(pres2_on_clock_set_rate(pres as usize, 0, 1.5), S_OK);
            assert_eq!(on_stop(pres, 0), S_OK);

            let init_svc: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
                vslot(svc_client, 3);
            let rel_svc: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(svc_client, 4);
            assert_eq!(init_svc(svc_client, 0x1000usize as *mut c_void), E_POINTER);
            assert_eq!(rel_svc(svc_client), S_OK);
            assert_eq!(on_start(pres, 0, 0), MF_E_SHUTDOWN);

            for iface in [
                stats, dev_id, svc_client, get_svc, vdc, clock_sink, unk_base,
            ] {
                com_call_release(iface);
            }
            assert_eq!(com_call_release(pres), 0);
        }
    }

    #[repr(C)]
    struct TestOuter {
        #[allow(dead_code)]
        vtbl: *const usize,
        qi_calls: AtomicU32,
        add_ref_calls: AtomicU32,
        release_calls: AtomicU32,
        inner_unk: usize,
    }

    unsafe extern "win64" fn outer_qi(
        this: usize,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let o = &*(this as *const TestOuter);
        o.qi_calls.fetch_add(1, Ordering::AcqRel);
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        let iid = std::ptr::read_unaligned(riid);
        if iid == IID_IUnknown {
            o.add_ref_calls.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            return S_OK;
        }
        if o.inner_unk != 0 {
            return com_call_qi(o.inner_unk as *mut c_void, &iid, ppv);
        }
        std::ptr::write_unaligned(ppv, null_mut());
        E_NOINTERFACE
    }

    unsafe extern "win64" fn outer_add_ref(this: usize) -> u32 {
        let o = &*(this as *const TestOuter);
        o.add_ref_calls.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn outer_release(this: usize) -> u32 {
        let o = &*(this as *const TestOuter);
        o.release_calls.fetch_add(1, Ordering::AcqRel) + 1
    }

    #[test]
    fn presenter2_com_aggregation_delegates_without_cycle() {
        unsafe {
            let vtbl = register_vtable([
                outer_qi as *const () as usize,
                outer_add_ref as *const () as usize,
                outer_release as *const () as usize,
            ]);
            let mut outer = TestOuter {
                vtbl: vtbl.as_ptr(),
                qi_calls: AtomicU32::new(0),
                add_ref_calls: AtomicU32::new(0),
                release_calls: AtomicU32::new(0),
                inner_unk: 0,
            };
            let outer_ptr = (&mut outer as *mut TestOuter).cast::<c_void>();

            // Aggregated creation with non-IUnknown riid fails with E_NOINTERFACE.
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                MFCreateVideoPresenter2(
                    outer_ptr,
                    &IID_IDIRECT3DDEVICE9,
                    &IID_IMFVideoPresenter,
                    &mut out,
                ),
                E_NOINTERFACE
            );
            assert!(out.is_null());

            // Inaccessible pOwner with IID_IUnknown fails safely with E_POINTER.
            out = 0x1234usize as *mut c_void;
            assert_eq!(
                MFCreateVideoPresenter2(
                    0x1000usize as *mut c_void,
                    &IID_IDIRECT3DDEVICE9,
                    &IID_IUnknown,
                    &mut out,
                ),
                E_POINTER
            );
            assert!(out.is_null());

            // Valid aggregated creation returns non-delegating IUnknown without AddRef'ing outer.
            let mut inner_unk: *mut c_void = null_mut();
            assert_eq!(
                MFCreateVideoPresenter2(
                    outer_ptr,
                    &IID_IDIRECT3DDEVICE9,
                    &IID_IUnknown,
                    &mut inner_unk,
                ),
                S_OK
            );
            assert!(!inner_unk.is_null());
            outer.inner_unk = inner_unk as usize;
            assert_eq!(outer.add_ref_calls.load(Ordering::Acquire), 0);
            assert_eq!(outer.release_calls.load(Ordering::Acquire), 0);

            // Non-delegating QI for IMFVideoPresenter delegates AddRef to outer.
            let mut pres: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(inner_unk, &IID_IMFVideoPresenter, &mut pres),
                S_OK
            );
            assert!(!pres.is_null());
            assert_eq!(outer.add_ref_calls.load(Ordering::Acquire), 1);

            // QI on exposed interface delegates to outer (returning outer for IUnknown).
            let mut unk_from_pres: *mut c_void = null_mut();
            assert_eq!(com_call_qi(pres, &IID_IUnknown, &mut unk_from_pres), S_OK);
            assert_eq!(unk_from_pres, outer_ptr);
            assert_eq!(outer.qi_calls.load(Ordering::Acquire), 1);
            assert_eq!(outer.add_ref_calls.load(Ordering::Acquire), 2);

            // QI on exposed interface for IMFVideoDisplayControl round-trips via outer -> inner.
            let mut vdc: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(pres, &IID_IMFVideoDisplayControl, &mut vdc),
                S_OK
            );
            assert!(!vdc.is_null());
            assert_eq!(outer.qi_calls.load(Ordering::Acquire), 2);
            assert_eq!(outer.add_ref_calls.load(Ordering::Acquire), 3);

            // Release on exposed interfaces delegates to outer; inner_unk->Release destroys inner.
            com_call_release(vdc);
            com_call_release(unk_from_pres);
            com_call_release(pres);
            assert_eq!(outer.release_calls.load(Ordering::Acquire), 3);

            assert_eq!(com_call_release(inner_unk), 0);
            assert_eq!(outer.release_calls.load(Ordering::Acquire), 3);
        }
    }
}
