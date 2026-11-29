// Ported from Wine 11.23 dlls/mfmediaengine/ (LGPL-2.1-or-later)
//! `mfmediaengine.dll`: Microsoft Media Foundation Media Engine (`IMFMediaEngineClassFactory`,
//! `IMFMediaEngineClassFactoryEx`, `IMFMediaEngine`, `IMFMediaEngineEx`, `IMFMediaError`,
//! `IMFMediaTimeRange`, `IMFMediaEngineAudioEndpointId`, `IMFGetService`).
//!
//! All COM methods taking or returning `f64` are marshaled through `crate::win64_bridge!` +
//! `crate::bridge_entry!` for exact Win64 XMM register conventions on ARM64.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_slot, com_release,
    guid, qi_helper, read_guid, register_vtable_once, warn_qi_failed_once, write_null_out, ComObj,
    ComPtr, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::mferror::{MF_E_INVALIDREQUEST, MF_E_NOT_FOUND, MF_E_SHUTDOWN};
use crate::misc::mfplat::{
    IID_IMFDXGIDeviceManager, IID_IMFGetService, MFCreateAttributes,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::oleaut32::{SysAllocString, SysFreeString};
use crate::strings::{from_wide, to_wide_z};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE,
    HRESULT, S_FALSE, S_OK, TRUE,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Constants, CLSIDs, IIDs & Attribute GUIDs (mfmediaengine.idl)
// ============================================================================

pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;

pub const CLSID_MFMediaEngineClassFactory: Guid = guid("b44392da-499b-446b-a4cb-005fead0e6d5");

pub const IID_IMFMediaError: Guid = guid("fc0e10d2-ab2a-4501-a951-06bb1075184c");
pub const IID_IMFMediaEngineSrcElements: Guid = guid("7a5e5354-b114-4c72-b991-3131d75032ea");
pub const IID_IMFMediaTimeRange: Guid = guid("db71a2fc-078a-414e-9df9-8c2531b0aa6c");
pub const IID_IMFMediaEngine: Guid = guid("98a1b0bb-03eb-4935-ae7c-93c1fa0e1c93");
pub const IID_IMFMediaEngineEx: Guid = guid("83015ead-b1e6-40d0-a98a-37145ffe1ad1");
pub const IID_IMFMediaEngineClassFactory: Guid = guid("4d645ace-26aa-4688-9be1-df3516990b93");
pub const IID_IMFMediaEngineClassFactoryEx: Guid = guid("c56156c6-ea5b-48a5-9df8-fbe035d0929e");
pub const IID_IMFMediaEngineNotify: Guid = guid("fee7c112-e776-42b5-9bbf-0048524e2bd5");
pub const IID_IMFMediaEngineAudioEndpointId: Guid = guid("7a3bac98-0e76-49fb-8c20-8a86fd98eaf2");
pub const IID_IMFMediaEngineExtension: Guid = guid("2f69d622-20b5-41e9-afdf-89ced1dda04e");

// Creation attributes
pub const MF_MEDIA_ENGINE_AUDIO_CATEGORY: Guid = guid("c8d4c51d-350e-41f2-ba46-faebbb0857f6");
pub const MF_MEDIA_ENGINE_AUDIO_ENDPOINT_ROLE: Guid = guid("d2cb93d1-116a-44f2-9385-f7d0fda2fb46");
pub const MF_MEDIA_ENGINE_CALLBACK: Guid = guid("c60381b8-83a4-41f8-a3d0-de05076849a9");
pub const MF_MEDIA_ENGINE_DXGI_MANAGER: Guid = guid("065702da-1094-486d-8617-ee7cc4ee4648");
pub const MF_MEDIA_ENGINE_EXTENSION: Guid = guid("3109fd46-060d-4b62-8dcf-faff811318d2");
pub const MF_MEDIA_ENGINE_PLAYBACK_HWND: Guid = guid("d988879b-67c9-4d92-baa7-6eadd446039d");
pub const MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT: Guid = guid("5066893c-8cf9-42bc-8b8a-472212e52726");

// MF_MEDIA_ENGINE_CREATEFLAGS
pub const MF_MEDIA_ENGINE_AUDIOONLY: u32 = 0x01;
pub const MF_MEDIA_ENGINE_FORCEMUTE: u32 = 0x04;
pub const MF_MEDIA_ENGINE_REAL_TIME_MODE: u32 = 0x08;
pub const MF_MEDIA_ENGINE_CREATEFLAGS_MASK: u32 = 0x1F;

// MF_MEDIA_ENGINE_NETWORK
pub const MF_MEDIA_ENGINE_NETWORK_EMPTY: u16 = 0;
pub const MF_MEDIA_ENGINE_NETWORK_IDLE: u16 = 1;
pub const MF_MEDIA_ENGINE_NETWORK_LOADING: u16 = 2;
pub const MF_MEDIA_ENGINE_NETWORK_NO_SOURCE: u16 = 3;

// MF_MEDIA_ENGINE_ERR
pub const MF_MEDIA_ENGINE_ERR_NOERROR: u32 = 0;
pub const MF_MEDIA_ENGINE_ERR_ABORTED: u32 = 1;
pub const MF_MEDIA_ENGINE_ERR_NETWORK: u32 = 2;
pub const MF_MEDIA_ENGINE_ERR_DECODE: u32 = 3;
pub const MF_MEDIA_ENGINE_ERR_SRC_NOT_SUPPORTED: u32 = 4;
pub const MF_MEDIA_ENGINE_ERR_ENCRYPTED: u32 = 5;

// MF_MEDIA_ENGINE_PRELOAD
pub const MF_MEDIA_ENGINE_PRELOAD_MISSING: u32 = 0;
pub const MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC: u32 = 4;

// MF_MEDIA_ENGINE_CANPLAY
pub const MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED: u32 = 0;
pub const MF_MEDIA_ENGINE_CANPLAY_MAYBE: u32 = 1;
pub const MF_MEDIA_ENGINE_CANPLAY_PROBABLY: u32 = 2;

// MF_MEDIA_ENGINE_READY
pub const MF_MEDIA_ENGINE_READY_HAVE_NOTHING: u16 = 0;
pub const MF_MEDIA_ENGINE_READY_HAVE_METADATA: u16 = 1;
pub const MF_MEDIA_ENGINE_READY_HAVE_ENOUGH_DATA: u16 = 4;

// MF_MEDIA_ENGINE_EVENT
pub const MF_MEDIA_ENGINE_EVENT_LOADSTART: u32 = 1;
pub const MF_MEDIA_ENGINE_EVENT_EMPTIED: u32 = 6;
pub const MF_MEDIA_ENGINE_EVENT_PLAY: u32 = 8;
pub const MF_MEDIA_ENGINE_EVENT_PAUSE: u32 = 9;
pub const MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA: u32 = 10;
pub const MF_MEDIA_ENGINE_EVENT_LOADEDDATA: u32 = 11;
pub const MF_MEDIA_ENGINE_EVENT_WAITING: u32 = 12;
pub const MF_MEDIA_ENGINE_EVENT_PLAYING: u32 = 13;
pub const MF_MEDIA_ENGINE_EVENT_CANPLAY: u32 = 14;
pub const MF_MEDIA_ENGINE_EVENT_SEEKING: u32 = 16;
pub const MF_MEDIA_ENGINE_EVENT_SEEKED: u32 = 17;
pub const MF_MEDIA_ENGINE_EVENT_TIMEUPDATE: u32 = 18;
pub const MF_MEDIA_ENGINE_EVENT_ENDED: u32 = 19;
pub const MF_MEDIA_ENGINE_EVENT_RATECHANGE: u32 = 20;
pub const MF_MEDIA_ENGINE_EVENT_DURATIONCHANGE: u32 = 21;
pub const MF_MEDIA_ENGINE_EVENT_VOLUMECHANGE: u32 = 22;
pub const MF_MEDIA_ENGINE_EVENT_PURGEQUEUEDEVENTS: u32 = 1001;
pub const MF_MEDIA_ENGINE_EVENT_BALANCECHANGE: u32 = 1003;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// IMFMediaError (7 slots)
// ============================================================================

struct MediaErrorInner {
    state: Mutex<(u16, HRESULT)>,
}

impl Drop for MediaErrorInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PMediaError = *mut ComObj<MediaErrorInner>;

unsafe extern "win64" fn err_qi(
    this: PMediaError,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMFMediaError])
}

