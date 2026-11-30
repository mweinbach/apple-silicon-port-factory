// Ported from Wine 11.23 dlls/windows.media.playback.mediaplayer/ (LGPL-2.1-or-later)
//! `windows.media.playback.mediaplayer.dll`: WinRT `Windows.Media.Playback.MediaPlayer` runtime.
//!
//! Exposes `DllCanUnloadNow`, `DllGetActivationFactory`, and `DllGetClassObject` for
//! `Windows.Media.Playback.MediaPlayer` (`IMediaPlayer`, `IMediaPlayer2`, `IClosable`).

use crate::com::{
    com_call_add_ref, com_call_release, guid, name_iid, read_guid, register_vtable_once,
    write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    write_hstring_out, write_iids_out, write_trust_level, EventTokenTable,
    CLASS_E_CLASSNOTAVAILABLE, IID_IClosable,
};
use crate::misc::windows_media_mediacontrol::create_smtc;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.media.playback.idl)
// ---------------------------------------------------------------------------

pub const IID_IMediaPlayer: Guid = guid("381a83cb-6fff-499b-8d64-2885dfc1249e");
pub const IID_IMediaPlayer2: Guid = guid("3c841218-2123-4fc5-9082-2f883f77bdf5");

const CLASS_MEDIA_PLAYER: &str = "Windows.Media.Playback.MediaPlayer";

// MediaPlayerState enum
const STATE_CLOSED: i32 = 0;
const STATE_PLAYING: i32 = 3;
const STATE_PAUSED: i32 = 4;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IMediaPlayer, "IMediaPlayer");
        name_iid(IID_IMediaPlayer2, "IMediaPlayer2");
    });
}

// ---------------------------------------------------------------------------
// `MediaPlayer` (`IMediaPlayer` + `IMediaPlayer2` + `IClosable`)
// ---------------------------------------------------------------------------

struct MediaPlayerStateData {
    auto_play: bool,
    natural_duration: i64,
    position: i64,
    buffering_progress: f64,
    current_state: i32,
    is_looping: bool,
    is_muted: bool,
    playback_rate: f64,
    volume: f64,
    audio_category: i32,
    audio_device_type: i32,
    smtc: usize,
}

#[repr(C)]
struct MediaPlayerObj {
    vtbl1: *const usize,
    vtbl2: *const usize,
    vtbl_close: *const usize,
    refs: AtomicU32,
    state: Mutex<MediaPlayerStateData>,
    ev_opened: EventTokenTable,
    ev_ended: EventTokenTable,
    ev_failed: EventTokenTable,
    ev_state: EventTokenTable,
    ev_marker: EventTokenTable,
    ev_rate: EventTokenTable,
    ev_volume: EventTokenTable,
    ev_seek: EventTokenTable,
    ev_buf_start: EventTokenTable,
    ev_buf_end: EventTokenTable,
}

