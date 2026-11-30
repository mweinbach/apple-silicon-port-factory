// Ported from Wine 11.23 dlls/windows.media.mediacontrol/ (LGPL-2.1-or-later)
//! `windows.media.mediacontrol.dll`: WinRT `Windows.Media.SystemMediaTransportControls`
//! runtime and AudioStateMonitor entry points.
//!
//! Exposes `DllCanUnloadNow`, `DllGetActivationFactory`, `DllGetClassObject`, and
//! `CreateCapture/RenderAudioStateMonitor*` exports. Serves
//! `Windows.Media.SystemMediaTransportControls` (`ISystemMediaTransportControlsInterop`,
//! `ISystemMediaTransportControlsStatics`, `ISystemMediaTransportControls`,
//! `ISystemMediaTransportControls2`, `ISystemMediaTransportControlsDisplayUpdater`,
//! `IMusicDisplayProperties`, `IMusicDisplayProperties2`, `IVideoDisplayProperties`,
//! `IImageDisplayProperties`).

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, guid, name_iid, read_guid,
    register_vtable_once, write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject,
    IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    create_hstring_vector, write_hstring_out, write_iids_out, write_trust_level, EventTokenTable,
    CLASS_E_CLASSNOTAVAILABLE,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.media.idl, systemmediatransportcontrolsinterop.idl)
// ---------------------------------------------------------------------------

pub const IID_ISystemMediaTransportControls: Guid =
    guid("99fa3ff4-1742-42a6-902e-087d41f965ec");
pub const IID_ISystemMediaTransportControls2: Guid =
    guid("ea98d2f6-7f3c-4af2-a586-72889808efb1");
pub const IID_ISystemMediaTransportControlsDisplayUpdater: Guid =
    guid("8abbc53e-fa55-4ecf-ad8e-c984e5dd1550");
pub const IID_ISystemMediaTransportControlsStatics: Guid =
    guid("43ba380a-eca4-4832-91ab-d415fae484c6");
pub const IID_ISystemMediaTransportControlsInterop: Guid =
    guid("ddb0472d-c911-4a1f-86d9-dc3d71a95f5a");
pub const IID_IMusicDisplayProperties: Guid = guid("6bbf0c59-d0a0-4d26-92a0-f978e1d18e7b");
pub const IID_IMusicDisplayProperties2: Guid = guid("00368462-97d3-44b9-b00f-008afcefaf18");
pub const IID_IVideoDisplayProperties: Guid = guid("5609fdb1-5d2d-4872-8170-45dee5bc2f5c");
pub const IID_IImageDisplayProperties: Guid = guid("cd0bc7ef-54e7-411f-9933-f0e98b0a96d2");

const CLASS_SMTC: &str = "Windows.Media.SystemMediaTransportControls";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(
            IID_ISystemMediaTransportControls,
            "ISystemMediaTransportControls",
        );
        name_iid(
            IID_ISystemMediaTransportControls2,
            "ISystemMediaTransportControls2",
        );
        name_iid(
            IID_ISystemMediaTransportControlsDisplayUpdater,
            "ISystemMediaTransportControlsDisplayUpdater",
        );
        name_iid(
            IID_ISystemMediaTransportControlsInterop,
            "ISystemMediaTransportControlsInterop",
        );
        name_iid(IID_IMusicDisplayProperties, "IMusicDisplayProperties");
        name_iid(IID_IMusicDisplayProperties2, "IMusicDisplayProperties2");
        name_iid(IID_IVideoDisplayProperties, "IVideoDisplayProperties");
        name_iid(IID_IImageDisplayProperties, "IImageDisplayProperties");
    });
}

// ---------------------------------------------------------------------------
// `MusicDisplayProperties` (`IMusicDisplayProperties` + `IMusicDisplayProperties2`)
// ---------------------------------------------------------------------------

struct MusicPropsData {
    title: String,
    album_artist: String,
    artist: String,
    album_title: String,
    track_number: u32,
    genres: usize, // IVector<HSTRING>
}

#[repr(C)]
struct MusicPropsObj {
    vtbl1: *const usize,
    vtbl2: *const usize,
    refs: AtomicU32,
    data: Mutex<MusicPropsData>,
}

static MUSIC_VTBL1: OnceLock<[usize; 12]> = OnceLock::new();
static MUSIC_VTBL2: OnceLock<[usize; 11]> = OnceLock::new();