unsafe extern "win64" fn err_get_code(this: PMediaError) -> u16 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).0
}

unsafe extern "win64" fn err_get_extended_code(this: PMediaError) -> HRESULT {
    if this.is_null() {
        return S_OK;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).1
}

unsafe extern "win64" fn err_set_code(this: PMediaError, code: u32) -> HRESULT {
    if this.is_null() || code > MF_MEDIA_ENGINE_ERR_ENCRYPTED {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).0 = code as u16;
    S_OK
}

unsafe extern "win64" fn err_set_extended_code(this: PMediaError, hr: HRESULT) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).1 = hr;
    S_OK
}

fn media_error_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            err_qi as *const () as usize,
            com_add_ref::<MediaErrorInner> as *const () as usize,
            com_release::<MediaErrorInner> as *const () as usize,
            err_get_code as *const () as usize,
            err_get_extended_code as *const () as usize,
            err_set_code as *const () as usize,
            err_set_extended_code as *const () as usize,
        ]
    })
}

fn create_media_error(code: u16, extended: HRESULT) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(media_error_vtable(), MediaErrorInner { state: Mutex::new((code, extended)) })
        as *mut c_void
}

// ============================================================================
// IMFMediaTimeRange (9 slots; ContainsTime & AddRange bridged)
// ============================================================================

struct TimeRangeInner {
    ranges: Mutex<Vec<(f64, f64)>>,
}

impl Drop for TimeRangeInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PTimeRange = *mut ComObj<TimeRangeInner>;

unsafe extern "win64" fn tr_qi(
    this: PTimeRange,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMFMediaTimeRange])
}

unsafe extern "win64" fn tr_get_length(this: PTimeRange) -> u32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).ranges.lock().unwrap_or_else(|e| e.into_inner()).len() as u32
}

unsafe extern "win64" fn tr_get_start(this: PTimeRange, index: u32, p_start: *mut f64) -> HRESULT {
    if p_start.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ranges = ComObj::inner(this).ranges.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&(start, _)) = ranges.get(index as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p_start, start);
    S_OK
}

unsafe extern "win64" fn tr_get_end(this: PTimeRange, index: u32, p_end: *mut f64) -> HRESULT {
    if p_end.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ranges = ComObj::inner(this).ranges.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&(_, end)) = ranges.get(index as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p_end, end);
    S_OK
}

unsafe extern "win64" fn tr_contains_time(this: PTimeRange, time: f64) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    let ranges = ComObj::inner(this).ranges.lock().unwrap_or_else(|e| e.into_inner());
    if ranges.iter().any(|&(s, e)| time >= s && time <= e) {
        TRUE
    } else {
        FALSE
    }
}
crate::win64_bridge!(fn tr_contains_time(PTimeRange, f64) -> BOOL);

unsafe extern "win64" fn tr_add_range(this: PTimeRange, start: f64, end: f64) -> HRESULT {
    if this.is_null() || start.is_nan() || end.is_nan() || start > end {
        return E_INVALIDARG;
    }
    let mut ranges = ComObj::inner(this).ranges.lock().unwrap_or_else(|e| e.into_inner());
    for r in ranges.iter_mut() {
        if r.0 <= start && r.1 >= end {
            return S_OK;
        }
        if (start >= r.0 && start <= r.1) || (end >= r.0 && end <= r.1) || (start <= r.0 && end >= r.1)
        {
            r.0 = r.0.min(start);
            r.1 = r.1.max(end);
            return S_OK;
        }
    }
    ranges.push((start, end));
    S_OK
}
crate::win64_bridge!(fn tr_add_range(PTimeRange, f64, f64) -> HRESULT);

unsafe extern "win64" fn tr_clear(this: PTimeRange) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).ranges.lock().unwrap_or_else(|e| e.into_inner()).clear();
    S_OK
}

fn time_range_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            tr_qi as *const () as usize,
            com_add_ref::<TimeRangeInner> as *const () as usize,
            com_release::<TimeRangeInner> as *const () as usize,
            tr_get_length as *const () as usize,
            tr_get_start as *const () as usize,
            tr_get_end as *const () as usize,
            crate::bridge_entry!(tr_contains_time) as usize,
            crate::bridge_entry!(tr_add_range) as usize,
            tr_clear as *const () as usize,
        ]
    })
}

fn create_time_range(initial: Option<(f64, f64)>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let mut v = Vec::new();
    if let Some(pair) = initial {
        v.push(pair);
    }
    ComObj::new(time_range_vtable(), TimeRangeInner { ranges: Mutex::new(v) }) as *mut c_void
}

// ============================================================================
// MIME Type Capability Evaluation (`CanPlayType`)
// ============================================================================

fn evaluate_can_play_type(audio_only: bool, mime_raw: &str) -> u32 {
    let trimmed = mime_raw.trim();
    if trimmed.is_empty() {
        return MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED;
    }
    let mut parts = trimmed.split(';');
    let base = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let has_codecs = parts.any(|p| p.trim().to_ascii_lowercase().starts_with("codecs="));

    let is_video = matches!(
        base.as_str(),
        "video/mp4"
            | "video/x-m4v"
            | "video/x-ms-wmv"
            | "video/x-ms-asf"
            | "video/avi"
            | "video/msvideo"
            | "video/x-msvideo"
            | "video/mpeg"
            | "video/3gpp"
    );
    let is_audio = matches!(
        base.as_str(),
        "audio/mp4"
            | "audio/mpeg"
            | "audio/mp3"
            | "audio/wav"
            | "audio/x-wav"
            | "audio/wave"
            | "audio/x-ms-wma"
            | "audio/aac"
            | "audio/aacp"
            | "audio/3gpp"
            | "audio/flac"
    );

    if is_video {
        if audio_only {
            return MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED;
        }
        return if has_codecs {
            MF_MEDIA_ENGINE_CANPLAY_PROBABLY
        } else {
            MF_MEDIA_ENGINE_CANPLAY_MAYBE
        };
    }
    if is_audio {
        return if has_codecs {
            MF_MEDIA_ENGINE_CANPLAY_PROBABLY
        } else {
            MF_MEDIA_ENGINE_CANPLAY_MAYBE
        };
    }
    MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED
}

// ============================================================================
// IMFMediaEngine (45 slots) / IMFMediaEngineEx (82 slots)
// + IMFGetService (4 slots) + IMFMediaEngineAudioEndpointId (5 slots)
// ============================================================================

struct MediaEngineState {
    create_flags: u32,
    shutdown: bool,
    paused: bool,
    seeking: bool,
    ended: bool,
    autoplay: bool,
    looping: bool,
    muted: bool,
    has_video: bool,
    has_audio: bool,
    real_time_mode: bool,
    horizontal_mirror: bool,
    windowless_swapchain: bool,
    time_update_timer: bool,
    network_state: u16,
    ready_state: u16,
    preload: u32,
    error_code: u16,
    extended_error: HRESULT,
    current_time: f64,
    start_time: f64,
    duration: f64,
    default_playback_rate: f64,
    playback_rate: f64,
    volume: f64,
    balance: f64,
    timeline_marker_timer: f64,
    audio_category: u32,
    audio_endpoint_role: u32,
    audio_endpoint_id: String,
    s3d_packing_mode: u32,
    s3d_render_mode: u32,
    video_width: u32,
    video_height: u32,
    current_source: Option<String>,
    callback: Option<Arc<ComPtr>>,
    attributes: Option<ComPtr>,
    extension: Option<Arc<ComPtr>>,
    dxgi_manager: Option<ComPtr>,
    byte_stream: Option<Arc<ComPtr>>,
    video_effects: Vec<(ComPtr, bool)>,
    audio_effects: Vec<(ComPtr, bool)>,
    stream_selections: Vec<bool>,
}

#[repr(C)]
struct MediaEngineObj {
    vtbl_engine: *const usize,
    vtbl_get_service: *const usize,
    vtbl_audio_ep: *const usize,
    refs: AtomicU32,
    state: Mutex<MediaEngineState>,
}

const ME_OFF_GS: usize = std::mem::offset_of!(MediaEngineObj, vtbl_get_service);
const ME_OFF_EP: usize = std::mem::offset_of!(MediaEngineObj, vtbl_audio_ep);

#[inline]
unsafe fn me_from_offset<'a>(this: usize, off: usize) -> Option<&'a MediaEngineObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const MediaEngineObj))
    }
}

