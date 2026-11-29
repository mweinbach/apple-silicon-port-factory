// Ported from Wine 11.23 dlls/mfplay/ (LGPL-2.1-or-later)
//! `mfplay.dll`: Microsoft Media Foundation MFPlay simple playback API
//! (`MFPCreateMediaPlayer`, `MFPCreateMediaPlayerEx`, `IMFPMediaPlayer`, `IMFPMediaItem`,
//! and `IPropertyStore`).
//!
//! All `f32`-taking COM methods (`SetRate`, `SetVolume`, `SetBalance`) use
//! `crate::win64_bridge!` + `crate::bridge_entry!` for exact Win64 XMM marshaling on ARM64.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, guid,
    qi_helper, read_guid, register_vtable_once, warn_qi_failed_once, write_guid, write_null_out,
    ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::evr::{EvrSize, MfVideoNormalizedRect, MF_VIDEO_AR_MODE_PRESERVE_PICTURE};
use crate::misc::mferror::{
    MF_E_INVALIDREQUEST, MF_E_NOT_FOUND, MF_E_OUT_OF_RANGE, MF_E_SHUTDOWN,
};
use crate::misc::mf::IID_IMFMediaSource;
use crate::misc::ole32::CoTaskMemAlloc;
use crate::strings::{from_wide, to_wide_z};
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT,
    S_FALSE, S_OK, TRUE,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Constants, IIDs & Event Structs (mfplay.idl)
// ============================================================================

pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
pub const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;

pub const IID_IMFPMediaPlayerCallback: Guid = guid("766c8ffb-5fdb-4fea-a28d-b912996f51bd");
pub const IID_IMFPMediaPlayer: Guid = guid("a714590a-58af-430a-85bf-44f5ec838d85");
pub const IID_IMFPMediaItem: Guid = guid("90eb3e6b-ecbf-45cc-b1da-c6fe3ea70d57");
pub const IID_IPropertyStore: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
pub const IID_IMFByteStream: Guid = guid("ad4c1b00-4bf7-422f-9175-756693d9130d");

pub const MFP_POSITIONTYPE_100NS: Guid = Guid::ZERO;

// MFP_MEDIAPLAYER_STATE
pub const MFP_MEDIAPLAYER_STATE_EMPTY: u32 = 0;
pub const MFP_MEDIAPLAYER_STATE_STOPPED: u32 = 1;
pub const MFP_MEDIAPLAYER_STATE_PLAYING: u32 = 2;
pub const MFP_MEDIAPLAYER_STATE_PAUSED: u32 = 3;
pub const MFP_MEDIAPLAYER_STATE_SHUTDOWN: u32 = 4;

// MFP_EVENT_TYPE
pub const MFP_EVENT_TYPE_PLAY: u32 = 0;
pub const MFP_EVENT_TYPE_PAUSE: u32 = 1;
pub const MFP_EVENT_TYPE_STOP: u32 = 2;
pub const MFP_EVENT_TYPE_POSITION_SET: u32 = 3;
pub const MFP_EVENT_TYPE_RATE_SET: u32 = 4;
pub const MFP_EVENT_TYPE_MEDIAITEM_CREATED: u32 = 5;
pub const MFP_EVENT_TYPE_MEDIAITEM_SET: u32 = 6;
pub const MFP_EVENT_TYPE_FRAME_STEP: u32 = 7;
pub const MFP_EVENT_TYPE_MEDIAITEM_CLEARED: u32 = 8;

// MFP_MEDIAITEM_CHARACTERISTICS
pub const MFP_MEDIAITEM_CAN_SEEK: u32 = 0x0000_0002;
pub const MFP_MEDIAITEM_CAN_PAUSE: u32 = 0x0000_0004;

// PROPVARIANT VARTYPE constants
const VT_EMPTY: u16 = 0;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MfpEventHeader {
    pub e_event_type: u32,
    pub hr_event: HRESULT,
    pub p_media_player: *mut c_void,
    pub e_state: u32,
    pub _pad: u32,
    pub p_property_store: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<MfpEventHeader>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MfpItemEvent {
    pub header: MfpEventHeader,
    pub p_media_item: *mut c_void,
    pub dw_user_data: usize,
}
const _: () = assert!(std::mem::size_of::<MfpItemEvent>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MfpRateSetEvent {
    pub header: MfpEventHeader,
    pub p_media_item: *mut c_void,
    pub fl_rate: f32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<MfpRateSetEvent>() == 48);

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// IMFPMediaItem (22 slots)
// ============================================================================

struct MediaItemState {
    user_data: usize,
    url: Option<String>,
    object: Option<Arc<ComPtr>>,
    start_pos_100ns: i64,
    stop_pos_100ns: i64,
    has_stop: bool,
    duration_100ns: u64,
    has_video: bool,
    has_audio: bool,
    streams_selected: Vec<bool>,
    stream_sinks: Vec<Option<ComPtr>>,
}

struct MediaItemInner {
    player_ptr: usize, // AddRef'd IMFPMediaPlayer*
    state: Mutex<MediaItemState>,
}

impl Drop for MediaItemInner {
    fn drop(&mut self) {
        let to_drop = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.object.take(), std::mem::take(&mut st.stream_sinks))
        };
        drop(to_drop);
        if self.player_ptr != 0 {
            unsafe { com_call_release(self.player_ptr as *mut c_void) };
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PItem = *mut ComObj<MediaItemInner>;

unsafe fn item_is_player_shutdown(item: &MediaItemInner) -> bool {
    if item.player_ptr == 0 {
        return true;
    }
    let Some(player) = player_from_offset(item.player_ptr, 0) else {
        return true;
    };
    player.state.lock().unwrap_or_else(|e| e.into_inner()).state == MFP_MEDIAPLAYER_STATE_SHUTDOWN
}

unsafe extern "win64" fn item_qi(this: PItem, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMFPMediaItem])
}

unsafe extern "win64" fn item_get_media_player(
    this: PItem,
    pp_player: *mut *mut c_void,
) -> HRESULT {
    if pp_player.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_player);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    let p = inner.player_ptr as *mut c_void;
    com_call_add_ref(p);
    std::ptr::write_unaligned(pp_player, p);
    S_OK
}