impl MusicPropsObj {
    unsafe fn from_v2(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl2);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn mp_qi(this: *mut MusicPropsObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IMusicDisplayProperties {
        mp_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IMusicDisplayProperties2 {
        mp_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl2) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn mp_add_ref(this: *mut MusicPropsObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn mp_release(this: *mut MusicPropsObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let genres = {
            let mut g = (*this).data.lock().unwrap_or_else(|e| e.into_inner());
            let ptr = g.genres;
            g.genres = 0;
            ptr
        };
        if genres != 0 { com_call_release(genres as *mut c_void); }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn mp_get_iids(_this: *mut MusicPropsObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IMusicDisplayProperties, IID_IMusicDisplayProperties2], c, i)
}
unsafe extern "win64" fn mp_get_rcn(_this: *mut MusicPropsObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Media.MusicDisplayProperties", out)
}
unsafe extern "win64" fn mp_get_trust(_this: *mut MusicPropsObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn mp_get_title(this: *mut MusicPropsObj, out: *mut usize) -> HRESULT {
    let s = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).title.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn mp_put_title(this: *mut MusicPropsObj, v: usize) -> HRESULT {
    (*this).data.lock().unwrap_or_else(|e| e.into_inner()).title = hstring_to_rust(v);
    S_OK
}
unsafe extern "win64" fn mp_get_album_artist(this: *mut MusicPropsObj, out: *mut usize) -> HRESULT {
    let s = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).album_artist.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn mp_put_album_artist(this: *mut MusicPropsObj, v: usize) -> HRESULT {
    (*this).data.lock().unwrap_or_else(|e| e.into_inner()).album_artist = hstring_to_rust(v);
    S_OK
}
unsafe extern "win64" fn mp_get_artist(this: *mut MusicPropsObj, out: *mut usize) -> HRESULT {
    let s = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).artist.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn mp_put_artist(this: *mut MusicPropsObj, v: usize) -> HRESULT {
    (*this).data.lock().unwrap_or_else(|e| e.into_inner()).artist = hstring_to_rust(v);
    S_OK
}

unsafe extern "win64" fn mp2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    mp_qi(MusicPropsObj::from_v2(p), riid, ppv)
}
unsafe extern "win64" fn mp2_add_ref(p: *mut c_void) -> u32 { mp_add_ref(MusicPropsObj::from_v2(p)) }
unsafe extern "win64" fn mp2_release(p: *mut c_void) -> u32 { mp_release(MusicPropsObj::from_v2(p)) }
unsafe extern "win64" fn mp2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    mp_get_iids(MusicPropsObj::from_v2(p), c, i)
}
unsafe extern "win64" fn mp2_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    mp_get_rcn(MusicPropsObj::from_v2(p), out)
}
unsafe extern "win64" fn mp2_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    mp_get_trust(MusicPropsObj::from_v2(p), out)
}
unsafe extern "win64" fn mp2_get_album_title(p: *mut c_void, out: *mut usize) -> HRESULT {
    let s = (*MusicPropsObj::from_v2(p)).data.lock().unwrap_or_else(|e| e.into_inner()).album_title.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn mp2_put_album_title(p: *mut c_void, v: usize) -> HRESULT {
    (*MusicPropsObj::from_v2(p)).data.lock().unwrap_or_else(|e| e.into_inner()).album_title = hstring_to_rust(v);
    S_OK
}
unsafe extern "win64" fn mp2_get_track_num(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = (*MusicPropsObj::from_v2(p)).data.lock().unwrap_or_else(|e| e.into_inner()).track_number;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn mp2_put_track_num(p: *mut c_void, v: u32) -> HRESULT {
    (*MusicPropsObj::from_v2(p)).data.lock().unwrap_or_else(|e| e.into_inner()).track_number = v;
    S_OK
}
unsafe extern "win64" fn mp2_get_genres(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let obj = MusicPropsObj::from_v2(p);
    let genres = {
        let mut g = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
        if g.genres == 0 {
            g.genres = create_hstring_vector(Vec::new()) as usize;
        }
        g.genres
    };
    com_call_add_ref(genres as *mut c_void);
    std::ptr::write_unaligned(out, genres as *mut c_void);
    S_OK
}

fn music_vtbl1() -> *const usize {
    register_vtable_once(&MUSIC_VTBL1, || {
        [
            mp_qi as *const () as usize,
            mp_add_ref as *const () as usize,
            mp_release as *const () as usize,
            mp_get_iids as *const () as usize,
            mp_get_rcn as *const () as usize,
            mp_get_trust as *const () as usize,
            mp_get_title as *const () as usize,
            mp_put_title as *const () as usize,
            mp_get_album_artist as *const () as usize,
            mp_put_album_artist as *const () as usize,
            mp_get_artist as *const () as usize,
            mp_put_artist as *const () as usize,
        ]
    })
}
fn music_vtbl2() -> *const usize {
    register_vtable_once(&MUSIC_VTBL2, || {
        [
            mp2_qi as *const () as usize,
            mp2_add_ref as *const () as usize,
            mp2_release as *const () as usize,
            mp2_get_iids as *const () as usize,
            mp2_get_rcn as *const () as usize,
            mp2_get_trust as *const () as usize,
            mp2_get_album_title as *const () as usize,
            mp2_put_album_title as *const () as usize,
            mp2_get_track_num as *const () as usize,
            mp2_put_track_num as *const () as usize,
            mp2_get_genres as *const () as usize,
        ]
    })
}

fn create_music_props() -> *mut MusicPropsObj {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(MusicPropsObj {
        vtbl1: music_vtbl1(),
        vtbl2: music_vtbl2(),
        refs: AtomicU32::new(1),
        data: Mutex::new(MusicPropsData {
            title: String::new(),
            album_artist: String::new(),
            artist: String::new(),
            album_title: String::new(),
            track_number: 0,
            genres: 0,
        }),
    }))
}

// ---------------------------------------------------------------------------
// `VideoDisplayProperties` & `ImageDisplayProperties` (same 4-method shape)
// ---------------------------------------------------------------------------

#[repr(C)]
struct TitleSubPropsObj {
    vtbl: *const usize,
    refs: AtomicU32,
    iface_iid: Guid,
    class_name: &'static str,
    data: Mutex<(String, String)>,
}

static TITLE_SUB_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn ts_qi(this: *mut TitleSubPropsObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == (*this).iface_iid {
        ts_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn ts_add_ref(this: *mut TitleSubPropsObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ts_release(this: *mut TitleSubPropsObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn ts_get_iids(this: *mut TitleSubPropsObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[(*this).iface_iid], c, i)
}
unsafe extern "win64" fn ts_get_rcn(this: *mut TitleSubPropsObj, out: *mut usize) -> HRESULT {
    write_hstring_out((*this).class_name, out)
}
unsafe extern "win64" fn ts_get_trust(_this: *mut TitleSubPropsObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ts_get_title(this: *mut TitleSubPropsObj, out: *mut usize) -> HRESULT {
    let s = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).0.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn ts_put_title(this: *mut TitleSubPropsObj, v: usize) -> HRESULT {
    (*this).data.lock().unwrap_or_else(|e| e.into_inner()).0 = hstring_to_rust(v);
    S_OK
}
unsafe extern "win64" fn ts_get_sub(this: *mut TitleSubPropsObj, out: *mut usize) -> HRESULT {
    let s = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).1.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn ts_put_sub(this: *mut TitleSubPropsObj, v: usize) -> HRESULT {
    (*this).data.lock().unwrap_or_else(|e| e.into_inner()).1 = hstring_to_rust(v);
    S_OK
}

fn title_sub_vtbl() -> *const usize {
    register_vtable_once(&TITLE_SUB_VTBL, || {
        [
            ts_qi as *const () as usize,
            ts_add_ref as *const () as usize,
            ts_release as *const () as usize,
            ts_get_iids as *const () as usize,
            ts_get_rcn as *const () as usize,
            ts_get_trust as *const () as usize,
            ts_get_title as *const () as usize,
            ts_put_title as *const () as usize,
            ts_get_sub as *const () as usize,
            ts_put_sub as *const () as usize,
        ]
    })
}

fn create_title_sub_props(iface_iid: Guid, class_name: &'static str) -> *mut TitleSubPropsObj {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(TitleSubPropsObj {
        vtbl: title_sub_vtbl(),
        refs: AtomicU32::new(1),
        iface_iid,
        class_name,
        data: Mutex::new((String::new(), String::new())),
    }))
}

// ---------------------------------------------------------------------------
// `SystemMediaTransportControlsDisplayUpdater`
// ---------------------------------------------------------------------------

struct UpdaterState {
    media_type: i32,
    app_media_id: String,
    thumbnail: usize,
    music: *mut MusicPropsObj,
    video: *mut TitleSubPropsObj,
    image: *mut TitleSubPropsObj,
}

#[repr(C)]
struct DisplayUpdaterObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<UpdaterState>,
}

static UPDATER_VTBL: OnceLock<[usize; 18]> = OnceLock::new();

unsafe extern "win64" fn du_qi(this: *mut DisplayUpdaterObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_ISystemMediaTransportControlsDisplayUpdater
    {
        du_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn du_add_ref(this: *mut DisplayUpdaterObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn du_release(this: *mut DisplayUpdaterObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (thumb, music, video, image) = {
            let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            let t = g.thumbnail;
            let m = g.music;
            let v = g.video;
            let im = g.image;
            g.thumbnail = 0;
            g.music = std::ptr::null_mut();
            g.video = std::ptr::null_mut();
            g.image = std::ptr::null_mut();
            (t, m, v, im)
        };
        if thumb != 0 { com_call_release(thumb as *mut c_void); }
        if !music.is_null() { mp_release(music); }
        if !video.is_null() { ts_release(video); }
        if !image.is_null() { ts_release(image); }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn du_get_iids(_this: *mut DisplayUpdaterObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_ISystemMediaTransportControlsDisplayUpdater], c, i)
}
unsafe extern "win64" fn du_get_rcn(_this: *mut DisplayUpdaterObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Media.SystemMediaTransportControlsDisplayUpdater", out)
}
unsafe extern "win64" fn du_get_trust(_this: *mut DisplayUpdaterObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn du_get_type(this: *mut DisplayUpdaterObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).media_type);
    S_OK
}
unsafe extern "win64" fn du_put_type(this: *mut DisplayUpdaterObj, v: i32) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).media_type = v;
    S_OK
}
unsafe extern "win64" fn du_get_app_id(this: *mut DisplayUpdaterObj, out: *mut usize) -> HRESULT {
    let s = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).app_media_id.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn du_put_app_id(this: *mut DisplayUpdaterObj, v: usize) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).app_media_id = hstring_to_rust(v);
    S_OK
}
unsafe extern "win64" fn du_get_thumbnail(this: *mut DisplayUpdaterObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let t = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).thumbnail;
    if t != 0 {
        com_call_add_ref(t as *mut c_void);
        std::ptr::write_unaligned(out, t as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn du_put_thumbnail(this: *mut DisplayUpdaterObj, val: *mut c_void) -> HRESULT {
    if !val.is_null() { com_call_add_ref(val); }
    let old = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let old = g.thumbnail;
        g.thumbnail = val as usize;
        old
    };
    if old != 0 { com_call_release(old as *mut c_void); }
    S_OK
}
unsafe extern "win64" fn du_get_music(this: *mut DisplayUpdaterObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let ptr = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).music;
    mp_add_ref(ptr);
    std::ptr::write_unaligned(out, ptr as *mut c_void);
    S_OK
}
unsafe extern "win64" fn du_get_video(this: *mut DisplayUpdaterObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let ptr = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).video;
    ts_add_ref(ptr);
    std::ptr::write_unaligned(out, ptr as *mut c_void);
    S_OK
}
unsafe extern "win64" fn du_get_image(this: *mut DisplayUpdaterObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let ptr = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).image;
    ts_add_ref(ptr);
    std::ptr::write_unaligned(out, ptr as *mut c_void);
    S_OK
}
unsafe extern "win64" fn du_copy_from_file_async(
    _this: *mut DisplayUpdaterObj,
    _media_type: i32,
    _file: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn du_clear_all(this: *mut DisplayUpdaterObj) -> HRESULT {
    let (old_thumb, music, video, image) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.media_type = 0;
        g.app_media_id.clear();
        let old = g.thumbnail;
        g.thumbnail = 0;
        (old, g.music, g.video, g.image)
    };
    if old_thumb != 0 { com_call_release(old_thumb as *mut c_void); }
    if !music.is_null() {
        let mut md = (*music).data.lock().unwrap_or_else(|e| e.into_inner());
        md.title.clear();
        md.album_artist.clear();
        md.artist.clear();
        md.album_title.clear();
        md.track_number = 0;
    }
    if !video.is_null() {
        let mut vd = (*video).data.lock().unwrap_or_else(|e| e.into_inner());
        vd.0.clear();
        vd.1.clear();
    }
    if !image.is_null() {
        let mut id = (*image).data.lock().unwrap_or_else(|e| e.into_inner());
        id.0.clear();
        id.1.clear();
    }
    S_OK
}
unsafe extern "win64" fn du_update(_this: *mut DisplayUpdaterObj) -> HRESULT {
    S_OK
}