static MP_VTBL1: OnceLock<[usize; 48]> = OnceLock::new();
static MP_VTBL2: OnceLock<[usize; 11]> = OnceLock::new();
static MP_CLOSE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static MP_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl MediaPlayerObj {
    unsafe fn from_v2(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl2);
        (p as *mut u8).sub(off) as *mut Self
    }
    unsafe fn from_close(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_close);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn mpl_qi(
    this: *mut MediaPlayerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IMediaPlayer
    {
        mpl_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IMediaPlayer2 {
        mpl_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl2) as *mut c_void);
        S_OK
    } else if iid == IID_IClosable {
        mpl_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_close) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn mpl_add_ref(this: *mut MediaPlayerObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn mpl_release(this: *mut MediaPlayerObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let smtc = {
            let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            let s = g.smtc;
            g.smtc = 0;
            s
        };
        if smtc != 0 { com_call_release(smtc as *mut c_void); }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn mpl_get_iids(_this: *mut MediaPlayerObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IMediaPlayer, IID_IMediaPlayer2, IID_IClosable], c, i)
}
unsafe extern "win64" fn mpl_get_rcn(_this: *mut MediaPlayerObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_MEDIA_PLAYER, out)
}
unsafe extern "win64" fn mpl_get_trust(_this: *mut MediaPlayerObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn mpl_get_auto_play(this: *mut MediaPlayerObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).auto_play as u8);
    S_OK
}
unsafe extern "win64" fn mpl_put_auto_play(this: *mut MediaPlayerObj, v: u8) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).auto_play = v != 0;
    S_OK
}
unsafe extern "win64" fn mpl_get_natural_duration(this: *mut MediaPlayerObj, out: *mut i64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).natural_duration);
    S_OK
}
unsafe extern "win64" fn mpl_get_position(this: *mut MediaPlayerObj, out: *mut i64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).position);
    S_OK
}
unsafe extern "win64" fn mpl_put_position(this: *mut MediaPlayerObj, v: i64) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).position = v.max(0);
    S_OK
}
unsafe extern "win64" fn mpl_get_buf_progress(this: *mut MediaPlayerObj, out: *mut f64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).buffering_progress);
    S_OK
}
unsafe extern "win64" fn mpl_get_state(this: *mut MediaPlayerObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).current_state);
    S_OK
}
unsafe extern "win64" fn mpl_get_can_seek(_this: *mut MediaPlayerObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn mpl_get_can_pause(_this: *mut MediaPlayerObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn mpl_get_looping(this: *mut MediaPlayerObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).is_looping as u8);
    S_OK
}
unsafe extern "win64" fn mpl_put_looping(this: *mut MediaPlayerObj, v: u8) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).is_looping = v != 0;
    S_OK
}
unsafe extern "win64" fn mpl_get_is_protected(_this: *mut MediaPlayerObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn mpl_get_muted(this: *mut MediaPlayerObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).is_muted as u8);
    S_OK
}
unsafe extern "win64" fn mpl_put_muted(this: *mut MediaPlayerObj, v: u8) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).is_muted = v != 0;
    S_OK
}
unsafe extern "win64" fn mpl_get_rate(this: *mut MediaPlayerObj, out: *mut f64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).playback_rate);
    S_OK
}
unsafe extern "win64" fn mpl_put_rate(this: *mut MediaPlayerObj, v: f64) -> HRESULT {
    if !v.is_finite() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).playback_rate = v;
    S_OK
}
crate::win64_bridge!(fn mpl_put_rate(*mut MediaPlayerObj, f64) -> HRESULT);

unsafe extern "win64" fn mpl_get_volume(this: *mut MediaPlayerObj, out: *mut f64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).volume);
    S_OK
}
unsafe extern "win64" fn mpl_put_volume(this: *mut MediaPlayerObj, v: f64) -> HRESULT {
    if !v.is_finite() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).volume = v.clamp(0.0, 1.0);
    S_OK
}
crate::win64_bridge!(fn mpl_put_volume(*mut MediaPlayerObj, f64) -> HRESULT);

unsafe extern "win64" fn mpl_get_markers(_this: *mut MediaPlayerObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
macro_rules! mp_event_pair {
    ($add:ident, $rem:ident, $field:ident) => {
        unsafe extern "win64" fn $add(this: *mut MediaPlayerObj, h: *mut c_void, t: *mut i64) -> HRESULT {
            (*this).$field.add(h, t)
        }
        unsafe extern "win64" fn $rem(this: *mut MediaPlayerObj, t: i64) -> HRESULT {
            (*this).$field.remove(t)
        }
    };
}
mp_event_pair!(mpl_add_opened, mpl_rem_opened, ev_opened);
mp_event_pair!(mpl_add_ended, mpl_rem_ended, ev_ended);
mp_event_pair!(mpl_add_failed, mpl_rem_failed, ev_failed);
mp_event_pair!(mpl_add_state, mpl_rem_state, ev_state);
mp_event_pair!(mpl_add_marker, mpl_rem_marker, ev_marker);
mp_event_pair!(mpl_add_rate, mpl_rem_rate, ev_rate);
mp_event_pair!(mpl_add_vol, mpl_rem_vol, ev_volume);
mp_event_pair!(mpl_add_seek, mpl_rem_seek, ev_seek);
mp_event_pair!(mpl_add_bs, mpl_rem_bs, ev_buf_start);
mp_event_pair!(mpl_add_be, mpl_rem_be, ev_buf_end);

unsafe extern "win64" fn mpl_play(this: *mut MediaPlayerObj) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).current_state = STATE_PLAYING;
    S_OK
}
unsafe extern "win64" fn mpl_pause(this: *mut MediaPlayerObj) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).current_state = STATE_PAUSED;
    S_OK
}
unsafe extern "win64" fn mpl_set_uri(this: *mut MediaPlayerObj, uri: *mut c_void) -> HRESULT {
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.current_state = if uri.is_null() {
        STATE_CLOSED
    } else if g.auto_play {
        STATE_PLAYING
    } else {
        STATE_PAUSED
    };
    S_OK
}