unsafe extern "win64" fn item_get_url(this: PItem, pp_url: *mut *mut u16) -> HRESULT {
    if pp_url.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp_url, std::ptr::null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    let url = inner.state.lock().unwrap_or_else(|e| e.into_inner()).url.clone();
    let Some(s) = url else {
        return MF_E_NOT_FOUND;
    };
    let w = to_wide_z(&s);
    let mem = CoTaskMemAlloc(w.len() * 2) as *mut u16;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, mem as *mut u8, w.len() * 2);
    std::ptr::write_unaligned(pp_url, mem);
    S_OK
}

unsafe extern "win64" fn item_get_object(this: PItem, pp_obj: *mut *mut c_void) -> HRESULT {
    if pp_obj.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_obj);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    let obj_arc = inner.state.lock().unwrap_or_else(|e| e.into_inner()).object.clone();
    let Some(obj_arc) = obj_arc else {
        return MF_E_NOT_FOUND;
    };
    let p = obj_arc.as_ptr();
    com_call_add_ref(p);
    std::ptr::write_unaligned(pp_obj, p);
    S_OK
}

unsafe extern "win64" fn item_get_user_data(this: PItem, p_data: *mut usize) -> HRESULT {
    if p_data.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_data, inner.state.lock().unwrap_or_else(|e| e.into_inner()).user_data);
    S_OK
}

unsafe extern "win64" fn item_set_user_data(this: PItem, data: usize) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    inner.state.lock().unwrap_or_else(|e| e.into_inner()).user_data = data;
    S_OK
}

unsafe extern "win64" fn item_get_start_stop_pos(
    this: PItem,
    p_start_fmt: *mut Guid,
    p_start_pos: *mut u8,
    p_stop_fmt: *mut Guid,
    p_stop_pos: *mut u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !p_start_fmt.is_null() {
        write_guid(p_start_fmt, MFP_POSITIONTYPE_100NS);
    }
    if !p_start_pos.is_null() {
        std::ptr::write_bytes(p_start_pos, 0, 24);
        std::ptr::write_unaligned(p_start_pos as *mut u16, VT_I8);
        std::ptr::write_unaligned(p_start_pos.add(8) as *mut i64, st.start_pos_100ns);
    }
    if !p_stop_fmt.is_null() {
        write_guid(p_stop_fmt, MFP_POSITIONTYPE_100NS);
    }
    if !p_stop_pos.is_null() {
        std::ptr::write_bytes(p_stop_pos, 0, 24);
        if st.has_stop {
            std::ptr::write_unaligned(p_stop_pos as *mut u16, VT_I8);
            std::ptr::write_unaligned(p_stop_pos.add(8) as *mut i64, st.stop_pos_100ns);
        } else {
            std::ptr::write_unaligned(p_stop_pos as *mut u16, VT_EMPTY);
        }
    }
    S_OK
}

unsafe fn read_propvar_100ns(pv: *const u8) -> Result<Option<i64>, HRESULT> {
    if pv.is_null() {
        return Ok(None);
    }
    let vt = std::ptr::read_unaligned(pv as *const u16);
    match vt {
        VT_EMPTY => Ok(None),
        VT_I8 => Ok(Some(std::ptr::read_unaligned(pv.add(8) as *const i64))),
        VT_UI8 => Ok(Some(std::ptr::read_unaligned(pv.add(8) as *const u64) as i64)),
        _ => Err(E_INVALIDARG),
    }
}