fn updater_vtbl() -> *const usize {
    register_vtable_once(&UPDATER_VTBL, || {
        [
            du_qi as *const () as usize,
            du_add_ref as *const () as usize,
            du_release as *const () as usize,
            du_get_iids as *const () as usize,
            du_get_rcn as *const () as usize,
            du_get_trust as *const () as usize,
            du_get_type as *const () as usize,
            du_put_type as *const () as usize,
            du_get_app_id as *const () as usize,
            du_put_app_id as *const () as usize,
            du_get_thumbnail as *const () as usize,
            du_put_thumbnail as *const () as usize,
            du_get_music as *const () as usize,
            du_get_video as *const () as usize,
            du_get_image as *const () as usize,
            du_copy_from_file_async as *const () as usize,
            du_clear_all as *const () as usize,
            du_update as *const () as usize,
        ]
    })
}

fn create_display_updater() -> *mut DisplayUpdaterObj {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let music = create_music_props();
    let video = create_title_sub_props(IID_IVideoDisplayProperties, "Windows.Media.VideoDisplayProperties");
    let image = create_title_sub_props(IID_IImageDisplayProperties, "Windows.Media.ImageDisplayProperties");
    Box::into_raw(Box::new(DisplayUpdaterObj {
        vtbl: updater_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(UpdaterState {
            media_type: 0,
            app_media_id: String::new(),
            thumbnail: 0,
            music,
            video,
            image,
        }),
    }))
}