// IMediaPlayer2
unsafe extern "win64" fn mpl2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    mpl_qi(MediaPlayerObj::from_v2(p), riid, ppv)
}
unsafe extern "win64" fn mpl2_add_ref(p: *mut c_void) -> u32 { mpl_add_ref(MediaPlayerObj::from_v2(p)) }
unsafe extern "win64" fn mpl2_release(p: *mut c_void) -> u32 { mpl_release(MediaPlayerObj::from_v2(p)) }
unsafe extern "win64" fn mpl2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    mpl_get_iids(MediaPlayerObj::from_v2(p), c, i)
}
unsafe extern "win64" fn mpl2_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    mpl_get_rcn(MediaPlayerObj::from_v2(p), out)
}
unsafe extern "win64" fn mpl2_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    mpl_get_trust(MediaPlayerObj::from_v2(p), out)
}
unsafe extern "win64" fn mpl2_get_smtc(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let obj = MediaPlayerObj::from_v2(p);
    let smtc = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).smtc;
    if smtc != 0 {
        com_call_add_ref(smtc as *mut c_void);
        std::ptr::write_unaligned(out, smtc as *mut c_void);
        S_OK
    } else {
        write_null_out(out);
        E_FAIL
    }
}
unsafe extern "win64" fn mpl2_get_category(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*MediaPlayerObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).audio_category);
    S_OK
}
unsafe extern "win64" fn mpl2_put_category(p: *mut c_void, v: i32) -> HRESULT {
    (*MediaPlayerObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).audio_category = v;
    S_OK
}
unsafe extern "win64" fn mpl2_get_dev_type(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*MediaPlayerObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).audio_device_type);
    S_OK
}
unsafe extern "win64" fn mpl2_put_dev_type(p: *mut c_void, v: i32) -> HRESULT {
    (*MediaPlayerObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).audio_device_type = v;
    S_OK
}

// IClosable
unsafe extern "win64" fn mpl_cl_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    mpl_qi(MediaPlayerObj::from_close(p), riid, ppv)
}
unsafe extern "win64" fn mpl_cl_add_ref(p: *mut c_void) -> u32 { mpl_add_ref(MediaPlayerObj::from_close(p)) }
unsafe extern "win64" fn mpl_cl_release(p: *mut c_void) -> u32 { mpl_release(MediaPlayerObj::from_close(p)) }
unsafe extern "win64" fn mpl_cl_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    mpl_get_iids(MediaPlayerObj::from_close(p), c, i)
}
unsafe extern "win64" fn mpl_cl_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    mpl_get_rcn(MediaPlayerObj::from_close(p), out)
}
unsafe extern "win64" fn mpl_cl_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    mpl_get_trust(MediaPlayerObj::from_close(p), out)
}
unsafe extern "win64" fn mpl_cl_close(p: *mut c_void) -> HRESULT {
    (*MediaPlayerObj::from_close(p)).state.lock().unwrap_or_else(|e| e.into_inner()).current_state = STATE_CLOSED;
    S_OK
}