unsafe extern "win64" fn item_set_start_stop_pos(
    this: PItem,
    p_start_fmt: *const Guid,
    p_start_pos: *const u8,
    p_stop_fmt: *const Guid,
    p_stop_pos: *const u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    if let Some(g) = read_guid(p_start_fmt) {
        if g != MFP_POSITIONTYPE_100NS {
            return E_INVALIDARG;
        }
    }
    if let Some(g) = read_guid(p_stop_fmt) {
        if g != MFP_POSITIONTYPE_100NS {
            return E_INVALIDARG;
        }
    }
    let start_opt = match read_propvar_100ns(p_start_pos) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let stop_opt = match read_propvar_100ns(p_stop_pos) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = start_opt {
        if s < 0 {
            return E_INVALIDARG;
        }
        st.start_pos_100ns = s;
    }
    if !p_stop_pos.is_null() {
        match stop_opt {
            Some(e) if e >= 0 => {
                st.stop_pos_100ns = e;
                st.has_stop = true;
            }
            Some(_) => return E_INVALIDARG,
            None => {
                st.stop_pos_100ns = 0;
                st.has_stop = false;
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn item_has_video(
    this: PItem,
    p_has: *mut BOOL,
    p_sel: *mut BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !p_has.is_null() {
        std::ptr::write_unaligned(p_has, if st.has_video { TRUE } else { FALSE });
    }
    if !p_sel.is_null() {
        let sel = st.has_video && st.streams_selected.get(1).copied().unwrap_or(false);
        std::ptr::write_unaligned(p_sel, if sel { TRUE } else { FALSE });
    }
    S_OK
}

unsafe extern "win64" fn item_has_audio(
    this: PItem,
    p_has: *mut BOOL,
    p_sel: *mut BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !p_has.is_null() {
        std::ptr::write_unaligned(p_has, if st.has_audio { TRUE } else { FALSE });
    }
    if !p_sel.is_null() {
        let sel = st.has_audio && st.streams_selected.first().copied().unwrap_or(false);
        std::ptr::write_unaligned(p_sel, if sel { TRUE } else { FALSE });
    }
    S_OK
}

unsafe extern "win64" fn item_is_protected(this: PItem, p_prot: *mut BOOL) -> HRESULT {
    if p_prot.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    if item_is_player_shutdown(ComObj::inner(this)) {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_prot, FALSE);
    S_OK
}

unsafe extern "win64" fn item_get_duration(
    this: PItem,
    p_fmt: *const Guid,
    p_val: *mut u8,
) -> HRESULT {
    if p_val.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    if read_guid(p_fmt) != Some(MFP_POSITIONTYPE_100NS) {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    let dur = inner.state.lock().unwrap_or_else(|e| e.into_inner()).duration_100ns;
    std::ptr::write_bytes(p_val, 0, 24);
    std::ptr::write_unaligned(p_val as *mut u16, VT_UI8);
    std::ptr::write_unaligned(p_val.add(8) as *mut u64, dur);
    S_OK
}

unsafe extern "win64" fn item_get_stream_count(this: PItem, p_count: *mut u32) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(
        p_count,
        inner.state.lock().unwrap_or_else(|e| e.into_inner()).streams_selected.len() as u32,
    );
    S_OK
}

unsafe extern "win64" fn item_get_stream_sel(
    this: PItem,
    index: u32,
    p_enabled: *mut BOOL,
) -> HRESULT {
    if p_enabled.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&sel) = st.streams_selected.get(index as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p_enabled, if sel { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn item_set_stream_sel(
    this: PItem,
    index: u32,
    enabled: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = st.streams_selected.get_mut(index as usize) else {
        return E_INVALIDARG;
    };
    *slot = enabled != 0;
    S_OK
}

unsafe extern "win64" fn item_get_stream_attr(
    this: PItem,
    _idx: u32,
    _key: *const Guid,
    p_val: *mut u8,
) -> HRESULT {
    if !p_val.is_null() {
        std::ptr::write_bytes(p_val, 0, 24);
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    if item_is_player_shutdown(ComObj::inner(this)) {
        return MF_E_SHUTDOWN;
    }
    MF_E_NOT_FOUND
}

unsafe extern "win64" fn item_get_pres_attr(
    this: PItem,
    _key: *const Guid,
    p_val: *mut u8,
) -> HRESULT {
    if !p_val.is_null() {
        std::ptr::write_bytes(p_val, 0, 24);
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    if item_is_player_shutdown(ComObj::inner(this)) {
        return MF_E_SHUTDOWN;
    }
    MF_E_NOT_FOUND
}

unsafe extern "win64" fn item_get_characteristics(this: PItem, p_flags: *mut u32) -> HRESULT {
    if p_flags.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    if item_is_player_shutdown(ComObj::inner(this)) {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_flags, MFP_MEDIAITEM_CAN_SEEK | MFP_MEDIAITEM_CAN_PAUSE);
    S_OK
}

unsafe extern "win64" fn item_set_stream_sink(
    this: PItem,
    index: u32,
    p_sink: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    if item_is_player_shutdown(inner) {
        return MF_E_SHUTDOWN;
    }
    let cp = if p_sink.is_null() { None } else { ComPtr::retain(p_sink) };
    let old = {
        let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = st.stream_sinks.get_mut(index as usize) else {
            drop(st);
            drop(cp);
            return E_INVALIDARG;
        };
        std::mem::replace(slot, cp)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn item_get_metadata(this: PItem, pp_meta: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_meta);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if item_is_player_shutdown(ComObj::inner(this)) {
        return MF_E_SHUTDOWN;
    }
    E_NOTIMPL
}

fn media_item_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            item_qi as *const () as usize,
            com_add_ref::<MediaItemInner> as *const () as usize,
            com_release::<MediaItemInner> as *const () as usize,
            item_get_media_player as *const () as usize,
            item_get_url as *const () as usize,
            item_get_object as *const () as usize,
            item_get_user_data as *const () as usize,
            item_set_user_data as *const () as usize,
            item_get_start_stop_pos as *const () as usize,
            item_set_start_stop_pos as *const () as usize,
            item_has_video as *const () as usize,
            item_has_audio as *const () as usize,
            item_is_protected as *const () as usize,
            item_get_duration as *const () as usize,
            item_get_stream_count as *const () as usize,
            item_get_stream_sel as *const () as usize,
            item_set_stream_sel as *const () as usize,
            item_get_stream_attr as *const () as usize,
            item_get_pres_attr as *const () as usize,
            item_get_characteristics as *const () as usize,
            item_set_stream_sink as *const () as usize,
            item_get_metadata as *const () as usize,
        ]
    })
}

// ============================================================================
// IMFPMediaPlayer (39 slots) + secondary IPropertyStore (8 slots)
// ============================================================================

struct PlayerState {
    state: u32,
    output_window: usize,
    _options: u32,
    callback: Option<Arc<ComPtr>>,
    current_item: Option<Arc<ComPtr>>,
    position_100ns: u64,
    rate: f32,
    volume: f32,
    balance: f32,
    muted: bool,
    src_rect: MfVideoNormalizedRect,
    ar_mode: u32,
    border_color: u32,
    effects: Vec<(ComPtr, bool)>,
    props: Vec<(PropertyKey, [u8; 24])>,
}

#[repr(C)]
struct MediaPlayerObj {
    vtbl_player: *const usize,
    vtbl_propstore: *const usize,
    refs: AtomicU32,
    state: Mutex<PlayerState>,
}

const MP_OFF_PS: usize = std::mem::offset_of!(MediaPlayerObj, vtbl_propstore);

#[inline]
unsafe fn player_from_offset<'a>(this: usize, off: usize) -> Option<&'a MediaPlayerObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const MediaPlayerObj))
    }
}

unsafe fn player_notify_item(
    player_ptr: usize,
    cb: Option<Arc<ComPtr>>,
    event_type: u32,
    hr: HRESULT,
    player_state: u32,
    item_ptr: *mut c_void,
    user_data: usize,
) {
    let Some(cb_arc) = cb else {
        return;
    };
    let cb_raw = cb_arc.as_ptr();
    if !cb_raw.is_null() {
        let ev = MfpItemEvent {
            header: MfpEventHeader {
                e_event_type: event_type,
                hr_event: hr,
                p_media_player: player_ptr as *mut c_void,
                e_state: player_state,
                _pad: 0,
                p_property_store: std::ptr::null_mut(),
            },
            p_media_item: item_ptr,
            dw_user_data: user_data,
        };
        // IMFPMediaPlayerCallback::OnMediaPlayerEvent = slot 3
        let _ = com_call_slot(cb_raw, 3, (&ev.header as *const MfpEventHeader) as u64, 0, 0);
    }
}

fn player_take_cb(st: &PlayerState) -> Option<Arc<ComPtr>> {
    st.callback.clone()
}

unsafe fn player_qi_inner(
    obj: &MediaPlayerObj,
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
    let base = obj as *const MediaPlayerObj as usize;
    let out = if iid == IID_IUnknown || iid == IID_IMFPMediaPlayer {
        base
    } else if iid == IID_IPropertyStore {
        base + MP_OFF_PS
    } else {
        warn_qi_failed_once("MFPMediaPlayer", &iid);
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, out as *mut c_void);
    S_OK
}

unsafe fn player_release_inner(base_ptr: *mut MediaPlayerObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let to_drop = {
            let mut st = (*base_ptr).state.lock().unwrap_or_else(|e| e.into_inner());
            (st.callback.take(), st.current_item.take(), std::mem::take(&mut st.effects))
        };
        drop(to_drop);
        drop(Box::from_raw(base_ptr));
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn mp_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    player_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn mp_add_ref(this: usize) -> u32 {
    player_from_offset(this, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn mp_release(this: usize) -> u32 {
    player_release_inner(this as *mut MediaPlayerObj)
}

unsafe extern "win64" fn mp_play(this: usize) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (cb, item_arc, new_state) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        if st.current_item.is_none() {
            return MF_E_INVALIDREQUEST;
        }
        st.state = MFP_MEDIAPLAYER_STATE_PLAYING;
        (player_take_cb(&st), st.current_item.clone(), st.state)
    };
    let item_ptr = item_arc.as_ref().map_or(std::ptr::null_mut(), |c| c.as_ptr());
    player_notify_item(this, cb, MFP_EVENT_TYPE_PLAY, S_OK, new_state, item_ptr, 0);
    S_OK
}

unsafe extern "win64" fn mp_pause(this: usize) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (cb, item_arc, new_state) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        if st.current_item.is_none() {
            return MF_E_INVALIDREQUEST;
        }
        st.state = MFP_MEDIAPLAYER_STATE_PAUSED;
        (player_take_cb(&st), st.current_item.clone(), st.state)
    };
    let item_ptr = item_arc.as_ref().map_or(std::ptr::null_mut(), |c| c.as_ptr());
    player_notify_item(this, cb, MFP_EVENT_TYPE_PAUSE, S_OK, new_state, item_ptr, 0);
    S_OK
}