// ---------------------------------------------------------------------------
// `SystemMediaTransportControls` (`ISystemMediaTransportControls` + `2`)
// ---------------------------------------------------------------------------

struct SmtcState {
    playback_status: i32,
    sound_level: i32,
    flags: [bool; 11], // enabled, play, stop, pause, record, ff, rewind, prev, next, ch_up, ch_down
    auto_repeat: i32,
    shuffle: bool,
    playback_rate: f64,
    updater: *mut DisplayUpdaterObj,
}

#[repr(C)]
struct SmtcObj {
    vtbl1: *const usize,
    vtbl2: *const usize,
    refs: AtomicU32,
    state: Mutex<SmtcState>,
    btn_events: EventTokenTable,
    prop_events: EventTokenTable,
    pos_req_events: EventTokenTable,
    rate_req_events: EventTokenTable,
    shuf_req_events: EventTokenTable,
    rep_req_events: EventTokenTable,
}

static SMTC_VTBL1: OnceLock<[usize; 36]> = OnceLock::new();
static SMTC_VTBL2: OnceLock<[usize; 21]> = OnceLock::new();

impl SmtcObj {
    unsafe fn from_v2(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl2);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn smtc_qi(this: *mut SmtcObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_ISystemMediaTransportControls
    {
        smtc_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ISystemMediaTransportControls2 {
        smtc_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl2) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn smtc_add_ref(this: *mut SmtcObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn smtc_release(this: *mut SmtcObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let upd = {
            let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            let u = g.updater;
            g.updater = std::ptr::null_mut();
            u
        };
        if !upd.is_null() { du_release(upd); }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn smtc_get_iids(_this: *mut SmtcObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(
        &[IID_ISystemMediaTransportControls, IID_ISystemMediaTransportControls2],
        c,
        i,
    )
}
unsafe extern "win64" fn smtc_get_rcn(_this: *mut SmtcObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_SMTC, out)
}
unsafe extern "win64" fn smtc_get_trust(_this: *mut SmtcObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn smtc_get_status(this: *mut SmtcObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).playback_status);
    S_OK
}
unsafe extern "win64" fn smtc_put_status(this: *mut SmtcObj, v: i32) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).playback_status = v;
    S_OK
}
unsafe extern "win64" fn smtc_get_updater(this: *mut SmtcObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let u = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).updater;
    du_add_ref(u);
    std::ptr::write_unaligned(out, u as *mut c_void);
    S_OK
}
unsafe extern "win64" fn smtc_get_sound_level(this: *mut SmtcObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).sound_level);
    S_OK
}

