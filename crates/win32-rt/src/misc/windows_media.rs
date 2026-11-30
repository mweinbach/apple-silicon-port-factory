// Ported from Wine 11.23 dlls/windows.media/ (LGPL-2.1-or-later)
//! `windows.media.dll`: WinRT `Windows.Media` runtime.
//!
//! Exposes `DllGetActivationFactory`, `DllCanUnloadNow`, and `DllGetClassObject` for:
//! - `Windows.Media.ClosedCaptioning.ClosedCaptionProperties` (`IClosedCaptionPropertiesStatics`)
//! - `Windows.Media.Transcoding.MediaTranscoder` (`IMediaTranscoder`, `IMediaTranscoder2`)

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    write_hstring_out, write_iids_out, write_trust_level, CLASS_E_CLASSNOTAVAILABLE,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.media.closedcaptioning.idl, windows.media.transcoding.idl)
// ---------------------------------------------------------------------------

pub const IID_IClosedCaptionPropertiesStatics: Guid =
    guid("10aa1f84-cc30-4141-b503-5272289e0c20");
pub const IID_IMediaTranscoder: Guid = guid("190c99d2-a0aa-4d34-86bc-eed1b12c2f5b");
pub const IID_IMediaTranscoder2: Guid = guid("40531d74-35e0-4f04-8574-ca8bc4e5a082");

const CLASS_CLOSED_CAPTIONS: &str = "Windows.Media.ClosedCaptioning.ClosedCaptionProperties";
const CLASS_MEDIA_TRANSCODER: &str = "Windows.Media.Transcoding.MediaTranscoder";

/// `Windows.UI.Color` (`#[repr(C)] { a, r, g, b }`, 4 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct UiColor {
    a: u8,
    r: u8,
    g: u8,
    b: u8,
}

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(
            IID_IClosedCaptionPropertiesStatics,
            "IClosedCaptionPropertiesStatics",
        );
        name_iid(IID_IMediaTranscoder, "IMediaTranscoder");
        name_iid(IID_IMediaTranscoder2, "IMediaTranscoder2");
    });
}

// ---------------------------------------------------------------------------
// `ClosedCaptionProperties` (`IActivationFactory` + `IClosedCaptionPropertiesStatics`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct CaptionsFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static CC_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static CC_STATICS_VTBL: OnceLock<[usize; 18]> = OnceLock::new();