unsafe fn me_notify(cb: Option<Arc<ComPtr>>, event: u32, param1: usize, param2: u32) {
    if let Some(c) = cb {
        let p = c.as_ptr();
        if !p.is_null() {
            // IMFMediaEngineNotify::EventNotify = slot 3
            let _ = com_call_slot(p, 3, event as u64, param1 as u64, param2 as u64);
        }
    }
}

/// Clone the `Arc<ComPtr>` while holding the lock (zero COM calls under Mutex) so
/// `IMFMediaEngineNotify::EventNotify` runs strictly after releasing the `MutexGuard`.
fn me_take_cb_ref(st: &MediaEngineState) -> Option<Arc<ComPtr>> {
    st.callback.clone()
}

unsafe fn me_qi_inner(obj: &MediaEngineObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const MediaEngineObj as usize;
    let out = if iid == IID_IUnknown || iid == IID_IMFMediaEngine || iid == IID_IMFMediaEngineEx {
        base
    } else if iid == IID_IMFGetService {
        base + ME_OFF_GS
    } else if iid == IID_IMFMediaEngineAudioEndpointId {
        base + ME_OFF_EP
    } else {
        warn_qi_failed_once("MFMediaEngine", &iid);
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, out as *mut c_void);
    S_OK
}

unsafe fn me_release_inner(base_ptr: *mut MediaEngineObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let to_drop = {
            let mut st = (*base_ptr).state.lock().unwrap_or_else(|e| e.into_inner());
            (
                st.callback.take(),
                st.attributes.take(),
                st.extension.take(),
                st.dxgi_manager.take(),
                st.byte_stream.take(),
                std::mem::take(&mut st.video_effects),
                std::mem::take(&mut st.audio_effects),
            )
        };
        drop(to_drop);
        drop(Box::from_raw(base_ptr));
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn me_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    me_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn me_add_ref(this: usize) -> u32 {
    me_from_offset(this, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn me_release(this: usize) -> u32 {
    me_release_inner(this as *mut MediaEngineObj)
}

unsafe extern "win64" fn me_get_error(this: usize, pp_error: *mut *mut c_void) -> HRESULT {
    if pp_error.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_error);
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    if st.error_code != 0 {
        std::ptr::write_unaligned(pp_error, create_media_error(st.error_code, st.extended_error));
    }
    S_OK
}

unsafe extern "win64" fn me_set_error_code(this: usize, code: u32) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if code > MF_MEDIA_ENGINE_ERR_ENCRYPTED {
        return E_INVALIDARG;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.error_code = code as u16;
    S_OK
}

unsafe extern "win64" fn me_set_source_elements(this: usize, p_elements: *mut c_void) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if p_elements.is_null() {
        return E_INVALIDARG;
    }
    // IMFMediaEngineSrcElements::GetLength = slot 3, GetURL = slot 4
    let count = com_call_slot(p_elements, 3, 0, 0, 0) as u32;
    if count > 0 {
        let mut bstr: *mut u16 = std::ptr::null_mut();
        if com_call_slot(p_elements, 4, 0, (&mut bstr as *mut *mut u16) as u64, 0) == S_OK
            && !bstr.is_null()
        {
            let hr = me_set_source(this, bstr);
            SysFreeString(bstr);
            return hr;
        }
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.network_state = MF_MEDIA_ENGINE_NETWORK_NO_SOURCE;
    st.ready_state = MF_MEDIA_ENGINE_READY_HAVE_NOTHING;
    S_OK
}

unsafe fn me_apply_source(
    obj: &MediaEngineObj,
    url: Option<String>,
    bs: Option<Arc<ComPtr>>,
) -> HRESULT {
    let (cb, old_bs, has_src, auto_play) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            drop(bs);
            return MF_E_SHUTDOWN;
        }
        let has_src = url.as_ref().is_some_and(|s| !s.is_empty()) || bs.is_some();
        st.current_source = url;
        let old_bs = std::mem::replace(&mut st.byte_stream, bs);
        st.error_code = 0;
        st.extended_error = S_OK;
        st.current_time = 0.0;
        st.ended = false;
        st.seeking = false;
        if has_src {
            st.network_state = MF_MEDIA_ENGINE_NETWORK_IDLE;
            st.ready_state = MF_MEDIA_ENGINE_READY_HAVE_ENOUGH_DATA;
            st.has_audio = true;
            st.has_video = (st.create_flags & MF_MEDIA_ENGINE_AUDIOONLY) == 0;
            if st.duration.is_nan() {
                st.duration = 0.0;
            }
            if st.stream_selections.is_empty() {
                st.stream_selections = if st.has_video { vec![true, true] } else { vec![true] };
            }
            if st.autoplay {
                st.paused = false;
            }
        } else {
            st.network_state = MF_MEDIA_ENGINE_NETWORK_NO_SOURCE;
            st.ready_state = MF_MEDIA_ENGINE_READY_HAVE_NOTHING;
            st.has_audio = false;
            st.has_video = false;
            st.duration = f64::NAN;
            st.stream_selections.clear();
        }
        let cb = me_take_cb_ref(&st);
        let ap = st.autoplay;
        (cb, old_bs, has_src, ap)
    };
    drop(old_bs);

    if let Some(c) = cb {
        let p = c.as_ptr();
        let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_PURGEQUEUEDEVENTS as u64, 0, 0);
        if has_src {
            let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_LOADSTART as u64, 0, 0);
            let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_DURATIONCHANGE as u64, 0, 0);
            let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA as u64, 0, 0);
            let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_LOADEDDATA as u64, 0, 0);
            let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_CANPLAY as u64, 0, 0);
            if auto_play {
                let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_PLAY as u64, 0, 0);
                let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_PLAYING as u64, 0, 0);
            }
        } else {
            let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_EMPTIED as u64, 0, 0);
        }
    }
    S_OK
}

unsafe extern "win64" fn me_set_source(this: usize, bstr_url: *const u16) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let url = if bstr_url.is_null() { None } else { Some(from_wide(bstr_url)) };
    me_apply_source(obj, url, None)
}

unsafe extern "win64" fn me_get_current_source(this: usize, p_url: *mut *mut u16) -> HRESULT {
    if p_url.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_url, std::ptr::null_mut());
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let src = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.current_source.clone()
    };
    if let Some(s) = src {
        let w = to_wide_z(&s);
        let bstr = SysAllocString(w.as_ptr());
        if bstr.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(p_url, bstr);
    }
    S_OK
}

unsafe extern "win64" fn me_get_network_state(this: usize) -> u16 {
    me_from_offset(this, 0).map_or(MF_MEDIA_ENGINE_NETWORK_EMPTY, |o| {
        o.state.lock().unwrap_or_else(|e| e.into_inner()).network_state
    })
}

unsafe extern "win64" fn me_get_preload(this: usize) -> u32 {
    me_from_offset(this, 0).map_or(MF_MEDIA_ENGINE_PRELOAD_MISSING, |o| {
        o.state.lock().unwrap_or_else(|e| e.into_inner()).preload
    })
}

unsafe extern "win64" fn me_set_preload(this: usize, preload: u32) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if preload > MF_MEDIA_ENGINE_PRELOAD_AUTOMATIC {
        return E_INVALIDARG;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.preload = preload;
    S_OK
}

unsafe extern "win64" fn me_get_buffered(this: usize, pp_range: *mut *mut c_void) -> HRESULT {
    if pp_range.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_range);
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let dur = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.duration
    };
    let initial = if dur.is_finite() && dur > 0.0 { Some((0.0, dur)) } else { None };
    std::ptr::write_unaligned(pp_range, create_time_range(initial));
    S_OK
}

unsafe extern "win64" fn me_load(this: usize) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (url, bs) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        (st.current_source.clone(), st.byte_stream.clone())
    };
    me_apply_source(obj, url, bs)
}

unsafe extern "win64" fn me_can_play_type(
    this: usize,
    bstr_type: *const u16,
    p_answer: *mut u32,
) -> HRESULT {
    if p_answer.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_answer, MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED);
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (audio_only, ext_arc) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        ((st.create_flags & MF_MEDIA_ENGINE_AUDIOONLY) != 0, st.extension.clone())
    };
    if let Some(ext) = ext_arc {
        // IMFMediaEngineExtension::CanPlayType = slot 3
        let hr = com_call_slot(
            ext.as_ptr(),
            3,
            if audio_only { TRUE as u64 } else { FALSE as u64 },
            bstr_type as u64,
            p_answer as u64,
        );
        if hr == S_OK && std::ptr::read_unaligned(p_answer) != MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED
        {
            return S_OK;
        }
    }
    let mime = if bstr_type.is_null() { String::new() } else { from_wide(bstr_type) };
    std::ptr::write_unaligned(p_answer, evaluate_can_play_type(audio_only, &mime));
    S_OK
}