macro_rules! smtc_flag_accessors {
    ($get:ident, $put:ident, $idx:expr) => {
        unsafe extern "win64" fn $get(this: *mut SmtcObj, out: *mut u8) -> HRESULT {
            if out.is_null() { return E_POINTER; }
            std::ptr::write_unaligned(
                out,
                (*this).state.lock().unwrap_or_else(|e| e.into_inner()).flags[$idx] as u8,
            );
            S_OK
        }
        unsafe extern "win64" fn $put(this: *mut SmtcObj, v: u8) -> HRESULT {
            (*this).state.lock().unwrap_or_else(|e| e.into_inner()).flags[$idx] = v != 0;
            S_OK
        }
    };
}
smtc_flag_accessors!(smtc_get_f0, smtc_put_f0, 0);
smtc_flag_accessors!(smtc_get_f1, smtc_put_f1, 1);
smtc_flag_accessors!(smtc_get_f2, smtc_put_f2, 2);
smtc_flag_accessors!(smtc_get_f3, smtc_put_f3, 3);
smtc_flag_accessors!(smtc_get_f4, smtc_put_f4, 4);
smtc_flag_accessors!(smtc_get_f5, smtc_put_f5, 5);
smtc_flag_accessors!(smtc_get_f6, smtc_put_f6, 6);
smtc_flag_accessors!(smtc_get_f7, smtc_put_f7, 7);
smtc_flag_accessors!(smtc_get_f8, smtc_put_f8, 8);
smtc_flag_accessors!(smtc_get_f9, smtc_put_f9, 9);
smtc_flag_accessors!(smtc_get_f10, smtc_put_f10, 10);

unsafe extern "win64" fn smtc_add_btn(this: *mut SmtcObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).btn_events.add(h, t)
}
unsafe extern "win64" fn smtc_rem_btn(this: *mut SmtcObj, t: i64) -> HRESULT {
    (*this).btn_events.remove(t)
}
unsafe extern "win64" fn smtc_add_prop(this: *mut SmtcObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).prop_events.add(h, t)
}
unsafe extern "win64" fn smtc_rem_prop(this: *mut SmtcObj, t: i64) -> HRESULT {
    (*this).prop_events.remove(t)
}