unsafe extern "win64" fn mp_stop(this: usize) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (cb, item_arc, new_state) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        if st.current_item.is_none() {
            return MF_E_INVALIDREQUEST;
        }
        st.state = MFP_MEDIAPLAYER_STATE_STOPPED;
        st.position_100ns = 0;
        (player_take_cb(&st), st.current_item.clone(), st.state)
    };
    let item_ptr = item_arc.as_ref().map_or(std::ptr::null_mut(), |c| c.as_ptr());
    player_notify_item(this, cb, MFP_EVENT_TYPE_STOP, S_OK, new_state, item_ptr, 0);
    S_OK
}

unsafe extern "win64" fn mp_frame_step(this: usize) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (cb, item_arc, cur_state) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        if st.current_item.is_none() {
            return MF_E_INVALIDREQUEST;
        }
        (player_take_cb(&st), st.current_item.clone(), st.state)
    };
    let item_ptr = item_arc.as_ref().map_or(std::ptr::null_mut(), |c| c.as_ptr());
    player_notify_item(this, cb, MFP_EVENT_TYPE_FRAME_STEP, S_OK, cur_state, item_ptr, 0);
    S_OK
}

unsafe extern "win64" fn mp_set_position(
    this: usize,
    postype: *const Guid,
    position: *const u8,
) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if position.is_null() {
        return E_POINTER;
    }
    if read_guid(postype) != Some(MFP_POSITIONTYPE_100NS) {
        return E_INVALIDARG;
    }
    let pos_100ns = match read_propvar_100ns(position) {
        Ok(Some(v)) if v >= 0 => v as u64,
        _ => return E_INVALIDARG,
    };
    let (cb, item_arc, cur_state) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        if st.current_item.is_none() {
            return MF_E_INVALIDREQUEST;
        }
        st.position_100ns = pos_100ns;
        (player_take_cb(&st), st.current_item.clone(), st.state)
    };
    let item_ptr = item_arc.as_ref().map_or(std::ptr::null_mut(), |c| c.as_ptr());
    player_notify_item(this, cb, MFP_EVENT_TYPE_POSITION_SET, S_OK, cur_state, item_ptr, 0);
    S_OK
}

unsafe extern "win64" fn mp_get_position(
    this: usize,
    postype: *const Guid,
    position: *mut u8,
) -> HRESULT {
    if position.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if read_guid(postype) != Some(MFP_POSITIONTYPE_100NS) {
        return E_INVALIDARG;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    if st.current_item.is_none() {
        return MF_E_INVALIDREQUEST;
    }
    std::ptr::write_bytes(position, 0, 24);
    std::ptr::write_unaligned(position as *mut u16, VT_UI8);
    std::ptr::write_unaligned(position.add(8) as *mut u64, st.position_100ns);
    S_OK
}

unsafe extern "win64" fn mp_get_duration(
    this: usize,
    postype: *const Guid,
    duration: *mut u8,
) -> HRESULT {
    if duration.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if read_guid(postype) != Some(MFP_POSITIONTYPE_100NS) {
        return E_INVALIDARG;
    }
    let item_arc = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        let Some(ref it) = st.current_item else {
            return MF_E_INVALIDREQUEST;
        };
        Arc::clone(it)
    };
    // IMFPMediaItem::GetDuration = slot 13
    com_call_slot(item_arc.as_ptr(), 13, postype as u64, duration as u64, 0)
}

