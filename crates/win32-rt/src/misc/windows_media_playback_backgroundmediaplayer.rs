// Ported from Wine 11.23 dlls/windows.media.playback.backgroundmediaplayer/ (LGPL-2.1-or-later)
//! `windows.media.playback.backgroundmediaplayer.dll`: WinRT
//! `Windows.Media.Playback.BackgroundMediaPlayer` runtime.
//!
//! Exposes `DllCanUnloadNow`, `DllGetActivationFactory`, and `DllGetClassObject` for
//! `Windows.Media.Playback.BackgroundMediaPlayer` (`IBackgroundMediaPlayerStatics`),
//! backed by `windows_media_playback_mediaplayer::create_media_player`.

use crate::com::{
    com_call_add_ref, com_call_release, com_call_slot_raw, guid, name_iid, read_guid,
    register_vtable_once, write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject,
    IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    write_hstring_out, write_iids_out, write_trust_level, EventTokenTable,
    CLASS_E_CLASSNOTAVAILABLE,
};
use crate::misc::windows_media_playback_mediaplayer::create_media_player;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.media.playback.idl)
// ---------------------------------------------------------------------------

pub const IID_IBackgroundMediaPlayerStatics: Guid =
    guid("856ddbc1-55f7-471f-a0f2-68ac4c904592");

const CLASS_BG_MEDIA_PLAYER: &str = "Windows.Media.Playback.BackgroundMediaPlayer";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SINGLETON_PLAYER: LazyLock<Mutex<usize>> = LazyLock::new(|| Mutex::new(0));

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(
            IID_IBackgroundMediaPlayerStatics,
            "IBackgroundMediaPlayerStatics",
        );
    });
}

// ---------------------------------------------------------------------------
// `BackgroundMediaPlayer` Activation Factory (`IBackgroundMediaPlayerStatics`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct BgMediaPlayerFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
    bg_events: EventTokenTable,
    fg_events: EventTokenTable,
}

static BG_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static BG_STATICS_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