// ISystemMediaTransportControls2
unsafe extern "win64" fn smtc2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    smtc_qi(SmtcObj::from_v2(p), riid, ppv)
}
unsafe extern "win64" fn smtc2_add_ref(p: *mut c_void) -> u32 { smtc_add_ref(SmtcObj::from_v2(p)) }
unsafe extern "win64" fn smtc2_release(p: *mut c_void) -> u32 { smtc_release(SmtcObj::from_v2(p)) }
unsafe extern "win64" fn smtc2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    smtc_get_iids(SmtcObj::from_v2(p), c, i)
}
unsafe extern "win64" fn smtc2_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    smtc_get_rcn(SmtcObj::from_v2(p), out)
}
unsafe extern "win64" fn smtc2_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    smtc_get_trust(SmtcObj::from_v2(p), out)
}
unsafe extern "win64" fn smtc2_get_repeat(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*SmtcObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).auto_repeat);
    S_OK
}
unsafe extern "win64" fn smtc2_put_repeat(p: *mut c_void, v: i32) -> HRESULT {
    (*SmtcObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).auto_repeat = v;
    S_OK
}
unsafe extern "win64" fn smtc2_get_shuffle(p: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*SmtcObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).shuffle as u8);
    S_OK
}
unsafe extern "win64" fn smtc2_put_shuffle(p: *mut c_void, v: u8) -> HRESULT {
    (*SmtcObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).shuffle = v != 0;
    S_OK
}
unsafe extern "win64" fn smtc2_get_rate(p: *mut c_void, out: *mut f64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*SmtcObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).playback_rate);
    S_OK
}
unsafe extern "win64" fn smtc2_put_rate(p: *mut c_void, v: f64) -> HRESULT {
    if !v.is_finite() || v < 0.0 { return E_INVALIDARG; }
    (*SmtcObj::from_v2(p)).state.lock().unwrap_or_else(|e| e.into_inner()).playback_rate = v;
    S_OK
}
crate::win64_bridge!(fn smtc2_put_rate(*mut c_void, f64) -> HRESULT);

unsafe extern "win64" fn smtc2_update_timeline(_p: *mut c_void, _props: *mut c_void) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn smtc2_add_pos(p: *mut c_void, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*SmtcObj::from_v2(p)).pos_req_events.add(h, t)
}
unsafe extern "win64" fn smtc2_rem_pos(p: *mut c_void, t: i64) -> HRESULT {
    (*SmtcObj::from_v2(p)).pos_req_events.remove(t)
}
unsafe extern "win64" fn smtc2_add_rate(p: *mut c_void, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*SmtcObj::from_v2(p)).rate_req_events.add(h, t)
}
unsafe extern "win64" fn smtc2_rem_rate(p: *mut c_void, t: i64) -> HRESULT {
    (*SmtcObj::from_v2(p)).rate_req_events.remove(t)
}
unsafe extern "win64" fn smtc2_add_shuf(p: *mut c_void, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*SmtcObj::from_v2(p)).shuf_req_events.add(h, t)
}
unsafe extern "win64" fn smtc2_rem_shuf(p: *mut c_void, t: i64) -> HRESULT {
    (*SmtcObj::from_v2(p)).shuf_req_events.remove(t)
}
unsafe extern "win64" fn smtc2_add_rep(p: *mut c_void, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*SmtcObj::from_v2(p)).rep_req_events.add(h, t)
}
unsafe extern "win64" fn smtc2_rem_rep(p: *mut c_void, t: i64) -> HRESULT {
    (*SmtcObj::from_v2(p)).rep_req_events.remove(t)
}

fn smtc_vtbl1() -> *const usize {
    register_vtable_once(&SMTC_VTBL1, || {
        [
            smtc_qi as *const () as usize,
            smtc_add_ref as *const () as usize,
            smtc_release as *const () as usize,
            smtc_get_iids as *const () as usize,
            smtc_get_rcn as *const () as usize,
            smtc_get_trust as *const () as usize,
            smtc_get_status as *const () as usize,
            smtc_put_status as *const () as usize,
            smtc_get_updater as *const () as usize,
            smtc_get_sound_level as *const () as usize,
            smtc_get_f0 as *const () as usize,
            smtc_put_f0 as *const () as usize,
            smtc_get_f1 as *const () as usize,
            smtc_put_f1 as *const () as usize,
            smtc_get_f2 as *const () as usize,
            smtc_put_f2 as *const () as usize,
            smtc_get_f3 as *const () as usize,
            smtc_put_f3 as *const () as usize,
            smtc_get_f4 as *const () as usize,
            smtc_put_f4 as *const () as usize,
            smtc_get_f5 as *const () as usize,
            smtc_put_f5 as *const () as usize,
            smtc_get_f6 as *const () as usize,
            smtc_put_f6 as *const () as usize,
            smtc_get_f7 as *const () as usize,
            smtc_put_f7 as *const () as usize,
            smtc_get_f8 as *const () as usize,
            smtc_put_f8 as *const () as usize,
            smtc_get_f9 as *const () as usize,
            smtc_put_f9 as *const () as usize,
            smtc_get_f10 as *const () as usize,
            smtc_put_f10 as *const () as usize,
            smtc_add_btn as *const () as usize,
            smtc_rem_btn as *const () as usize,
            smtc_add_prop as *const () as usize,
            smtc_rem_prop as *const () as usize,
        ]
    })
}
fn smtc_vtbl2() -> *const usize {
    register_vtable_once(&SMTC_VTBL2, || {
        [
            smtc2_qi as *const () as usize,
            smtc2_add_ref as *const () as usize,
            smtc2_release as *const () as usize,
            smtc2_get_iids as *const () as usize,
            smtc2_get_rcn as *const () as usize,
            smtc2_get_trust as *const () as usize,
            smtc2_get_repeat as *const () as usize,
            smtc2_put_repeat as *const () as usize,
            smtc2_get_shuffle as *const () as usize,
            smtc2_put_shuffle as *const () as usize,
            smtc2_get_rate as *const () as usize,
            crate::bridge_entry!(smtc2_put_rate) as usize,
            smtc2_update_timeline as *const () as usize,
            smtc2_add_pos as *const () as usize,
            smtc2_rem_pos as *const () as usize,
            smtc2_add_rate as *const () as usize,
            smtc2_rem_rate as *const () as usize,
            smtc2_add_shuf as *const () as usize,
            smtc2_rem_shuf as *const () as usize,
            smtc2_add_rep as *const () as usize,
            smtc2_rem_rep as *const () as usize,
        ]
    })
}