unsafe extern "win64" fn mp_set_rate(this: usize, rate: f32) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if !rate.is_finite() || rate == 0.0 {
        return MF_E_OUT_OF_RANGE;
    }
    let (cb, item_arc, cur_state) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        st.rate = rate;
        (player_take_cb(&st), st.current_item.clone(), st.state)
    };
    let item_ptr = item_arc.as_ref().map_or(std::ptr::null_mut(), |c| c.as_ptr());
    if let Some(cb_arc) = cb {
        let cb_raw = cb_arc.as_ptr();
        let ev = MfpRateSetEvent {
            header: MfpEventHeader {
                e_event_type: MFP_EVENT_TYPE_RATE_SET,
                hr_event: S_OK,
                p_media_player: this as *mut c_void,
                e_state: cur_state,
                _pad: 0,
                p_property_store: std::ptr::null_mut(),
            },
            p_media_item: item_ptr,
            fl_rate: rate,
            _pad: 0,
        };
        let _ = com_call_slot(cb_raw, 3, (&ev.header as *const MfpEventHeader) as u64, 0, 0);
    }
    S_OK
}
crate::win64_bridge!(fn mp_set_rate(usize, f32) -> HRESULT);

unsafe extern "win64" fn mp_get_rate(this: usize, p_rate: *mut f32) -> HRESULT {
    if p_rate.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_rate, st.rate);
    S_OK
}

unsafe extern "win64" fn mp_get_supported_rates(
    this: usize,
    forward: BOOL,
    p_slowest: *mut f32,
    p_fastest: *mut f32,
) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    let (slow, fast) = if forward != 0 { (0.25f32, 4.0f32) } else { (-0.25f32, -4.0f32) };
    if !p_slowest.is_null() {
        std::ptr::write_unaligned(p_slowest, slow);
    }
    if !p_fastest.is_null() {
        std::ptr::write_unaligned(p_fastest, fast);
    }
    S_OK
}

unsafe extern "win64" fn mp_get_state(this: usize, p_state: *mut u32) -> HRESULT {
    if p_state.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p_state, obj.state.lock().unwrap_or_else(|e| e.into_inner()).state);
    S_OK
}

unsafe fn mp_make_item(
    this: usize,
    url: Option<String>,
    object: Option<Arc<ComPtr>>,
    user_data: usize,
) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    com_call_add_ref(this as *mut c_void);
    let obj = ComObj::new(
        media_item_vtable(),
        MediaItemInner {
            player_ptr: this,
            state: Mutex::new(MediaItemState {
                user_data,
                url,
                object,
                start_pos_100ns: 0,
                stop_pos_100ns: 0,
                has_stop: false,
                duration_100ns: 0,
                has_video: true,
                has_audio: true,
                streams_selected: vec![true, true],
                stream_sinks: vec![None, None],
            }),
        },
    );
    obj as *mut c_void
}

unsafe extern "win64" fn mp_create_item_from_url(
    this: usize,
    pwsz_url: *const u16,
    sync: BOOL,
    user_data: usize,
    pp_item: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        write_null_out(pp_item);
        return E_INVALIDARG;
    };
    if sync != 0 && pp_item.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_item);
    if pwsz_url.is_null() {
        return E_INVALIDARG;
    }
    let (cb, cur_state) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        if sync == 0 && st.callback.is_none() {
            return MF_E_INVALIDREQUEST;
        }
        (if sync == 0 { player_take_cb(&st) } else { None }, st.state)
    };
    let item = mp_make_item(this, Some(from_wide(pwsz_url)), None, user_data);
    if sync != 0 {
        std::ptr::write_unaligned(pp_item, item);
    } else {
        player_notify_item(this, cb, MFP_EVENT_TYPE_MEDIAITEM_CREATED, S_OK, cur_state, item, user_data);
        com_call_release(item);
    }
    S_OK
}

unsafe extern "win64" fn mp_create_item_from_object(
    this: usize,
    p_unk: *mut c_void,
    sync: BOOL,
    user_data: usize,
    pp_item: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        write_null_out(pp_item);
        return E_INVALIDARG;
    };
    if sync != 0 && pp_item.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_item);
    if p_unk.is_null() {
        return E_INVALIDARG;
    }
    // Verify object supports IMFMediaSource or IMFByteStream (matches Wine player.c).
    let mut probed: *mut c_void = std::ptr::null_mut();
    let ok_src = com_call_qi(p_unk, &IID_IMFMediaSource, &mut probed) == S_OK && !probed.is_null();
    if ok_src {
        com_call_release(probed);
    } else {
        let ok_bs =
            com_call_qi(p_unk, &IID_IMFByteStream, &mut probed) == S_OK && !probed.is_null();
        if ok_bs {
            com_call_release(probed);
        } else {
            return E_UNEXPECTED;
        }
    }
    let (cb, cur_state) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        if sync == 0 && st.callback.is_none() {
            return MF_E_INVALIDREQUEST;
        }
        (if sync == 0 { player_take_cb(&st) } else { None }, st.state)
    };
    let item = mp_make_item(this, None, ComPtr::retain(p_unk).map(Arc::new), user_data);
    if sync != 0 {
        std::ptr::write_unaligned(pp_item, item);
    } else {
        player_notify_item(this, cb, MFP_EVENT_TYPE_MEDIAITEM_CREATED, S_OK, cur_state, item, user_data);
        com_call_release(item);
    }
    S_OK
}

unsafe extern "win64" fn mp_set_media_item(this: usize, p_item: *mut c_void) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if p_item.is_null() {
        return E_POINTER;
    }
    let Some(item_obj) = ComObj::<MediaItemInner>::from_iface(p_item, media_item_vtable()) else {
        return E_INVALIDARG;
    };
    if item_obj.inner.player_ptr != this {
        return E_INVALIDARG;
    }
    let Some(cp) = ComPtr::retain(p_item).map(Arc::new) else {
        return E_INVALIDARG;
    };
    let (old_item, cb, new_state) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            drop(st);
            drop(cp);
            return MF_E_SHUTDOWN;
        }
        st.state = MFP_MEDIAPLAYER_STATE_STOPPED;
        st.position_100ns = 0;
        let old = std::mem::replace(&mut st.current_item, Some(cp));
        (old, player_take_cb(&st), st.state)
    };
    drop(old_item);
    player_notify_item(this, cb, MFP_EVENT_TYPE_MEDIAITEM_SET, S_OK, new_state, p_item, 0);
    S_OK
}