fn mp_vtbl1() -> *const usize {
    register_vtable_once(&MP_VTBL1, || {
        [
            mpl_qi as *const () as usize,
            mpl_add_ref as *const () as usize,
            mpl_release as *const () as usize,
            mpl_get_iids as *const () as usize,
            mpl_get_rcn as *const () as usize,
            mpl_get_trust as *const () as usize,
            mpl_get_auto_play as *const () as usize,
            mpl_put_auto_play as *const () as usize,
            mpl_get_natural_duration as *const () as usize,
            mpl_get_position as *const () as usize,
            mpl_put_position as *const () as usize,
            mpl_get_buf_progress as *const () as usize,
            mpl_get_state as *const () as usize,
            mpl_get_can_seek as *const () as usize,
            mpl_get_can_pause as *const () as usize,
            mpl_get_looping as *const () as usize,
            mpl_put_looping as *const () as usize,
            mpl_get_is_protected as *const () as usize,
            mpl_get_muted as *const () as usize,
            mpl_put_muted as *const () as usize,
            mpl_get_rate as *const () as usize,
            crate::bridge_entry!(mpl_put_rate) as usize,
            mpl_get_volume as *const () as usize,
            crate::bridge_entry!(mpl_put_volume) as usize,
            mpl_get_markers as *const () as usize,
            mpl_add_opened as *const () as usize,
            mpl_rem_opened as *const () as usize,
            mpl_add_ended as *const () as usize,
            mpl_rem_ended as *const () as usize,
            mpl_add_failed as *const () as usize,
            mpl_rem_failed as *const () as usize,
            mpl_add_state as *const () as usize,
            mpl_rem_state as *const () as usize,
            mpl_add_marker as *const () as usize,
            mpl_rem_marker as *const () as usize,
            mpl_add_rate as *const () as usize,
            mpl_rem_rate as *const () as usize,
            mpl_add_vol as *const () as usize,
            mpl_rem_vol as *const () as usize,
            mpl_add_seek as *const () as usize,
            mpl_rem_seek as *const () as usize,
            mpl_add_bs as *const () as usize,
            mpl_rem_bs as *const () as usize,
            mpl_add_be as *const () as usize,
            mpl_rem_be as *const () as usize,
            mpl_play as *const () as usize,
            mpl_pause as *const () as usize,
            mpl_set_uri as *const () as usize,
        ]
    })
}
fn mp_vtbl2() -> *const usize {
    register_vtable_once(&MP_VTBL2, || {
        [
            mpl2_qi as *const () as usize,
            mpl2_add_ref as *const () as usize,
            mpl2_release as *const () as usize,
            mpl2_get_iids as *const () as usize,
            mpl2_get_rcn as *const () as usize,
            mpl2_get_trust as *const () as usize,
            mpl2_get_smtc as *const () as usize,
            mpl2_get_category as *const () as usize,
            mpl2_put_category as *const () as usize,
            mpl2_get_dev_type as *const () as usize,
            mpl2_put_dev_type as *const () as usize,
        ]
    })
}
fn mp_close_vtbl() -> *const usize {
    register_vtable_once(&MP_CLOSE_VTBL, || {
        [
            mpl_cl_qi as *const () as usize,
            mpl_cl_add_ref as *const () as usize,
            mpl_cl_release as *const () as usize,
            mpl_cl_get_iids as *const () as usize,
            mpl_cl_get_rcn as *const () as usize,
            mpl_cl_get_trust as *const () as usize,
            mpl_cl_close as *const () as usize,
        ]
    })
}