pub(crate) fn create_smtc() -> *mut c_void {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let updater = create_display_updater();
    Box::into_raw(Box::new(SmtcObj {
        vtbl1: smtc_vtbl1(),
        vtbl2: smtc_vtbl2(),
        refs: AtomicU32::new(1),
        state: Mutex::new(SmtcState {
            playback_status: 0, // Closed
            sound_level: 2,     // Full
            flags: [true, false, false, false, false, false, false, false, false, false, false],
            auto_repeat: 0,
            shuffle: false,
            playback_rate: 1.0,
            updater,
        }),
        btn_events: EventTokenTable::new(),
        prop_events: EventTokenTable::new(),
        pos_req_events: EventTokenTable::new(),
        rate_req_events: EventTokenTable::new(),
        shuf_req_events: EventTokenTable::new(),
        rep_req_events: EventTokenTable::new(),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `SystemMediaTransportControls` Activation Factory (`Interop` + `Statics`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct SmtcFactoryObj {
    vtbl_factory: *const usize,
    vtbl_interop: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static SMTC_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static SMTC_INTEROP_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static SMTC_STATICS_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl SmtcFactoryObj {
    unsafe fn from_interop(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_interop);
        (p as *mut u8).sub(off) as *mut Self
    }
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn smtcf_qi(
    this: *mut SmtcFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IActivationFactory {
        smtcf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ISystemMediaTransportControlsInterop {
        smtcf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_interop) as *mut c_void);
        S_OK
    } else if iid == IID_ISystemMediaTransportControlsStatics {
        smtcf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn smtcf_add_ref(this: *mut SmtcFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn smtcf_release(this: *mut SmtcFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn smtcf_get_iids(_this: *mut SmtcFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(
        &[
            IID_IActivationFactory,
            IID_ISystemMediaTransportControlsInterop,
            IID_ISystemMediaTransportControlsStatics,
        ],
        c,
        i,
    )
}
unsafe extern "win64" fn smtcf_get_rcn(_this: *mut SmtcFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_SMTC, out)
}
unsafe extern "win64" fn smtcf_get_trust(_this: *mut SmtcFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn smtcf_activate(_this: *mut SmtcFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn smtci_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    smtcf_qi(SmtcFactoryObj::from_interop(p), riid, ppv)
}
unsafe extern "win64" fn smtci_add_ref(p: *mut c_void) -> u32 { smtcf_add_ref(SmtcFactoryObj::from_interop(p)) }
unsafe extern "win64" fn smtci_release(p: *mut c_void) -> u32 { smtcf_release(SmtcFactoryObj::from_interop(p)) }
unsafe extern "win64" fn smtci_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    smtcf_get_iids(SmtcFactoryObj::from_interop(p), c, i)
}
unsafe extern "win64" fn smtci_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    smtcf_get_rcn(SmtcFactoryObj::from_interop(p), out)
}
unsafe extern "win64" fn smtci_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    smtcf_get_trust(SmtcFactoryObj::from_interop(p), out)
}
unsafe extern "win64" fn smtci_get_for_window(
    _p: *mut c_void,
    window: *mut c_void,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if window.is_null() { return E_INVALIDARG; }
    let obj = create_smtc();
    let hr = com_call_qi(obj, riid, out);
    com_call_release(obj);
    hr
}

unsafe extern "win64" fn smtcs_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    smtcf_qi(SmtcFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn smtcs_add_ref(p: *mut c_void) -> u32 { smtcf_add_ref(SmtcFactoryObj::from_statics(p)) }
unsafe extern "win64" fn smtcs_release(p: *mut c_void) -> u32 { smtcf_release(SmtcFactoryObj::from_statics(p)) }
unsafe extern "win64" fn smtcs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    smtcf_get_iids(SmtcFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn smtcs_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    smtcf_get_rcn(SmtcFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn smtcs_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    smtcf_get_trust(SmtcFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn smtcs_get_for_current_view(
    _p: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, create_smtc());
    S_OK
}

fn smtc_fac_vtbl() -> *const usize {
    register_vtable_once(&SMTC_FAC_VTBL, || {
        [
            smtcf_qi as *const () as usize,
            smtcf_add_ref as *const () as usize,
            smtcf_release as *const () as usize,
            smtcf_get_iids as *const () as usize,
            smtcf_get_rcn as *const () as usize,
            smtcf_get_trust as *const () as usize,
            smtcf_activate as *const () as usize,
        ]
    })
}
fn smtc_interop_vtbl() -> *const usize {
    register_vtable_once(&SMTC_INTEROP_VTBL, || {
        [
            smtci_qi as *const () as usize,
            smtci_add_ref as *const () as usize,
            smtci_release as *const () as usize,
            smtci_get_iids as *const () as usize,
            smtci_get_rcn as *const () as usize,
            smtci_get_trust as *const () as usize,
            smtci_get_for_window as *const () as usize,
        ]
    })
}
fn smtc_statics_vtbl() -> *const usize {
    register_vtable_once(&SMTC_STATICS_VTBL, || {
        [
            smtcs_qi as *const () as usize,
            smtcs_add_ref as *const () as usize,
            smtcs_release as *const () as usize,
            smtcs_get_iids as *const () as usize,
            smtcs_get_rcn as *const () as usize,
            smtcs_get_trust as *const () as usize,
            smtcs_get_for_current_view as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Internal activation dispatcher + DLL exports (windows.media.mediacontrol.spec)
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    if class_name == CLASS_SMTC {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(SmtcFactoryObj {
            vtbl_factory: smtc_fac_vtbl(),
            vtbl_interop: smtc_interop_vtbl(),
            vtbl_statics: smtc_statics_vtbl(),
            refs: AtomicU32::new(1),
        }));
        let hr = smtcf_qi(obj, iid, out);
        smtcf_release(obj);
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

pub unsafe extern "win64" fn CreateCaptureAudioStateMonitor(
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
pub unsafe extern "win64" fn CreateCaptureAudioStateMonitorForCategory(
    _category: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
pub unsafe extern "win64" fn CreateCaptureAudioStateMonitorForCategoryAndDeviceId(
    _category: i32,
    _device_id: LPCWSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
pub unsafe extern "win64" fn CreateCaptureAudioStateMonitorForCategoryAndDeviceRole(
    _category: i32,
    _role: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
pub unsafe extern "win64" fn CreateRenderAudioStateMonitor(
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
pub unsafe extern "win64" fn CreateRenderAudioStateMonitorForCategory(
    _category: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
pub unsafe extern "win64" fn CreateRenderAudioStateMonitorForCategoryAndDeviceId(
    _category: i32,
    _device_id: LPCWSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
pub unsafe extern "win64" fn CreateRenderAudioStateMonitorForCategoryAndDeviceRole(
    _category: i32,
    _role: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot_raw;
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn smtc_interop_display_updater_and_music_props() {
        unsafe {
            let cls = rust_to_hstring(CLASS_SMTC).unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            let mut interop: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_ISystemMediaTransportControlsInterop, &mut interop), S_OK);

            // Null HWND -> E_INVALIDARG
            let mut smtc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    interop,
                    6,
                    &[0, (&IID_ISystemMediaTransportControls as *const Guid) as u64, (&mut smtc as *mut *mut c_void) as u64],
                ).unwrap() as HRESULT,
                E_INVALIDARG
            );
            // Valid HWND -> SMTC
            assert_eq!(
                com_call_slot_raw(
                    interop,
                    6,
                    &[0x1234, (&IID_ISystemMediaTransportControls as *const Guid) as u64, (&mut smtc as *mut *mut c_void) as u64],
                ).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(com_call_slot_raw(smtc, 7, &[3]).unwrap() as HRESULT, S_OK); // Playing
            let mut st: i32 = 0;
            assert_eq!(com_call_slot_raw(smtc, 6, &[(&mut st as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(st, 3);

            // DisplayUpdater -> MusicProperties
            let mut upd: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(smtc, 8, &[(&mut upd as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut music: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(upd, 12, &[(&mut music as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let title = rust_to_hstring("Herald of Darkness").unwrap();
            assert_eq!(com_call_slot_raw(music, 7, &[title as u64]).unwrap() as HRESULT, S_OK);
            let mut got: usize = 0;
            assert_eq!(com_call_slot_raw(music, 6, &[(&mut got as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(hstring_to_rust(got), "Herald of Darkness");
            let _ = WindowsDeleteString(got);
            let _ = WindowsDeleteString(title);

            com_call_release(music);
            com_call_release(upd);
            com_call_release(smtc);
            com_call_release(interop);
            com_call_release(fac);
            let _ = WindowsDeleteString(cls);
        }
    }
}