unsafe extern "win64" fn mp_clear_media_item(this: usize) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (old_item, cb, new_state) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        st.state = MFP_MEDIAPLAYER_STATE_EMPTY;
        st.position_100ns = 0;
        let old = st.current_item.take();
        (old, player_take_cb(&st), st.state)
    };
    let item_ptr = old_item.as_ref().map_or(std::ptr::null_mut(), |c| c.as_ptr());
    player_notify_item(this, cb, MFP_EVENT_TYPE_MEDIAITEM_CLEARED, S_OK, new_state, item_ptr, 0);
    drop(old_item);
    S_OK
}

unsafe extern "win64" fn mp_get_media_item(this: usize, pp_item: *mut *mut c_void) -> HRESULT {
    if pp_item.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_item);
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let item_arc = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        let Some(ref it) = st.current_item else {
            return MF_E_NOT_FOUND;
        };
        Arc::clone(it)
    };
    let ptr = item_arc.as_ptr();
    com_call_add_ref(ptr);
    std::ptr::write_unaligned(pp_item, ptr);
    S_OK
}

unsafe extern "win64" fn mp_get_volume(this: usize, p_vol: *mut f32) -> HRESULT {
    if p_vol.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_vol, st.volume);
    S_OK
}

unsafe extern "win64" fn mp_set_volume(this: usize, vol: f32) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if !vol.is_finite() || !(0.0..=1.0).contains(&vol) {
        return E_INVALIDARG;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    st.volume = vol;
    S_OK
}
crate::win64_bridge!(fn mp_set_volume(usize, f32) -> HRESULT);

unsafe extern "win64" fn mp_get_balance(this: usize, p_bal: *mut f32) -> HRESULT {
    if p_bal.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_bal, st.balance);
    S_OK
}

unsafe extern "win64" fn mp_set_balance(this: usize, bal: f32) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if !bal.is_finite() || !(-1.0..=1.0).contains(&bal) {
        return E_INVALIDARG;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    st.balance = bal;
    S_OK
}
crate::win64_bridge!(fn mp_set_balance(usize, f32) -> HRESULT);

unsafe extern "win64" fn mp_get_mute(this: usize, p_mute: *mut BOOL) -> HRESULT {
    if p_mute.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_mute, if st.muted { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn mp_set_mute(this: usize, mute: BOOL) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    st.muted = mute != 0;
    S_OK
}

unsafe extern "win64" fn mp_get_native_video_size(
    this: usize,
    p_video: *mut EvrSize,
    p_ar: *mut EvrSize,
) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    if st.current_item.is_none() {
        return MF_E_INVALIDREQUEST;
    }
    if !p_video.is_null() {
        std::ptr::write_unaligned(p_video, EvrSize { cx: 0, cy: 0 });
    }
    if !p_ar.is_null() {
        std::ptr::write_unaligned(p_ar, EvrSize { cx: 0, cy: 0 });
    }
    S_OK
}

unsafe extern "win64" fn mp_get_ideal_video_size(
    this: usize,
    p_min: *mut EvrSize,
    p_max: *mut EvrSize,
) -> HRESULT {
    mp_get_native_video_size(this, p_min, p_max)
}

unsafe extern "win64" fn mp_set_video_source_rect(
    this: usize,
    p_rect: *const MfVideoNormalizedRect,
) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if p_rect.is_null() {
        return E_POINTER;
    }
    let r = std::ptr::read_unaligned(p_rect);
    if r.left < 0.0 || r.top < 0.0 || r.right > 1.0 || r.bottom > 1.0 || r.left > r.right || r.top > r.bottom {
        return E_INVALIDARG;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    st.src_rect = r;
    S_OK
}

unsafe extern "win64" fn mp_get_video_source_rect(
    this: usize,
    p_rect: *mut MfVideoNormalizedRect,
) -> HRESULT {
    if p_rect.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_rect, st.src_rect);
    S_OK
}

unsafe extern "win64" fn mp_set_aspect_ratio_mode(this: usize, mode: u32) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    st.ar_mode = mode;
    S_OK
}

unsafe extern "win64" fn mp_get_aspect_ratio_mode(this: usize, p_mode: *mut u32) -> HRESULT {
    if p_mode.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_mode, st.ar_mode);
    S_OK
}

unsafe extern "win64" fn mp_get_video_window(this: usize, p_hwnd: *mut usize) -> HRESULT {
    if p_hwnd.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        p_hwnd,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).output_window,
    );
    S_OK
}

unsafe extern "win64" fn mp_update_video(this: usize) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    S_OK
}

unsafe extern "win64" fn mp_set_border_color(this: usize, color: u32) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    st.border_color = color;
    S_OK
}

unsafe extern "win64" fn mp_get_border_color(this: usize, p_color: *mut u32) -> HRESULT {
    if p_color.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_color, st.border_color);
    S_OK
}

unsafe extern "win64" fn mp_insert_effect(
    this: usize,
    p_effect: *mut c_void,
    optional: BOOL,
) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(cp) = ComPtr::retain(p_effect) else {
        return E_POINTER;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
        drop(st);
        drop(cp);
        return MF_E_SHUTDOWN;
    }
    st.effects.push((cp, optional != 0));
    S_OK
}

unsafe extern "win64" fn mp_remove_effect(this: usize, p_effect: *mut c_void) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if p_effect.is_null() {
        return E_POINTER;
    }
    let removed = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        st.effects.iter().position(|(c, _)| c.as_ptr() == p_effect).map(|i| st.effects.remove(i))
    };
    if let Some(old) = removed {
        drop(old);
        S_OK
    } else {
        MF_E_NOT_FOUND
    }
}

unsafe extern "win64" fn mp_remove_all_effects(this: usize) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == MFP_MEDIAPLAYER_STATE_SHUTDOWN {
            return MF_E_SHUTDOWN;
        }
        std::mem::take(&mut st.effects)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn mp_shutdown(this: usize) -> HRESULT {
    let Some(obj) = player_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let to_drop = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.state = MFP_MEDIAPLAYER_STATE_SHUTDOWN;
        (st.current_item.take(), std::mem::take(&mut st.effects))
    };
    drop(to_drop);
    S_OK
}