pub(crate) fn create_media_player() -> *mut c_void {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let smtc = create_smtc() as usize;
    Box::into_raw(Box::new(MediaPlayerObj {
        vtbl1: mp_vtbl1(),
        vtbl2: mp_vtbl2(),
        vtbl_close: mp_close_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(MediaPlayerStateData {
            auto_play: true,
            natural_duration: 0,
            position: 0,
            buffering_progress: 0.0,
            current_state: STATE_CLOSED,
            is_looping: false,
            is_muted: false,
            playback_rate: 1.0,
            volume: 1.0,
            audio_category: 0,
            audio_device_type: 0,
            smtc,
        }),
        ev_opened: EventTokenTable::new(),
        ev_ended: EventTokenTable::new(),
        ev_failed: EventTokenTable::new(),
        ev_state: EventTokenTable::new(),
        ev_marker: EventTokenTable::new(),
        ev_rate: EventTokenTable::new(),
        ev_volume: EventTokenTable::new(),
        ev_seek: EventTokenTable::new(),
        ev_buf_start: EventTokenTable::new(),
        ev_buf_end: EventTokenTable::new(),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `MediaPlayer` Activation Factory
// ---------------------------------------------------------------------------

#[repr(C)]
struct MediaPlayerFactoryObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe extern "win64" fn mpf_qi(
    this: *mut MediaPlayerFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        mpf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn mpf_add_ref(this: *mut MediaPlayerFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn mpf_release(this: *mut MediaPlayerFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn mpf_get_iids(
    _this: *mut MediaPlayerFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory], c, i)
}
unsafe extern "win64" fn mpf_get_rcn(_this: *mut MediaPlayerFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_MEDIA_PLAYER, out)
}
unsafe extern "win64" fn mpf_get_trust(_this: *mut MediaPlayerFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn mpf_activate(
    _this: *mut MediaPlayerFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_media_player());
    S_OK
}

fn mp_factory_vtbl() -> *const usize {
    register_vtable_once(&MP_FACTORY_VTBL, || {
        [
            mpf_qi as *const () as usize,
            mpf_add_ref as *const () as usize,
            mpf_release as *const () as usize,
            mpf_get_iids as *const () as usize,
            mpf_get_rcn as *const () as usize,
            mpf_get_trust as *const () as usize,
            mpf_activate as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    if class_name == CLASS_MEDIA_PLAYER {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(MediaPlayerFactoryObj {
            vtbl: mp_factory_vtbl(),
            refs: AtomicU32::new(1),
        }));
        let hr = mpf_qi(obj, iid, out);
        mpf_release(obj);
        return Some(hr);
    }
    None
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    if let Some(hr) = try_get_activation_factory(&name, &IID_IActivationFactory, factory) {
        return hr;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let _ = (rclsid, riid);
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 { S_OK } else { S_FALSE }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_slot_raw};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn media_player_activation_state_volume_and_smtc() {
        unsafe {
            let cls = rust_to_hstring(CLASS_MEDIA_PLAYER).unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            let mut player: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(fac, 6, &[(&mut player as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert!(!player.is_null());

            // Play / Pause state machine
            assert_eq!(com_call_slot_raw(player, 45, &[]).unwrap() as HRESULT, S_OK);
            let mut st: i32 = 0;
            assert_eq!(com_call_slot_raw(player, 12, &[(&mut st as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(st, STATE_PLAYING);
            assert_eq!(com_call_slot_raw(player, 46, &[]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(player, 12, &[(&mut st as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(st, STATE_PAUSED);

            // Volume via direct mpl_put_volume + get_Volume
            assert_eq!(mpl_put_volume(player as *mut MediaPlayerObj, 0.5), S_OK);
            let mut vol: f64 = 0.0;
            assert_eq!(com_call_slot_raw(player, 22, &[(&mut vol as *mut f64) as u64]).unwrap() as HRESULT, S_OK);
            assert!((vol - 0.5).abs() < 1e-9);

            // IMediaPlayer2::get_SystemMediaTransportControls
            let mut mp2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(player, &IID_IMediaPlayer2, &mut mp2), S_OK);
            let mut smtc: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(mp2, 6, &[(&mut smtc as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            assert!(!smtc.is_null());
            com_call_release(smtc);
            com_call_release(mp2);
            com_call_release(player);
            com_call_release(fac);
            let _ = WindowsDeleteString(cls);
        }
    }
}