unsafe extern "win64" fn me_get_ready_state(this: usize) -> u16 {
    me_from_offset(this, 0).map_or(MF_MEDIA_ENGINE_READY_HAVE_NOTHING, |o| {
        o.state.lock().unwrap_or_else(|e| e.into_inner()).ready_state
    })
}

unsafe extern "win64" fn me_is_seeking(this: usize) -> BOOL {
    me_from_offset(this, 0).map_or(FALSE, |o| {
        if o.state.lock().unwrap_or_else(|e| e.into_inner()).seeking {
            TRUE
        } else {
            FALSE
        }
    })
}

unsafe extern "win64" fn me_get_current_time(this: usize) -> f64 {
    me_from_offset(this, 0)
        .map_or(0.0, |o| o.state.lock().unwrap_or_else(|e| e.into_inner()).current_time)
}
crate::win64_bridge!(fn me_get_current_time(usize) -> f64);

unsafe extern "win64" fn me_set_current_time(this: usize, time: f64) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if time.is_nan() {
        return E_INVALIDARG;
    }
    let cb = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        let clamped = if st.duration.is_finite() && st.duration > 0.0 {
            time.clamp(0.0, st.duration)
        } else {
            time.max(0.0)
        };
        st.current_time = clamped;
        st.ended = false;
        st.seeking = false;
        me_take_cb_ref(&st)
    };
    if let Some(c) = cb {
        let p = c.as_ptr();
        let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_SEEKING as u64, 0, 0);
        let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_SEEKED as u64, 0, 0);
        let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_TIMEUPDATE as u64, 0, 0);
    }
    S_OK
}
crate::win64_bridge!(fn me_set_current_time(usize, f64) -> HRESULT);

unsafe extern "win64" fn me_get_start_time(this: usize) -> f64 {
    me_from_offset(this, 0)
        .map_or(0.0, |o| o.state.lock().unwrap_or_else(|e| e.into_inner()).start_time)
}
crate::win64_bridge!(fn me_get_start_time(usize) -> f64);

unsafe extern "win64" fn me_get_duration(this: usize) -> f64 {
    me_from_offset(this, 0)
        .map_or(f64::NAN, |o| o.state.lock().unwrap_or_else(|e| e.into_inner()).duration)
}
crate::win64_bridge!(fn me_get_duration(usize) -> f64);

unsafe extern "win64" fn me_is_paused(this: usize) -> BOOL {
    me_from_offset(this, 0).map_or(TRUE, |o| {
        if o.state.lock().unwrap_or_else(|e| e.into_inner()).paused {
            TRUE
        } else {
            FALSE
        }
    })
}

unsafe extern "win64" fn me_get_default_playback_rate(this: usize) -> f64 {
    me_from_offset(this, 0).map_or(1.0, |o| {
        o.state.lock().unwrap_or_else(|e| e.into_inner()).default_playback_rate
    })
}
crate::win64_bridge!(fn me_get_default_playback_rate(usize) -> f64);

unsafe extern "win64" fn me_set_default_playback_rate(this: usize, rate: f64) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if rate.is_nan() {
        return E_INVALIDARG;
    }
    let cb = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.default_playback_rate != rate {
            st.default_playback_rate = rate;
            me_take_cb_ref(&st)
        } else {
            None
        }
    };
    me_notify(cb, MF_MEDIA_ENGINE_EVENT_RATECHANGE, 0, 0);
    S_OK
}
crate::win64_bridge!(fn me_set_default_playback_rate(usize, f64) -> HRESULT);

unsafe extern "win64" fn me_get_playback_rate(this: usize) -> f64 {
    me_from_offset(this, 0)
        .map_or(1.0, |o| o.state.lock().unwrap_or_else(|e| e.into_inner()).playback_rate)
}
crate::win64_bridge!(fn me_get_playback_rate(usize) -> f64);

unsafe extern "win64" fn me_set_playback_rate(this: usize, rate: f64) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if rate.is_nan() {
        return E_INVALIDARG;
    }
    let cb = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.playback_rate != rate {
            st.playback_rate = rate;
            me_take_cb_ref(&st)
        } else {
            None
        }
    };
    me_notify(cb, MF_MEDIA_ENGINE_EVENT_RATECHANGE, 0, 0);
    S_OK
}
crate::win64_bridge!(fn me_set_playback_rate(usize, f64) -> HRESULT);

unsafe extern "win64" fn me_get_played(this: usize, pp_range: *mut *mut c_void) -> HRESULT {
    if pp_range.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_range);
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let cur = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.current_time
    };
    let initial = if cur > 0.0 { Some((0.0, cur)) } else { None };
    std::ptr::write_unaligned(pp_range, create_time_range(initial));
    S_OK
}

unsafe extern "win64" fn me_get_seekable(this: usize, pp_range: *mut *mut c_void) -> HRESULT {
    me_get_buffered(this, pp_range)
}

unsafe extern "win64" fn me_is_ended(this: usize) -> BOOL {
    me_from_offset(this, 0).map_or(FALSE, |o| {
        if o.state.lock().unwrap_or_else(|e| e.into_inner()).ended {
            TRUE
        } else {
            FALSE
        }
    })
}

unsafe extern "win64" fn me_get_auto_play(this: usize) -> BOOL {
    me_from_offset(this, 0).map_or(FALSE, |o| {
        if o.state.lock().unwrap_or_else(|e| e.into_inner()).autoplay {
            TRUE
        } else {
            FALSE
        }
    })
}

unsafe extern "win64" fn me_set_auto_play(this: usize, autoplay: BOOL) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.autoplay = autoplay != 0;
    S_OK
}

unsafe extern "win64" fn me_get_loop(this: usize) -> BOOL {
    me_from_offset(this, 0).map_or(FALSE, |o| {
        if o.state.lock().unwrap_or_else(|e| e.into_inner()).looping {
            TRUE
        } else {
            FALSE
        }
    })
}

unsafe extern "win64" fn me_set_loop(this: usize, looping: BOOL) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.looping = looping != 0;
    S_OK
}

unsafe extern "win64" fn me_play(this: usize) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (cb, transitioned, ready) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        let was_paused = st.paused;
        st.paused = false;
        st.ended = false;
        let ready = st.ready_state >= MF_MEDIA_ENGINE_READY_HAVE_METADATA;
        (me_take_cb_ref(&st), was_paused, ready)
    };
    if let Some(c) = cb {
        let p = c.as_ptr();
        let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_PURGEQUEUEDEVENTS as u64, 0, 0);
        if transitioned {
            let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_PLAY as u64, 0, 0);
            if ready {
                let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_PLAYING as u64, 0, 0);
            } else {
                let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_WAITING as u64, 0, 0);
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn me_pause(this: usize) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (cb, transitioned) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        let was_playing = !st.paused;
        st.paused = true;
        st.ended = false;
        (me_take_cb_ref(&st), was_playing)
    };
    if let Some(c) = cb {
        let p = c.as_ptr();
        if transitioned {
            let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_TIMEUPDATE as u64, 0, 0);
            let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_PAUSE as u64, 0, 0);
        }
        let _ = com_call_slot(p, 3, MF_MEDIA_ENGINE_EVENT_PURGEQUEUEDEVENTS as u64, 0, 0);
    }
    S_OK
}

unsafe extern "win64" fn me_get_muted(this: usize) -> BOOL {
    me_from_offset(this, 0).map_or(FALSE, |o| {
        if o.state.lock().unwrap_or_else(|e| e.into_inner()).muted {
            TRUE
        } else {
            FALSE
        }
    })
}

unsafe extern "win64" fn me_set_muted(this: usize, muted: BOOL) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let cb = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        let b = muted != 0;
        if st.muted != b {
            st.muted = b;
            me_take_cb_ref(&st)
        } else {
            None
        }
    };
    me_notify(cb, MF_MEDIA_ENGINE_EVENT_VOLUMECHANGE, 0, 0);
    S_OK
}