impl CaptionsFactoryObj {
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn ccf_qi(
    this: *mut CaptionsFactoryObj,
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
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        ccf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IClosedCaptionPropertiesStatics {
        ccf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn ccf_add_ref(this: *mut CaptionsFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ccf_release(this: *mut CaptionsFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn ccf_get_iids(
    _this: *mut CaptionsFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IClosedCaptionPropertiesStatics], c, i)
}
unsafe extern "win64" fn ccf_get_rcn(_this: *mut CaptionsFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_CLOSED_CAPTIONS, out)
}
unsafe extern "win64" fn ccf_get_trust(_this: *mut CaptionsFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ccf_activate(_this: *mut CaptionsFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn ccs_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ccf_qi(CaptionsFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn ccs_add_ref(p: *mut c_void) -> u32 {
    ccf_add_ref(CaptionsFactoryObj::from_statics(p))
}
unsafe extern "win64" fn ccs_release(p: *mut c_void) -> u32 {
    ccf_release(CaptionsFactoryObj::from_statics(p))
}
unsafe extern "win64" fn ccs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    ccf_get_iids(CaptionsFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn ccs_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    ccf_get_rcn(CaptionsFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn ccs_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    ccf_get_trust(CaptionsFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn ccs_default_enum(_p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0); // Default
    S_OK
}
unsafe extern "win64" fn ccs_computed_font_color(_p: *mut c_void, out: *mut UiColor) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, UiColor { a: 255, r: 255, g: 255, b: 255 });
    S_OK
}
unsafe extern "win64" fn ccs_computed_bg_color(_p: *mut c_void, out: *mut UiColor) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, UiColor { a: 255, r: 0, g: 0, b: 0 });
    S_OK
}
unsafe extern "win64" fn ccs_computed_region_color(_p: *mut c_void, out: *mut UiColor) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, UiColor { a: 0, r: 0, g: 0, b: 0 });
    S_OK
}

fn cc_factory_vtbl() -> *const usize {
    register_vtable_once(&CC_FACTORY_VTBL, || {
        [
            ccf_qi as *const () as usize,
            ccf_add_ref as *const () as usize,
            ccf_release as *const () as usize,
            ccf_get_iids as *const () as usize,
            ccf_get_rcn as *const () as usize,
            ccf_get_trust as *const () as usize,
            ccf_activate as *const () as usize,
        ]
    })
}
fn cc_statics_vtbl() -> *const usize {
    register_vtable_once(&CC_STATICS_VTBL, || {
        let def = ccs_default_enum as *const () as usize;
        [
            ccs_qi as *const () as usize,
            ccs_add_ref as *const () as usize,
            ccs_release as *const () as usize,
            ccs_get_iids as *const () as usize,
            ccs_get_rcn as *const () as usize,
            ccs_get_trust as *const () as usize,
            def,                                           // FontColor
            ccs_computed_font_color as *const () as usize, // ComputedFontColor
            def,                                           // FontOpacity
            def,                                           // FontSize
            def,                                           // FontStyle
            def,                                           // FontEffect
            def,                                           // BackgroundColor
            ccs_computed_bg_color as *const () as usize,   // ComputedBackgroundColor
            def,                                           // BackgroundOpacity
            def,                                           // RegionColor
            ccs_computed_region_color as *const () as usize, // ComputedRegionColor
            def,                                           // RegionOpacity
        ]
    })
}

// ---------------------------------------------------------------------------
// `MediaTranscoder` (`IMediaTranscoder` + `IMediaTranscoder2`)
// ---------------------------------------------------------------------------

struct TranscoderState {
    trim_start: i64,
    trim_stop: i64,
    always_reencode: bool,
    hw_accel: bool,
    video_algo: i32,
    audio_effects: Vec<String>,
    video_effects: Vec<String>,
}

#[repr(C)]
struct MediaTranscoderObj {
    vtbl1: *const usize,
    vtbl2: *const usize,
    refs: AtomicU32,
    state: Mutex<TranscoderState>,
}

static MT_VTBL1: OnceLock<[usize; 21]> = OnceLock::new();
static MT_VTBL2: OnceLock<[usize; 9]> = OnceLock::new();
static MT_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl MediaTranscoderObj {
    unsafe fn from_v2(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl2);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn mt_qi(
    this: *mut MediaTranscoderObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IMediaTranscoder
    {
        mt_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IMediaTranscoder2 {
        mt_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl2) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn mt_add_ref(this: *mut MediaTranscoderObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn mt_release(this: *mut MediaTranscoderObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn mt_get_iids(
    _this: *mut MediaTranscoderObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IMediaTranscoder, IID_IMediaTranscoder2], c, i)
}
unsafe extern "win64" fn mt_get_rcn(_this: *mut MediaTranscoderObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_MEDIA_TRANSCODER, out)
}
unsafe extern "win64" fn mt_get_trust(_this: *mut MediaTranscoderObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn mt_put_trim_start(this: *mut MediaTranscoderObj, v: i64) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).trim_start = v;
    S_OK
}
unsafe extern "win64" fn mt_get_trim_start(this: *mut MediaTranscoderObj, out: *mut i64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).trim_start);
    S_OK
}
unsafe extern "win64" fn mt_put_trim_stop(this: *mut MediaTranscoderObj, v: i64) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).trim_stop = v;
    S_OK
}
unsafe extern "win64" fn mt_get_trim_stop(this: *mut MediaTranscoderObj, out: *mut i64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).trim_stop);
    S_OK
}
unsafe extern "win64" fn mt_put_reencode(this: *mut MediaTranscoderObj, v: u8) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).always_reencode = v != 0;
    S_OK
}
unsafe extern "win64" fn mt_get_reencode(this: *mut MediaTranscoderObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).always_reencode as u8);
    S_OK
}
unsafe extern "win64" fn mt_put_hw_accel(this: *mut MediaTranscoderObj, v: u8) -> HRESULT {
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).hw_accel = v != 0;
    S_OK
}
unsafe extern "win64" fn mt_get_hw_accel(this: *mut MediaTranscoderObj, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).hw_accel as u8);
    S_OK
}
unsafe extern "win64" fn mt_add_audio_fx(this: *mut MediaTranscoderObj, id: usize) -> HRESULT {
    let s = hstring_to_rust(id);
    if s.is_empty() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).audio_effects.push(s);
    S_OK
}
unsafe extern "win64" fn mt_add_audio_fx_cfg(
    this: *mut MediaTranscoderObj,
    id: usize,
    _req: u8,
    _cfg: *mut c_void,
) -> HRESULT {
    mt_add_audio_fx(this, id)
}
unsafe extern "win64" fn mt_add_video_fx(this: *mut MediaTranscoderObj, id: usize) -> HRESULT {
    let s = hstring_to_rust(id);
    if s.is_empty() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).video_effects.push(s);
    S_OK
}
unsafe extern "win64" fn mt_add_video_fx_cfg(
    this: *mut MediaTranscoderObj,
    id: usize,
    _req: u8,
    _cfg: *mut c_void,
) -> HRESULT {
    mt_add_video_fx(this, id)
}
unsafe extern "win64" fn mt_clear_fx(this: *mut MediaTranscoderObj) -> HRESULT {
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.audio_effects.clear();
    g.video_effects.clear();
    S_OK
}
unsafe extern "win64" fn mt_prepare_async(
    _this: *mut MediaTranscoderObj,
    _src: *mut c_void,
    _dst: *mut c_void,
    _prof: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn mt2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    mt_qi(MediaTranscoderObj::from_v2(p), riid, ppv)
}
unsafe extern "win64" fn mt2_add_ref(p: *mut c_void) -> u32 { mt_add_ref(MediaTranscoderObj::from_v2(p)) }
unsafe extern "win64" fn mt2_release(p: *mut c_void) -> u32 { mt_release(MediaTranscoderObj::from_v2(p)) }
unsafe extern "win64" fn mt2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    mt_get_iids(MediaTranscoderObj::from_v2(p), c, i)
}
unsafe extern "win64" fn mt2_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    mt_get_rcn(MediaTranscoderObj::from_v2(p), out)
}
unsafe extern "win64" fn mt2_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    mt_get_trust(MediaTranscoderObj::from_v2(p), out)
}
unsafe extern "win64" fn mt2_prepare_mss_async(
    _p: *mut c_void,
    _src: *mut c_void,
    _dst: *mut c_void,
    _prof: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn mt2_put_algo(p: *mut c_void, v: i32) -> HRESULT {
    (*MediaTranscoderObj::from_v2(p))
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .video_algo = v;
    S_OK
}
unsafe extern "win64" fn mt2_get_algo(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let v = (*MediaTranscoderObj::from_v2(p))
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .video_algo;
    std::ptr::write_unaligned(out, v);
    S_OK
}

fn mt_vtbl1() -> *const usize {
    register_vtable_once(&MT_VTBL1, || {
        [
            mt_qi as *const () as usize,
            mt_add_ref as *const () as usize,
            mt_release as *const () as usize,
            mt_get_iids as *const () as usize,
            mt_get_rcn as *const () as usize,
            mt_get_trust as *const () as usize,
            mt_put_trim_start as *const () as usize,
            mt_get_trim_start as *const () as usize,
            mt_put_trim_stop as *const () as usize,
            mt_get_trim_stop as *const () as usize,
            mt_put_reencode as *const () as usize,
            mt_get_reencode as *const () as usize,
            mt_put_hw_accel as *const () as usize,
            mt_get_hw_accel as *const () as usize,
            mt_add_audio_fx as *const () as usize,
            mt_add_audio_fx_cfg as *const () as usize,
            mt_add_video_fx as *const () as usize,
            mt_add_video_fx_cfg as *const () as usize,
            mt_clear_fx as *const () as usize,
            mt_prepare_async as *const () as usize,
            mt_prepare_async as *const () as usize,
        ]
    })
}
fn mt_vtbl2() -> *const usize {
    register_vtable_once(&MT_VTBL2, || {
        [
            mt2_qi as *const () as usize,
            mt2_add_ref as *const () as usize,
            mt2_release as *const () as usize,
            mt2_get_iids as *const () as usize,
            mt2_get_rcn as *const () as usize,
            mt2_get_trust as *const () as usize,
            mt2_prepare_mss_async as *const () as usize,
            mt2_put_algo as *const () as usize,
            mt2_get_algo as *const () as usize,
        ]
    })
}

#[repr(C)]
struct MediaTranscoderFactoryObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe extern "win64" fn mtf_qi(
    this: *mut MediaTranscoderFactoryObj,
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
        mtf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn mtf_add_ref(this: *mut MediaTranscoderFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn mtf_release(this: *mut MediaTranscoderFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn mtf_get_iids(
    _this: *mut MediaTranscoderFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory], c, i)
}
unsafe extern "win64" fn mtf_get_rcn(_this: *mut MediaTranscoderFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_MEDIA_TRANSCODER, out)
}
unsafe extern "win64" fn mtf_get_trust(_this: *mut MediaTranscoderFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn mtf_activate(
    _this: *mut MediaTranscoderFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(MediaTranscoderObj {
        vtbl1: mt_vtbl1(),
        vtbl2: mt_vtbl2(),
        refs: AtomicU32::new(1),
        state: Mutex::new(TranscoderState {
            trim_start: 0,
            trim_stop: 0,
            always_reencode: false,
            hw_accel: true,
            video_algo: 0,
            audio_effects: Vec::new(),
            video_effects: Vec::new(),
        }),
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

fn mt_factory_vtbl() -> *const usize {
    register_vtable_once(&MT_FACTORY_VTBL, || {
        [
            mtf_qi as *const () as usize,
            mtf_add_ref as *const () as usize,
            mtf_release as *const () as usize,
            mtf_get_iids as *const () as usize,
            mtf_get_rcn as *const () as usize,
            mtf_get_trust as *const () as usize,
            mtf_activate as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Internal activation dispatcher + DLL exports
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    match class_name {
        CLASS_CLOSED_CAPTIONS => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(CaptionsFactoryObj {
                vtbl_factory: cc_factory_vtbl(),
                vtbl_statics: cc_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = ccf_qi(obj, iid, out);
            ccf_release(obj);
            Some(hr)
        }
        CLASS_MEDIA_TRANSCODER => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(MediaTranscoderFactoryObj {
                vtbl: mt_factory_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = mtf_qi(obj, iid, out);
            mtf_release(obj);
            Some(hr)
        }
        _ => None,
    }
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
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn closed_caption_properties_and_media_transcoder() {
        unsafe {
            // ClosedCaptionProperties
            let cls = rust_to_hstring(CLASS_CLOSED_CAPTIONS).unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            let mut st: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IClosedCaptionPropertiesStatics, &mut st), S_OK);
            let mut fc: i32 = 99;
            assert_eq!(com_call_slot_raw(st, 6, &[(&mut fc as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(fc, 0);
            let mut color = UiColor { a: 0, r: 0, g: 0, b: 0 };
            assert_eq!(com_call_slot_raw(st, 7, &[(&mut color as *mut UiColor) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!((color.a, color.r, color.g, color.b), (255, 255, 255, 255));
            com_call_release(st);
            com_call_release(fac);
            let _ = WindowsDeleteString(cls);

            // MediaTranscoder activation + properties
            let mt_cls = rust_to_hstring(CLASS_MEDIA_TRANSCODER).unwrap();
            let mut mt_fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(mt_cls, &mut mt_fac), S_OK);
            let mut mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(mt_fac, 6, &[(&mut mt as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(mt, 6, &[12_345]).unwrap() as HRESULT, S_OK);
            let mut ts: i64 = 0;
            assert_eq!(com_call_slot_raw(mt, 7, &[(&mut ts as *mut i64) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(ts, 12_345);
            let mut mt2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(mt, &IID_IMediaTranscoder2, &mut mt2), S_OK);
            assert_eq!(com_call_slot_raw(mt2, 7, &[1]).unwrap() as HRESULT, S_OK);
            let mut algo: i32 = 0;
            assert_eq!(com_call_slot_raw(mt2, 8, &[(&mut algo as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(algo, 1);
            com_call_release(mt2);
            com_call_release(mt);
            com_call_release(mt_fac);
            let _ = WindowsDeleteString(mt_cls);
        }
    }
}