// Secondary IPropertyStore (8 slots)
unsafe extern "win64" fn ps_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = player_from_offset(this, MP_OFF_PS) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    player_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn ps_add_ref(this: usize) -> u32 {
    player_from_offset(this, MP_OFF_PS).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn ps_release(this: usize) -> u32 {
    if this < MP_OFF_PS {
        return 0;
    }
    player_release_inner((this - MP_OFF_PS) as *mut MediaPlayerObj)
}
unsafe extern "win64" fn ps_get_count(this: usize, pc: *mut u32) -> HRESULT {
    if pc.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, MP_OFF_PS) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        pc,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).props.len() as u32,
    );
    S_OK
}
unsafe extern "win64" fn ps_get_at(this: usize, idx: u32, pkey: *mut PropertyKey) -> HRESULT {
    if pkey.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, MP_OFF_PS) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some((k, _)) = st.props.get(idx as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pkey, *k);
    S_OK
}
unsafe extern "win64" fn ps_get_value(
    this: usize,
    pkey: *const PropertyKey,
    pv: *mut u8,
) -> HRESULT {
    if pkey.is_null() || pv.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, MP_OFF_PS) else {
        return E_INVALIDARG;
    };
    let key = std::ptr::read_unaligned(pkey);
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, bytes)) = st.props.iter().find(|(k, _)| *k == key) {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), pv, 24);
    } else {
        std::ptr::write_bytes(pv, 0, 24);
    }
    S_OK
}
unsafe extern "win64" fn ps_set_value(
    this: usize,
    pkey: *const PropertyKey,
    pv: *const u8,
) -> HRESULT {
    if pkey.is_null() || pv.is_null() {
        return E_POINTER;
    }
    let Some(obj) = player_from_offset(this, MP_OFF_PS) else {
        return E_INVALIDARG;
    };
    let key = std::ptr::read_unaligned(pkey);
    let mut bytes = [0u8; 24];
    std::ptr::copy_nonoverlapping(pv, bytes.as_mut_ptr(), 24);
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, existing)) = st.props.iter_mut().find(|(k, _)| *k == key) {
        *existing = bytes;
    } else {
        st.props.push((key, bytes));
    }
    S_OK
}
unsafe extern "win64" fn ps_commit(this: usize) -> HRESULT {
    if player_from_offset(this, MP_OFF_PS).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

fn player_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 39]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mp_qi as *const () as usize,
            mp_add_ref as *const () as usize,
            mp_release as *const () as usize,
            mp_play as *const () as usize,
            mp_pause as *const () as usize,
            mp_stop as *const () as usize,
            mp_frame_step as *const () as usize,
            mp_set_position as *const () as usize,
            mp_get_position as *const () as usize,
            mp_get_duration as *const () as usize,
            crate::bridge_entry!(mp_set_rate) as usize,
            mp_get_rate as *const () as usize,
            mp_get_supported_rates as *const () as usize,
            mp_get_state as *const () as usize,
            mp_create_item_from_url as *const () as usize,
            mp_create_item_from_object as *const () as usize,
            mp_set_media_item as *const () as usize,
            mp_clear_media_item as *const () as usize,
            mp_get_media_item as *const () as usize,
            mp_get_volume as *const () as usize,
            crate::bridge_entry!(mp_set_volume) as usize,
            mp_get_balance as *const () as usize,
            crate::bridge_entry!(mp_set_balance) as usize,
            mp_get_mute as *const () as usize,
            mp_set_mute as *const () as usize,
            mp_get_native_video_size as *const () as usize,
            mp_get_ideal_video_size as *const () as usize,
            mp_set_video_source_rect as *const () as usize,
            mp_get_video_source_rect as *const () as usize,
            mp_set_aspect_ratio_mode as *const () as usize,
            mp_get_aspect_ratio_mode as *const () as usize,
            mp_get_video_window as *const () as usize,
            mp_update_video as *const () as usize,
            mp_set_border_color as *const () as usize,
            mp_get_border_color as *const () as usize,
            mp_insert_effect as *const () as usize,
            mp_remove_effect as *const () as usize,
            mp_remove_all_effects as *const () as usize,
            mp_shutdown as *const () as usize,
        ]
    })
}

fn propstore_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ps_qi as *const () as usize,
            ps_add_ref as *const () as usize,
            ps_release as *const () as usize,
            ps_get_count as *const () as usize,
            ps_get_at as *const () as usize,
            ps_get_value as *const () as usize,
            ps_set_value as *const () as usize,
            ps_commit as *const () as usize,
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
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn MFPCreateMediaPlayer(
    pwsz_url: *const u16,
    f_start_playback: BOOL,
    creation_options: u32,
    p_callback: *mut c_void,
    hwnd: usize,
    pp_media_player: *mut *mut c_void,
) -> HRESULT {
    if pp_media_player.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_media_player);
    if pwsz_url.is_null() && f_start_playback != 0 {
        return E_INVALIDARG;
    }

    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let player_obj = Box::new(MediaPlayerObj {
        vtbl_player: player_vtable(),
        vtbl_propstore: propstore_vtable(),
        refs: AtomicU32::new(1),
        state: Mutex::new(PlayerState {
            state: MFP_MEDIAPLAYER_STATE_EMPTY,
            output_window: hwnd,
            _options: creation_options,
            callback: ComPtr::retain(p_callback).map(Arc::new),
            current_item: None,
            position_100ns: 0,
            rate: 1.0,
            volume: 1.0,
            balance: 0.0,
            muted: false,
            src_rect: MfVideoNormalizedRect { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0 },
            ar_mode: MF_VIDEO_AR_MODE_PRESERVE_PICTURE,
            border_color: 0,
            effects: Vec::new(),
            props: Vec::new(),
        }),
    });
    let player_ptr = Box::into_raw(player_obj) as *mut c_void;

    if !pwsz_url.is_null() {
        let mut item: *mut c_void = std::ptr::null_mut();
        let hr = mp_create_item_from_url(player_ptr as usize, pwsz_url, TRUE, 0, &mut item);
        if hr < 0 {
            com_call_release(player_ptr);
            return hr;
        }
        let hr_set = mp_set_media_item(player_ptr as usize, item);
        com_call_release(item);
        if hr_set < 0 {
            com_call_release(player_ptr);
            return hr_set;
        }
        if f_start_playback != 0 {
            let _ = mp_play(player_ptr as usize);
        }
    }

    std::ptr::write_unaligned(pp_media_player, player_ptr);
    S_OK
}