unsafe extern "win64" fn me_get_volume(this: usize) -> f64 {
    me_from_offset(this, 0)
        .map_or(1.0, |o| o.state.lock().unwrap_or_else(|e| e.into_inner()).volume)
}
crate::win64_bridge!(fn me_get_volume(usize) -> f64);

unsafe extern "win64" fn me_set_volume(this: usize, volume: f64) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if volume.is_nan() || !(0.0..=1.0).contains(&volume) {
        return E_INVALIDARG;
    }
    let cb = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.volume != volume {
            st.volume = volume;
            me_take_cb_ref(&st)
        } else {
            None
        }
    };
    me_notify(cb, MF_MEDIA_ENGINE_EVENT_VOLUMECHANGE, 0, 0);
    S_OK
}
crate::win64_bridge!(fn me_set_volume(usize, f64) -> HRESULT);

unsafe extern "win64" fn me_has_video(this: usize) -> BOOL {
    me_from_offset(this, 0).map_or(FALSE, |o| {
        if o.state.lock().unwrap_or_else(|e| e.into_inner()).has_video {
            TRUE
        } else {
            FALSE
        }
    })
}

unsafe extern "win64" fn me_has_audio(this: usize) -> BOOL {
    me_from_offset(this, 0).map_or(FALSE, |o| {
        if o.state.lock().unwrap_or_else(|e| e.into_inner()).has_audio {
            TRUE
        } else {
            FALSE
        }
    })
}

unsafe extern "win64" fn me_get_native_video_size(
    this: usize,
    cx: *mut u32,
    cy: *mut u32,
) -> HRESULT {
    if cx.is_null() && cy.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    if st.video_width == 0 && st.video_height == 0 {
        return E_FAIL;
    }
    if !cx.is_null() {
        std::ptr::write_unaligned(cx, st.video_width);
    }
    if !cy.is_null() {
        std::ptr::write_unaligned(cy, st.video_height);
    }
    S_OK
}

unsafe extern "win64" fn me_get_video_aspect_ratio(
    this: usize,
    cx: *mut u32,
    cy: *mut u32,
) -> HRESULT {
    if cx.is_null() && cy.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    if st.video_width == 0 && st.video_height == 0 {
        return E_FAIL;
    }
    if !cx.is_null() {
        std::ptr::write_unaligned(cx, 1);
    }
    if !cy.is_null() {
        std::ptr::write_unaligned(cy, 1);
    }
    S_OK
}

unsafe extern "win64" fn me_shutdown(this: usize) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let to_drop = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.shutdown = true;
        (
            st.byte_stream.take(),
            std::mem::take(&mut st.video_effects),
            std::mem::take(&mut st.audio_effects),
        )
    };
    drop(to_drop);
    S_OK
}

unsafe extern "win64" fn me_transfer_video_frame(
    this: usize,
    p_surface: *mut c_void,
    _src: *const c_void,
    _dst: *const c_void,
    _color: *const c_void,
) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    if p_surface.is_null() {
        return E_INVALIDARG;
    }
    S_FALSE
}

unsafe extern "win64" fn me_on_video_stream_tick(this: usize, p_pts: *mut i64) -> HRESULT {
    if p_pts.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_pts, i64::MIN);
    S_FALSE
}

// IMFMediaEngineEx methods (slots 45..81)
unsafe extern "win64" fn me_set_source_from_bytestream(
    this: usize,
    p_bytestream: *mut c_void,
    bstr_url: *const u16,
) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if p_bytestream.is_null() {
        return E_INVALIDARG;
    }
    let url = if bstr_url.is_null() { None } else { Some(from_wide(bstr_url)) };
    me_apply_source(obj, url, ComPtr::retain(p_bytestream).map(Arc::new))
}

unsafe extern "win64" fn me_get_statistics(
    this: usize,
    _stat_id: u32,
    p_stat: *mut u8,
) -> HRESULT {
    if p_stat.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    // Zero-init 24-byte PROPVARIANT with VT_UI4 = 19, value = 0
    std::ptr::write_bytes(p_stat, 0, 24);
    std::ptr::write_unaligned(p_stat as *mut u16, 19u16);
    S_OK
}

unsafe extern "win64" fn me_update_video_stream(
    this: usize,
    _src: *const c_void,
    _dst: *const c_void,
    _border: *const c_void,
) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    S_OK
}

unsafe extern "win64" fn me_get_balance(this: usize) -> f64 {
    me_from_offset(this, 0)
        .map_or(0.0, |o| o.state.lock().unwrap_or_else(|e| e.into_inner()).balance)
}
crate::win64_bridge!(fn me_get_balance(usize) -> f64);

unsafe extern "win64" fn me_set_balance(this: usize, balance: f64) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if balance.is_nan() || !(-1.0..=1.0).contains(&balance) {
        return E_INVALIDARG;
    }
    let cb = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.balance != balance {
            st.balance = balance;
            me_take_cb_ref(&st)
        } else {
            None
        }
    };
    me_notify(cb, MF_MEDIA_ENGINE_EVENT_BALANCECHANGE, 0, 0);
    S_OK
}
crate::win64_bridge!(fn me_set_balance(usize, f64) -> HRESULT);

unsafe extern "win64" fn me_is_playback_rate_supported(this: usize, rate: f64) -> BOOL {
    if me_from_offset(this, 0).is_none() || rate.is_nan() {
        return FALSE;
    }
    if (0.0..=16.0).contains(&rate) {
        TRUE
    } else {
        FALSE
    }
}
crate::win64_bridge!(fn me_is_playback_rate_supported(usize, f64) -> BOOL);

unsafe extern "win64" fn me_frame_step(this: usize, _forward: BOOL) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    S_OK
}

unsafe extern "win64" fn me_get_resource_characteristics(
    this: usize,
    p_flags: *mut u32,
) -> HRESULT {
    if p_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    // MFMEDIASOURCE_CAN_SEEK | MFMEDIASOURCE_CAN_PAUSE
    let flags = if st.current_source.is_some() || st.byte_stream.is_some() { 0x06 } else { 0 };
    std::ptr::write_unaligned(p_flags, flags);
    S_OK
}

unsafe extern "win64" fn me_get_presentation_attribute(
    this: usize,
    _attr: *const Guid,
    p_val: *mut u8,
) -> HRESULT {
    if !p_val.is_null() {
        std::ptr::write_bytes(p_val, 0, 24);
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    MF_E_NOT_FOUND
}

unsafe extern "win64" fn me_get_number_of_streams(this: usize, p_count: *mut u32) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_count, st.stream_selections.len() as u32);
    S_OK
}

unsafe extern "win64" fn me_get_stream_attribute(
    this: usize,
    _idx: u32,
    _attr: *const Guid,
    p_val: *mut u8,
) -> HRESULT {
    if !p_val.is_null() {
        std::ptr::write_bytes(p_val, 0, 24);
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    MF_E_NOT_FOUND
}

unsafe extern "win64" fn me_get_stream_selection(
    this: usize,
    idx: u32,
    p_enabled: *mut BOOL,
) -> HRESULT {
    if p_enabled.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    let Some(&sel) = st.stream_selections.get(idx as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p_enabled, if sel { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn me_set_stream_selection(
    this: usize,
    idx: u32,
    enabled: BOOL,
) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    let Some(slot) = st.stream_selections.get_mut(idx as usize) else {
        return E_INVALIDARG;
    };
    *slot = enabled != 0;
    S_OK
}

unsafe extern "win64" fn me_apply_stream_selections(this: usize) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    S_OK
}

unsafe extern "win64" fn me_is_protected(this: usize, p_prot: *mut BOOL) -> HRESULT {
    if p_prot.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_prot, FALSE);
    S_OK
}

unsafe extern "win64" fn me_insert_video_effect(
    this: usize,
    p_effect: *mut c_void,
    is_optional: BOOL,
) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(cp) = ComPtr::retain(p_effect) else {
        return E_POINTER;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        drop(st);
        drop(cp);
        return MF_E_SHUTDOWN;
    }
    st.video_effects.push((cp, is_optional != 0));
    S_OK
}

unsafe extern "win64" fn me_insert_audio_effect(
    this: usize,
    p_effect: *mut c_void,
    is_optional: BOOL,
) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(cp) = ComPtr::retain(p_effect) else {
        return E_POINTER;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        drop(st);
        drop(cp);
        return MF_E_SHUTDOWN;
    }
    st.audio_effects.push((cp, is_optional != 0));
    S_OK
}