impl BgMediaPlayerFactoryObj {
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn bgf_qi(
    this: *mut BgMediaPlayerFactoryObj,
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
        bgf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IBackgroundMediaPlayerStatics {
        bgf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn bgf_add_ref(this: *mut BgMediaPlayerFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn bgf_release(this: *mut BgMediaPlayerFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn bgf_get_iids(
    _this: *mut BgMediaPlayerFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IBackgroundMediaPlayerStatics], c, i)
}
unsafe extern "win64" fn bgf_get_rcn(_this: *mut BgMediaPlayerFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_BG_MEDIA_PLAYER, out)
}
unsafe extern "win64" fn bgf_get_trust(_this: *mut BgMediaPlayerFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn bgf_activate(
    _this: *mut BgMediaPlayerFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn bgs_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    bgf_qi(BgMediaPlayerFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn bgs_add_ref(p: *mut c_void) -> u32 {
    bgf_add_ref(BgMediaPlayerFactoryObj::from_statics(p))
}
unsafe extern "win64" fn bgs_release(p: *mut c_void) -> u32 {
    bgf_release(BgMediaPlayerFactoryObj::from_statics(p))
}
unsafe extern "win64" fn bgs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    bgf_get_iids(BgMediaPlayerFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn bgs_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    bgf_get_rcn(BgMediaPlayerFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn bgs_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    bgf_get_trust(BgMediaPlayerFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn bgs_get_current(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let existing = *SINGLETON_PLAYER.lock().unwrap_or_else(|e| e.into_inner());
    let player = if existing != 0 {
        existing as *mut c_void
    } else {
        // Construct outside lock so COM vtable registration never runs under SINGLETON_PLAYER.
        let fresh = create_media_player();
        let mut g = SINGLETON_PLAYER.lock().unwrap_or_else(|e| e.into_inner());
        if *g == 0 {
            *g = fresh as usize;
            drop(g);
            fresh
        } else {
            let winner = *g as *mut c_void;
            drop(g);
            com_call_release(fresh);
            winner
        }
    };
    com_call_add_ref(player);
    std::ptr::write_unaligned(out, player);
    S_OK
}
unsafe extern "win64" fn bgs_add_bg(p: *mut c_void, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*BgMediaPlayerFactoryObj::from_statics(p)).bg_events.add(h, t)
}
unsafe extern "win64" fn bgs_rem_bg(p: *mut c_void, t: i64) -> HRESULT {
    (*BgMediaPlayerFactoryObj::from_statics(p)).bg_events.remove(t)
}
unsafe extern "win64" fn bgs_add_fg(p: *mut c_void, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*BgMediaPlayerFactoryObj::from_statics(p)).fg_events.add(h, t)
}
unsafe extern "win64" fn bgs_rem_fg(p: *mut c_void, t: i64) -> HRESULT {
    (*BgMediaPlayerFactoryObj::from_statics(p)).fg_events.remove(t)
}
unsafe extern "win64" fn bgs_send_bg(_p: *mut c_void, _val: *mut c_void) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn bgs_send_fg(_p: *mut c_void, _val: *mut c_void) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn bgs_is_playing(_p: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let player = *SINGLETON_PLAYER.lock().unwrap_or_else(|e| e.into_inner());
    if player == 0 {
        std::ptr::write_unaligned(out, 0);
        return S_OK;
    }
    com_call_add_ref(player as *mut c_void);
    let mut state: i32 = 0;
    let _ = com_call_slot_raw(player as *mut c_void, 12, &[(&mut state as *mut i32) as u64]);
    com_call_release(player as *mut c_void);
    std::ptr::write_unaligned(out, (state == 3) as u8); // MediaPlayerState::Playing == 3
    S_OK
}
unsafe extern "win64" fn bgs_shutdown(_p: *mut c_void) -> HRESULT {
    let old = {
        let mut g = SINGLETON_PLAYER.lock().unwrap_or_else(|e| e.into_inner());
        let p = *g;
        *g = 0;
        p
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

fn bg_factory_vtbl() -> *const usize {
    register_vtable_once(&BG_FACTORY_VTBL, || {
        [
            bgf_qi as *const () as usize,
            bgf_add_ref as *const () as usize,
            bgf_release as *const () as usize,
            bgf_get_iids as *const () as usize,
            bgf_get_rcn as *const () as usize,
            bgf_get_trust as *const () as usize,
            bgf_activate as *const () as usize,
        ]
    })
}
fn bg_statics_vtbl() -> *const usize {
    register_vtable_once(&BG_STATICS_VTBL, || {
        [
            bgs_qi as *const () as usize,
            bgs_add_ref as *const () as usize,
            bgs_release as *const () as usize,
            bgs_get_iids as *const () as usize,
            bgs_get_rcn as *const () as usize,
            bgs_get_trust as *const () as usize,
            bgs_get_current as *const () as usize,
            bgs_add_bg as *const () as usize,
            bgs_rem_bg as *const () as usize,
            bgs_add_fg as *const () as usize,
            bgs_rem_fg as *const () as usize,
            bgs_send_bg as *const () as usize,
            bgs_send_fg as *const () as usize,
            bgs_is_playing as *const () as usize,
            bgs_shutdown as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    if class_name == CLASS_BG_MEDIA_PLAYER {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(BgMediaPlayerFactoryObj {
            vtbl_factory: bg_factory_vtbl(),
            vtbl_statics: bg_statics_vtbl(),
            refs: AtomicU32::new(1),
            bg_events: EventTokenTable::new(),
            fg_events: EventTokenTable::new(),
        }));
        let hr = bgf_qi(obj, iid, out);
        bgf_release(obj);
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
    use crate::com::com_call_qi;
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn background_media_player_returns_singleton_and_shuts_down() {
        unsafe {
            let cls = rust_to_hstring(CLASS_BG_MEDIA_PLAYER).unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            let mut st: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IBackgroundMediaPlayerStatics, &mut st), S_OK);

            let mut p1: *mut c_void = std::ptr::null_mut();
            let mut p2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(st, 6, &[(&mut p1 as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(st, 6, &[(&mut p2 as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            assert!(!p1.is_null());
            assert_eq!(p1, p2);

            let mut playing: u8 = 1;
            assert_eq!(com_call_slot_raw(st, 13, &[(&mut playing as *mut u8) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(playing, 0);

            assert_eq!(com_call_slot_raw(p1, 45, &[]).unwrap() as HRESULT, S_OK); // Play
            assert_eq!(com_call_slot_raw(st, 13, &[(&mut playing as *mut u8) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(playing, 1);

            com_call_release(p2);
            com_call_release(p1);
            assert_eq!(com_call_slot_raw(st, 14, &[]).unwrap() as HRESULT, S_OK); // Shutdown
            com_call_release(st);
            com_call_release(fac);
            let _ = WindowsDeleteString(cls);
        }
    }
}