pub unsafe extern "win64" fn MFPCreateMediaPlayerEx(
    pwsz_url: *const u16,
    f_start_playback: BOOL,
    creation_options: u32,
    p_callback: *mut c_void,
    hwnd: usize,
    _reserved: *mut c_void,
    pp_media_player: *mut *mut c_void,
) -> HRESULT {
    MFPCreateMediaPlayer(
        pwsz_url,
        f_start_playback,
        creation_options,
        p_callback,
        hwnd,
        pp_media_player,
    )
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CoTaskMemFree;

    struct DummyPlayerCb {
        events: Mutex<Vec<u32>>,
    }

    unsafe extern "win64" fn cb_qi(
        this: *mut ComObj<DummyPlayerCb>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IMFPMediaPlayerCallback])
    }
    unsafe extern "win64" fn cb_on_event(
        this: *mut ComObj<DummyPlayerCb>,
        hdr: *const MfpEventHeader,
    ) {
        if !hdr.is_null() {
            let h = std::ptr::read_unaligned(hdr);
            ComObj::inner(this).events.lock().unwrap().push(h.e_event_type);
        }
    }

    fn dummy_cb_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                cb_qi as *const () as usize,
                com_add_ref::<DummyPlayerCb> as *const () as usize,
                com_release::<DummyPlayerCb> as *const () as usize,
                cb_on_event as *const () as usize,
            ]
        })
    }

    #[test]
    fn mfplay_create_player_item_playback_and_propstore() {
        unsafe {
            // Invalid args check: null URL + start_playback == TRUE -> E_INVALIDARG
            let mut p: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                MFPCreateMediaPlayer(std::ptr::null(), TRUE, 0, std::ptr::null_mut(), 0, &mut p),
                E_INVALIDARG
            );
            assert!(p.is_null());

            let cb = ComObj::new(dummy_cb_vtbl(), DummyPlayerCb { events: Mutex::new(Vec::new()) });
            let url = to_wide_z("C:\\media\\intro.wmv");
            assert_eq!(
                MFPCreateMediaPlayer(url.as_ptr(), TRUE, 0, cb as *mut c_void, 0x1234, &mut p),
                S_OK
            );
            assert!(!p.is_null());

            // State should be PLAYING and HWND preserved
            let mut state = 0u32;
            assert_eq!(com_call_slot(p, 13, (&mut state as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(state, MFP_MEDIAPLAYER_STATE_PLAYING);

            let mut hwnd = 0usize;
            assert_eq!(com_call_slot(p, 31, (&mut hwnd as *mut usize) as u64, 0, 0), S_OK);
            assert_eq!(hwnd, 0x1234);

            // GetMediaItem & check URL
            let mut item: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(p, 18, (&mut item as *mut *mut c_void) as u64, 0, 0), S_OK);
            let mut got_url: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(item, 4, (&mut got_url as *mut *mut u16) as u64, 0, 0), S_OK);
            assert_eq!(from_wide(got_url), "C:\\media\\intro.wmv");
            CoTaskMemFree(got_url as *mut c_void);

            // UserData round-trip
            assert_eq!(com_call_slot(item, 7, 0xCAFE_BABE, 0, 0), S_OK);
            let mut ud = 0usize;
            assert_eq!(com_call_slot(item, 6, (&mut ud as *mut usize) as u64, 0, 0), S_OK);
            assert_eq!(ud, 0xCAFE_BABE);

            // Volume / Rate / Balance / Mute / Pause / Stop
            assert_eq!(mp_set_volume(p as usize, 0.75), S_OK);
            let mut vol = 0.0f32;
            assert_eq!(com_call_slot(p, 19, (&mut vol as *mut f32) as u64, 0, 0), S_OK);
            assert!((vol - 0.75).abs() < 1e-6);

            assert_eq!(mp_set_rate(p as usize, 2.0), S_OK);
            assert_eq!(mp_set_rate(p as usize, 0.0), MF_E_OUT_OF_RANGE);
            assert_eq!(mp_set_balance(p as usize, -0.5), S_OK);
            assert_eq!(com_call_slot(p, 24, TRUE as u64, 0, 0), S_OK); // SetMute

            assert_eq!(com_call_slot(p, 4, 0, 0, 0), S_OK); // Pause
            assert_eq!(com_call_slot(p, 13, (&mut state as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(state, MFP_MEDIAPLAYER_STATE_PAUSED);

            assert_eq!(com_call_slot(p, 5, 0, 0, 0), S_OK); // Stop
            assert_eq!(com_call_slot(p, 13, (&mut state as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(state, MFP_MEDIAPLAYER_STATE_STOPPED);

            // QI secondary IPropertyStore
            let mut ps: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(p, &IID_IPropertyStore, &mut ps), S_OK);
            assert!(!ps.is_null());
            let mut pcnt = 99u32;
            assert_eq!(com_call_slot(ps, 3, (&mut pcnt as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(pcnt, 0);
            com_call_release(ps);

            // Verify callbacks received
            let evs = ComObj::inner(cb).events.lock().unwrap().clone();
            assert!(evs.contains(&MFP_EVENT_TYPE_MEDIAITEM_SET));
            assert!(evs.contains(&MFP_EVENT_TYPE_PLAY));
            assert!(evs.contains(&MFP_EVENT_TYPE_RATE_SET));
            assert!(evs.contains(&MFP_EVENT_TYPE_PAUSE));
            assert!(evs.contains(&MFP_EVENT_TYPE_STOP));

            // Shutdown breaks item cycle and puts player in SHUTDOWN state
            assert_eq!(com_call_slot(p, 38, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(p, 3, 0, 0, 0), MF_E_SHUTDOWN);

            com_call_release(item);
            com_call_release(p);
            ComObj::release(cb);
        }
    }
}