unsafe extern "win64" fn me_remove_all_effects(this: usize) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (v, a) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        (std::mem::take(&mut st.video_effects), std::mem::take(&mut st.audio_effects))
    };
    drop(v);
    drop(a);
    S_OK
}

unsafe extern "win64" fn me_set_timeline_marker_timer(this: usize, timeout: f64) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.timeline_marker_timer = timeout;
    S_OK
}
crate::win64_bridge!(fn me_set_timeline_marker_timer(usize, f64) -> HRESULT);

unsafe extern "win64" fn me_get_timeline_marker_timer(
    this: usize,
    p_timeout: *mut f64,
) -> HRESULT {
    if p_timeout.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_timeout, st.timeline_marker_timer);
    S_OK
}

unsafe extern "win64" fn me_cancel_timeline_marker_timer(this: usize) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.timeline_marker_timer = f64::NAN;
    S_OK
}

unsafe extern "win64" fn me_is_stereo_3d(this: usize) -> BOOL {
    let _ = this;
    FALSE
}

unsafe extern "win64" fn me_get_s3d_packing(this: usize, p_mode: *mut u32) -> HRESULT {
    if p_mode.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_mode, st.s3d_packing_mode);
    S_OK
}

unsafe extern "win64" fn me_set_s3d_packing(this: usize, mode: u32) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.s3d_packing_mode = mode;
    S_OK
}

unsafe extern "win64" fn me_get_s3d_render(this: usize, p_mode: *mut u32) -> HRESULT {
    if p_mode.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_mode, st.s3d_render_mode);
    S_OK
}

unsafe extern "win64" fn me_set_s3d_render(this: usize, mode: u32) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.s3d_render_mode = mode;
    S_OK
}

unsafe extern "win64" fn me_enable_windowless_swapchain(this: usize, enable: BOOL) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.windowless_swapchain = enable != 0;
    S_OK
}

unsafe extern "win64" fn me_get_video_swapchain_handle(
    this: usize,
    p_handle: *mut *mut c_void,
) -> HRESULT {
    write_null_out(p_handle);
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    MF_E_INVALIDREQUEST
}

unsafe extern "win64" fn me_enable_horizontal_mirror(this: usize, enable: BOOL) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.horizontal_mirror = enable != 0;
    S_OK
}

unsafe extern "win64" fn me_get_audio_category(this: usize, p_cat: *mut u32) -> HRESULT {
    if p_cat.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_cat, st.audio_category);
    S_OK
}

unsafe extern "win64" fn me_set_audio_category(this: usize, cat: u32) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.audio_category = cat;
    S_OK
}

unsafe extern "win64" fn me_get_audio_endpoint_role(this: usize, p_role: *mut u32) -> HRESULT {
    if p_role.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_role, st.audio_endpoint_role);
    S_OK
}

unsafe extern "win64" fn me_set_audio_endpoint_role(this: usize, role: u32) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.audio_endpoint_role = role;
    S_OK
}

unsafe extern "win64" fn me_get_real_time_mode(this: usize, p_enabled: *mut BOOL) -> HRESULT {
    if p_enabled.is_null() {
        return E_POINTER;
    }
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_enabled, if st.real_time_mode { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn me_set_real_time_mode(this: usize, enable: BOOL) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.real_time_mode = enable != 0;
    S_OK
}

unsafe extern "win64" fn me_set_current_time_ex(
    this: usize,
    seektime: f64,
    _mode: u32,
) -> HRESULT {
    me_set_current_time(this, seektime)
}
crate::win64_bridge!(fn me_set_current_time_ex(usize, f64, u32) -> HRESULT);

unsafe extern "win64" fn me_enable_time_update_timer(this: usize, enable: BOOL) -> HRESULT {
    let Some(obj) = me_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.time_update_timer = enable != 0;
    S_OK
}

// Secondary IMFGetService (4 slots)
unsafe extern "win64" fn me_gs_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = me_from_offset(this, ME_OFF_GS) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    me_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn me_gs_add_ref(this: usize) -> u32 {
    me_from_offset(this, ME_OFF_GS).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn me_gs_release(this: usize) -> u32 {
    if this < ME_OFF_GS {
        return 0;
    }
    me_release_inner((this - ME_OFF_GS) as *mut MediaEngineObj)
}
unsafe extern "win64" fn me_gs_get_service(
    this: usize,
    _guid_svc: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if me_from_offset(this, ME_OFF_GS).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

// Secondary IMFMediaEngineAudioEndpointId (5 slots)
unsafe extern "win64" fn me_ep_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = me_from_offset(this, ME_OFF_EP) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    me_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn me_ep_add_ref(this: usize) -> u32 {
    me_from_offset(this, ME_OFF_EP).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn me_ep_release(this: usize) -> u32 {
    if this < ME_OFF_EP {
        return 0;
    }
    me_release_inner((this - ME_OFF_EP) as *mut MediaEngineObj)
}
unsafe extern "win64" fn me_ep_set_id(this: usize, id: *const u16) -> HRESULT {
    let Some(obj) = me_from_offset(this, ME_OFF_EP) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    st.audio_endpoint_id = if id.is_null() { String::new() } else { from_wide(id) };
    S_OK
}
unsafe extern "win64" fn me_ep_get_id(this: usize, p_id: *mut *mut u16) -> HRESULT {
    if p_id.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_id, std::ptr::null_mut());
    let Some(obj) = me_from_offset(this, ME_OFF_EP) else {
        return E_INVALIDARG;
    };
    let s = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.audio_endpoint_id.clone()
    };
    let w = to_wide_z(&s);
    let mem = CoTaskMemAlloc(w.len() * 2) as *mut u16;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, mem as *mut u8, w.len() * 2);
    std::ptr::write_unaligned(p_id, mem);
    S_OK
}

fn media_engine_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 82]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            me_qi as *const () as usize,
            me_add_ref as *const () as usize,
            me_release as *const () as usize,
            me_get_error as *const () as usize,
            me_set_error_code as *const () as usize,
            me_set_source_elements as *const () as usize,
            me_set_source as *const () as usize,
            me_get_current_source as *const () as usize,
            me_get_network_state as *const () as usize,
            me_get_preload as *const () as usize,
            me_set_preload as *const () as usize,
            me_get_buffered as *const () as usize,
            me_load as *const () as usize,
            me_can_play_type as *const () as usize,
            me_get_ready_state as *const () as usize,
            me_is_seeking as *const () as usize,
            crate::bridge_entry!(me_get_current_time) as usize,
            crate::bridge_entry!(me_set_current_time) as usize,
            crate::bridge_entry!(me_get_start_time) as usize,
            crate::bridge_entry!(me_get_duration) as usize,
            me_is_paused as *const () as usize,
            crate::bridge_entry!(me_get_default_playback_rate) as usize,
            crate::bridge_entry!(me_set_default_playback_rate) as usize,
            crate::bridge_entry!(me_get_playback_rate) as usize,
            crate::bridge_entry!(me_set_playback_rate) as usize,
            me_get_played as *const () as usize,
            me_get_seekable as *const () as usize,
            me_is_ended as *const () as usize,
            me_get_auto_play as *const () as usize,
            me_set_auto_play as *const () as usize,
            me_get_loop as *const () as usize,
            me_set_loop as *const () as usize,
            me_play as *const () as usize,
            me_pause as *const () as usize,
            me_get_muted as *const () as usize,
            me_set_muted as *const () as usize,
            crate::bridge_entry!(me_get_volume) as usize,
            crate::bridge_entry!(me_set_volume) as usize,
            me_has_video as *const () as usize,
            me_has_audio as *const () as usize,
            me_get_native_video_size as *const () as usize,
            me_get_video_aspect_ratio as *const () as usize,
            me_shutdown as *const () as usize,
            me_transfer_video_frame as *const () as usize,
            me_on_video_stream_tick as *const () as usize,
            // IMFMediaEngineEx (45..81)
            me_set_source_from_bytestream as *const () as usize,
            me_get_statistics as *const () as usize,
            me_update_video_stream as *const () as usize,
            crate::bridge_entry!(me_get_balance) as usize,
            crate::bridge_entry!(me_set_balance) as usize,
            crate::bridge_entry!(me_is_playback_rate_supported) as usize,
            me_frame_step as *const () as usize,
            me_get_resource_characteristics as *const () as usize,
            me_get_presentation_attribute as *const () as usize,
            me_get_number_of_streams as *const () as usize,
            me_get_stream_attribute as *const () as usize,
            me_get_stream_selection as *const () as usize,
            me_set_stream_selection as *const () as usize,
            me_apply_stream_selections as *const () as usize,
            me_is_protected as *const () as usize,
            me_insert_video_effect as *const () as usize,
            me_insert_audio_effect as *const () as usize,
            me_remove_all_effects as *const () as usize,
            crate::bridge_entry!(me_set_timeline_marker_timer) as usize,
            me_get_timeline_marker_timer as *const () as usize,
            me_cancel_timeline_marker_timer as *const () as usize,
            me_is_stereo_3d as *const () as usize,
            me_get_s3d_packing as *const () as usize,
            me_set_s3d_packing as *const () as usize,
            me_get_s3d_render as *const () as usize,
            me_set_s3d_render as *const () as usize,
            me_enable_windowless_swapchain as *const () as usize,
            me_get_video_swapchain_handle as *const () as usize,
            me_enable_horizontal_mirror as *const () as usize,
            me_get_audio_category as *const () as usize,
            me_set_audio_category as *const () as usize,
            me_get_audio_endpoint_role as *const () as usize,
            me_set_audio_endpoint_role as *const () as usize,
            me_get_real_time_mode as *const () as usize,
            me_set_real_time_mode as *const () as usize,
            crate::bridge_entry!(me_set_current_time_ex) as usize,
            me_enable_time_update_timer as *const () as usize,
        ]
    })
}

fn me_gs_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            me_gs_qi as *const () as usize,
            me_gs_add_ref as *const () as usize,
            me_gs_release as *const () as usize,
            me_gs_get_service as *const () as usize,
        ]
    })
}

fn me_ep_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            me_ep_qi as *const () as usize,
            me_ep_add_ref as *const () as usize,
            me_ep_release as *const () as usize,
            me_ep_set_id as *const () as usize,
            me_ep_get_id as *const () as usize,
        ]
    })
}

// ============================================================================
// IMFMediaEngineClassFactory / IMFMediaEngineClassFactoryEx (9 slots)
// ============================================================================

struct MediaEngineFactoryInner;
type PMEFactory = *mut ComObj<MediaEngineFactoryInner>;

unsafe extern "win64" fn mef_qi(
    this: PMEFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IMFMediaEngineClassFactory, IID_IMFMediaEngineClassFactoryEx],
    )
}

unsafe extern "win64" fn mef_create_instance(
    this: PMEFactory,
    flags: u32,
    p_attr: *mut c_void,
    pp_engine: *mut *mut c_void,
) -> HRESULT {
    if pp_engine.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_engine);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_attr.is_null() {
        return E_POINTER;
    }

    // IMFAttributes::GetUnknown = slot 17
    let mut cb_raw: *mut c_void = std::ptr::null_mut();
    let hr_cb = com_call_slot(
        p_attr,
        17,
        (&MF_MEDIA_ENGINE_CALLBACK as *const Guid) as u64,
        (&IID_IMFMediaEngineNotify as *const Guid) as u64,
        (&mut cb_raw as *mut *mut c_void) as u64,
    );
    if hr_cb < 0 || cb_raw.is_null() {
        return hr_cb.min(E_INVALIDARG);
    }

    let mut ext_raw: *mut c_void = std::ptr::null_mut();
    let _ = com_call_slot(
        p_attr,
        17,
        (&MF_MEDIA_ENGINE_EXTENSION as *const Guid) as u64,
        (&IID_IMFMediaEngineExtension as *const Guid) as u64,
        (&mut ext_raw as *mut *mut c_void) as u64,
    );

    let mut dxgi_raw: *mut c_void = std::ptr::null_mut();
    let _ = com_call_slot(
        p_attr,
        17,
        (&MF_MEDIA_ENGINE_DXGI_MANAGER as *const Guid) as u64,
        (&IID_IMFDXGIDeviceManager as *const Guid) as u64,
        (&mut dxgi_raw as *mut *mut c_void) as u64,
    );

    // IMFAttributes::GetUINT32 = slot 7
    let mut audio_cat = 0u32;
    let _ = com_call_slot(
        p_attr,
        7,
        (&MF_MEDIA_ENGINE_AUDIO_CATEGORY as *const Guid) as u64,
        (&mut audio_cat as *mut u32) as u64,
        0,
    );
    let mut audio_role = 1u32; // eMultimedia
    let _ = com_call_slot(
        p_attr,
        7,
        (&MF_MEDIA_ENGINE_AUDIO_ENDPOINT_ROLE as *const Guid) as u64,
        (&mut audio_role as *mut u32) as u64,
        0,
    );

    // Clone attributes into our own store
    let mut own_attrs: *mut c_void = std::ptr::null_mut();
    if MFCreateAttributes(&mut own_attrs, 4) == S_OK && !own_attrs.is_null() {
        // IMFAttributes::CopyAllItems = slot 32
        let _ = com_call_slot(p_attr, 32, own_attrs as u64, 0, 0);
    }

    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let engine = Box::new(MediaEngineObj {
        vtbl_engine: media_engine_vtable(),
        vtbl_get_service: me_gs_vtable(),
        vtbl_audio_ep: me_ep_vtable(),
        refs: AtomicU32::new(1),
        state: Mutex::new(MediaEngineState {
            create_flags: flags & MF_MEDIA_ENGINE_CREATEFLAGS_MASK,
            shutdown: false,
            paused: true,
            seeking: false,
            ended: false,
            autoplay: false,
            looping: false,
            muted: (flags & MF_MEDIA_ENGINE_FORCEMUTE) != 0,
            has_video: false,
            has_audio: false,
            real_time_mode: (flags & MF_MEDIA_ENGINE_REAL_TIME_MODE) != 0,
            horizontal_mirror: false,
            windowless_swapchain: false,
            time_update_timer: false,
            network_state: MF_MEDIA_ENGINE_NETWORK_EMPTY,
            ready_state: MF_MEDIA_ENGINE_READY_HAVE_NOTHING,
            preload: MF_MEDIA_ENGINE_PRELOAD_MISSING,
            error_code: 0,
            extended_error: S_OK,
            current_time: 0.0,
            start_time: 0.0,
            duration: f64::NAN,
            default_playback_rate: 1.0,
            playback_rate: 1.0,
            volume: 1.0,
            balance: 0.0,
            timeline_marker_timer: f64::NAN,
            audio_category: audio_cat,
            audio_endpoint_role: audio_role,
            audio_endpoint_id: String::new(),
            s3d_packing_mode: 0,
            s3d_render_mode: 0,
            video_width: 0,
            video_height: 0,
            current_source: None,
            callback: ComPtr::from_raw(cb_raw).map(Arc::new),
            attributes: ComPtr::from_raw(own_attrs),
            extension: ComPtr::from_raw(ext_raw).map(Arc::new),
            dxgi_manager: ComPtr::from_raw(dxgi_raw),
            byte_stream: None,
            video_effects: Vec::new(),
            audio_effects: Vec::new(),
            stream_selections: Vec::new(),
        }),
    });

    std::ptr::write_unaligned(pp_engine, Box::into_raw(engine) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn mef_create_time_range(
    this: PMEFactory,
    pp_range: *mut *mut c_void,
) -> HRESULT {
    if pp_range.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_range);
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_range, create_time_range(None));
    S_OK
}

unsafe extern "win64" fn mef_create_error(
    this: PMEFactory,
    pp_error: *mut *mut c_void,
) -> HRESULT {
    if pp_error.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_error);
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_error, create_media_error(0, S_OK));
    S_OK
}

unsafe extern "win64" fn mef_create_mse(
    this: PMEFactory,
    _flags: u32,
    _attr: *mut c_void,
    pp_mse: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_mse);
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mef_create_media_keys(
    this: PMEFactory,
    _key_sys: *const u16,
    _store: *const u16,
    pp_keys: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_keys);
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mef_is_type_supported(
    this: PMEFactory,
    bstr_type: *const u16,
    bstr_key_sys: *const u16,
    p_supported: *mut BOOL,
) -> HRESULT {
    if p_supported.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_supported, FALSE);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let key_sys = if bstr_key_sys.is_null() { String::new() } else { from_wide(bstr_key_sys) };
    if !key_sys.is_empty() {
        // DRM key systems are not supported.
        return S_OK;
    }
    let mime = if bstr_type.is_null() { String::new() } else { from_wide(bstr_type) };
    let res = evaluate_can_play_type(false, &mime) != MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED;
    std::ptr::write_unaligned(p_supported, if res { TRUE } else { FALSE });
    S_OK
}

fn me_factory_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mef_qi as *const () as usize,
            com_add_ref::<MediaEngineFactoryInner> as *const () as usize,
            com_release::<MediaEngineFactoryInner> as *const () as usize,
            mef_create_instance as *const () as usize,
            mef_create_time_range as *const () as usize,
            mef_create_error as *const () as usize,
            mef_create_mse as *const () as usize,
            mef_create_media_keys as *const () as usize,
            mef_is_type_supported as *const () as usize,
        ]
    })
}

// ============================================================================
// IClassFactory (5 slots)
// ============================================================================

struct ClassFactoryInner;
type PClassFactory = *mut ComObj<ClassFactoryInner>;

unsafe extern "win64" fn cf_qi(
    this: PClassFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: PClassFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let fac = ComObj::new(me_factory_vtable(), MediaEngineFactoryInner);
    let hr = mef_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

unsafe extern "win64" fn cf_lock_server(this: PClassFactory, _lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn class_factory_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            com_release::<ClassFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ============================================================================
// Win64 DLL Exports (column 0, before unit tests)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if riid.is_null() {
        return E_INVALIDARG;
    }
    if clsid == CLSID_MFMediaEngineClassFactory {
        let cf = ComObj::new(class_factory_vtable(), ClassFactoryInner);
        let hr = cf_qi(cf, riid, ppv);
        ComObj::release(cf);
        hr
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    _activatable_class_id: *mut c_void,
    pp_factory: *mut *mut c_void,
) -> HRESULT {
    if pp_factory.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_factory);
    CLASS_E_CLASSNOTAVAILABLE
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};

    struct DummyNotify {
        events: Mutex<Vec<u32>>,
    }

    unsafe extern "win64" fn notify_qi(
        this: *mut ComObj<DummyNotify>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IMFMediaEngineNotify])
    }
    unsafe extern "win64" fn notify_event(
        this: *mut ComObj<DummyNotify>,
        event: u32,
        _p1: usize,
        _p2: u32,
    ) -> HRESULT {
        ComObj::inner(this).events.lock().unwrap().push(event);
        S_OK
    }

    fn dummy_notify_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                notify_qi as *const () as usize,
                com_add_ref::<DummyNotify> as *const () as usize,
                com_release::<DummyNotify> as *const () as usize,
                notify_event as *const () as usize,
            ]
        })
    }

    #[test]
    fn mfmediaengine_factory_engine_state_machine_and_can_play_type() {
        unsafe {
            // DllGetClassObject -> IClassFactory -> IMFMediaEngineClassFactory
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MFMediaEngineClassFactory, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mef: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IMFMediaEngineClassFactoryEx as *const Guid) as u64,
                    (&mut mef as *mut *mut c_void) as u64,
                ),
                S_OK
            );

            // CreateError & CreateTimeRange
            let mut err: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(mef, 5, (&mut err as *mut *mut c_void) as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(err, 5, MF_MEDIA_ENGINE_ERR_DECODE as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(err, 3, 0, 0, 0) as u16, MF_MEDIA_ENGINE_ERR_DECODE as u16);

            let mut tr: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(mef, 4, (&mut tr as *mut *mut c_void) as u64, 0, 0), S_OK);
            assert_eq!(tr_add_range(tr as PTimeRange, 1.0, 5.0), S_OK);
            assert_eq!(tr_add_range(tr as PTimeRange, 4.0, 8.0), S_OK);
            assert_eq!(tr_get_length(tr as PTimeRange), 1);
            assert_eq!(tr_contains_time(tr as PTimeRange, 6.5), TRUE);
            assert_eq!(tr_contains_time(tr as PTimeRange, 9.0), FALSE);
            com_call_release(tr);
            com_call_release(err);

            // CreateInstance with callback attribute
            let notify = ComObj::new(dummy_notify_vtbl(), DummyNotify { events: Mutex::new(Vec::new()) });
            let mut attrs: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateAttributes(&mut attrs, 2), S_OK);
            // IMFAttributes::SetUnknown = slot 27
            assert_eq!(
                com_call_slot(
                    attrs,
                    27,
                    (&MF_MEDIA_ENGINE_CALLBACK as *const Guid) as u64,
                    notify as u64,
                    0,
                ),
                S_OK
            );

            let mut engine: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    mef,
                    3,
                    0,
                    attrs as u64,
                    (&mut engine as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert!(!engine.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // QI to IMFMediaEngineEx & IMFMediaEngineAudioEndpointId
            let mut ex: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(engine, &IID_IMFMediaEngineEx, &mut ex), S_OK);
            let mut ep: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(engine, &IID_IMFMediaEngineAudioEndpointId, &mut ep), S_OK);
            com_call_release(ep);

            // CanPlayType
            let mut ans = 99u32;
            let mp4 = to_wide_z("video/mp4; codecs=\"avc1.42E01E\"");
            assert_eq!(
                com_call_slot(engine, 13, mp4.as_ptr() as u64, (&mut ans as *mut u32) as u64, 0),
                S_OK
            );
            assert_eq!(ans, MF_MEDIA_ENGINE_CANPLAY_PROBABLY);

            let wav = to_wide_z("audio/wav");
            assert_eq!(
                com_call_slot(engine, 13, wav.as_ptr() as u64, (&mut ans as *mut u32) as u64, 0),
                S_OK
            );
            assert_eq!(ans, MF_MEDIA_ENGINE_CANPLAY_MAYBE);

            let bogus = to_wide_z("application/x-unknown");
            assert_eq!(
                com_call_slot(engine, 13, bogus.as_ptr() as u64, (&mut ans as *mut u32) as u64, 0),
                S_OK
            );
            assert_eq!(ans, MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED);

            // SetSource / GetCurrentSource / Play / Pause / Seek / Volume / Muted
            let src = to_wide_z("file:///C:/video.mp4");
            assert_eq!(com_call_slot(engine, 6, src.as_ptr() as u64, 0, 0), S_OK);
            let mut got_src: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(engine, 7, (&mut got_src as *mut *mut u16) as u64, 0, 0),
                S_OK
            );
            assert_eq!(from_wide(got_src), "file:///C:/video.mp4");
            SysFreeString(got_src);

            assert_eq!(me_is_paused(engine as usize), TRUE);
            assert_eq!(com_call_slot(engine, 32, 0, 0, 0), S_OK); // Play
            assert_eq!(me_is_paused(engine as usize), FALSE);
            assert_eq!(me_set_current_time(engine as usize, 12.5), S_OK);
            assert!((me_get_current_time(engine as usize) - 12.5).abs() < 1e-6);
            assert_eq!(me_set_volume(engine as usize, 0.4), S_OK);
            assert!((me_get_volume(engine as usize) - 0.4).abs() < 1e-6);
            assert_eq!(me_set_volume(engine as usize, 2.0), E_INVALIDARG);
            assert_eq!(com_call_slot(engine, 35, TRUE as u64, 0, 0), S_OK); // SetMuted
            assert_eq!(me_get_muted(engine as usize), TRUE);
            assert_eq!(com_call_slot(engine, 33, 0, 0, 0), S_OK); // Pause
            assert_eq!(me_is_paused(engine as usize), TRUE);

            // Verify events fired cleanly
            let events = ComObj::inner(notify).events.lock().unwrap().clone();
            assert!(events.contains(&MF_MEDIA_ENGINE_EVENT_LOADSTART));
            assert!(events.contains(&MF_MEDIA_ENGINE_EVENT_PLAY));
            assert!(events.contains(&MF_MEDIA_ENGINE_EVENT_SEEKED));
            assert!(events.contains(&MF_MEDIA_ENGINE_EVENT_VOLUMECHANGE));
            assert!(events.contains(&MF_MEDIA_ENGINE_EVENT_PAUSE));

            // Shutdown
            assert_eq!(com_call_slot(engine, 42, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(engine, 32, 0, 0, 0), MF_E_SHUTDOWN);

            com_call_release(ex);
            com_call_release(engine);
            com_call_release(attrs);
            ComObj::release(notify);
            com_call_release(mef);
            com_call_release(cf);
        }
    }
}
