// Ported from Wine 11.23 dlls/windows.media.devices/ (LGPL-2.1-or-later)
//! `windows.media.devices.dll`: WinRT `Windows.Media.Devices` runtime.
//!
//! Exposes `DllCanUnloadNow` (@1), `DllGetActivationFactory` (@2), and
//! `DllGetClassObject` (@3) for `Windows.Media.Devices.MediaDevice`
//! (`IMediaDeviceStatics`), returning real host audio render/capture device IDs
//! backed by `crate::audio::mmdevapi` and exact Windows AQS selectors.

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    write_hstring_out, write_iids_out, write_trust_level, EventTokenTable,
    CLASS_E_CLASSNOTAVAILABLE,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "DllCanUnloadNow"),
    (2, "DllGetActivationFactory"),
    (3, "DllGetClassObject"),
];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.media.devices.idl)
// ---------------------------------------------------------------------------

pub const IID_IDefaultAudioDeviceChangedEventArgs: Guid =
    guid("110f882f-1c05-4657-a18e-47c9b69f07ab");
pub const IID_IMediaDeviceStatics: Guid = guid("aa2d9a40-909f-4bba-bf8b-0c0d296f14f0");

const CLASS_MEDIA_DEVICE: &str = "Windows.Media.Devices.MediaDevice";

const AQS_AUDIO_CAPTURE: &str = "System.Devices.InterfaceClassGuid:=\"{2EEF81BE-33FA-4800-9670-1CD474972C3F}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";
const AQS_AUDIO_RENDER: &str = "System.Devices.InterfaceClassGuid:=\"{E6327CAD-DCEC-4949-AE8A-991E976A79D2}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";
const AQS_VIDEO_CAPTURE: &str = "System.Devices.InterfaceClassGuid:=\"{E5323777-F976-4F5B-9B55-B94699C46E44}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";

const DEVINTERFACE_AUDIO_RENDER_STR: &str = "{E6327CAD-DCEC-4949-AE8A-991E976A79D2}";
const DEVINTERFACE_AUDIO_CAPTURE_STR: &str = "{2EEF81BE-33FA-4800-9670-1CD474972C3F}";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(
            IID_IDefaultAudioDeviceChangedEventArgs,
            "IDefaultAudioDeviceChangedEventArgs",
        );
        name_iid(IID_IMediaDeviceStatics, "IMediaDeviceStatics");
    });
}

fn default_audio_device_id(capture: bool) -> String {
    let eps = if capture {
        crate::audio::mmdevapi::capture_endpoints()
    } else {
        crate::audio::mmdevapi::endpoints()
    };
    let iface = if capture {
        DEVINTERFACE_AUDIO_CAPTURE_STR
    } else {
        DEVINTERFACE_AUDIO_RENDER_STR
    };
    let chosen = eps
        .iter()
        .find(|e| e.info.is_default)
        .or_else(|| eps.first());
    if let Some(ep) = chosen {
        format!("\\\\?\\SWD#MMDEVAPI#{}#{iface}", ep.id)
    } else {
        String::new()
    }
}

// ---------------------------------------------------------------------------
// `MediaDevice` Activation Factory (`IActivationFactory` + `IMediaDeviceStatics`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct MediaDeviceFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
    capture_events: EventTokenTable,
    render_events: EventTokenTable,
}

static MD_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static MD_STATICS_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

impl MediaDeviceFactoryObj {
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn mdf_qi(
    this: *mut MediaDeviceFactoryObj,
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
        mdf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IMediaDeviceStatics {
        mdf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn mdf_add_ref(this: *mut MediaDeviceFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn mdf_release(this: *mut MediaDeviceFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn mdf_get_iids(
    _this: *mut MediaDeviceFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IMediaDeviceStatics], c, i)
}
unsafe extern "win64" fn mdf_get_rcn(_this: *mut MediaDeviceFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_MEDIA_DEVICE, out)
}
unsafe extern "win64" fn mdf_get_trust(_this: *mut MediaDeviceFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn mdf_activate(
    _this: *mut MediaDeviceFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn mds_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    mdf_qi(MediaDeviceFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn mds_add_ref(p: *mut c_void) -> u32 {
    mdf_add_ref(MediaDeviceFactoryObj::from_statics(p))
}
unsafe extern "win64" fn mds_release(p: *mut c_void) -> u32 {
    mdf_release(MediaDeviceFactoryObj::from_statics(p))
}
unsafe extern "win64" fn mds_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    mdf_get_iids(MediaDeviceFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn mds_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    mdf_get_rcn(MediaDeviceFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn mds_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    mdf_get_trust(MediaDeviceFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn mds_get_audio_capture_selector(_p: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out(AQS_AUDIO_CAPTURE, out)
}
unsafe extern "win64" fn mds_get_audio_render_selector(_p: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out(AQS_AUDIO_RENDER, out)
}
unsafe extern "win64" fn mds_get_video_capture_selector(_p: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out(AQS_VIDEO_CAPTURE, out)
}
unsafe extern "win64" fn mds_get_default_capture_id(
    _p: *mut c_void,
    _role: i32,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let id = default_audio_device_id(true);
    write_hstring_out(&id, out)
}
unsafe extern "win64" fn mds_get_default_render_id(
    _p: *mut c_void,
    _role: i32,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let id = default_audio_device_id(false);
    write_hstring_out(&id, out)
}
unsafe extern "win64" fn mds_add_capture_changed(
    p: *mut c_void,
    handler: *mut c_void,
    tok: *mut i64,
) -> HRESULT {
    (*MediaDeviceFactoryObj::from_statics(p)).capture_events.add(handler, tok)
}
unsafe extern "win64" fn mds_rem_capture_changed(p: *mut c_void, tok: i64) -> HRESULT {
    (*MediaDeviceFactoryObj::from_statics(p)).capture_events.remove(tok)
}
unsafe extern "win64" fn mds_add_render_changed(
    p: *mut c_void,
    handler: *mut c_void,
    tok: *mut i64,
) -> HRESULT {
    (*MediaDeviceFactoryObj::from_statics(p)).render_events.add(handler, tok)
}
unsafe extern "win64" fn mds_rem_render_changed(p: *mut c_void, tok: i64) -> HRESULT {
    (*MediaDeviceFactoryObj::from_statics(p)).render_events.remove(tok)
}

fn md_factory_vtbl() -> *const usize {
    register_vtable_once(&MD_FACTORY_VTBL, || {
        [
            mdf_qi as *const () as usize,
            mdf_add_ref as *const () as usize,
            mdf_release as *const () as usize,
            mdf_get_iids as *const () as usize,
            mdf_get_rcn as *const () as usize,
            mdf_get_trust as *const () as usize,
            mdf_activate as *const () as usize,
        ]
    })
}
fn md_statics_vtbl() -> *const usize {
    register_vtable_once(&MD_STATICS_VTBL, || {
        [
            mds_qi as *const () as usize,
            mds_add_ref as *const () as usize,
            mds_release as *const () as usize,
            mds_get_iids as *const () as usize,
            mds_get_rcn as *const () as usize,
            mds_get_trust as *const () as usize,
            mds_get_audio_capture_selector as *const () as usize,
            mds_get_audio_render_selector as *const () as usize,
            mds_get_video_capture_selector as *const () as usize,
            mds_get_default_capture_id as *const () as usize,
            mds_get_default_render_id as *const () as usize,
            mds_add_capture_changed as *const () as usize,
            mds_rem_capture_changed as *const () as usize,
            mds_add_render_changed as *const () as usize,
            mds_rem_render_changed as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Internal activation dispatcher + DLL exports (windows.media.devices.spec)
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    if class_name == CLASS_MEDIA_DEVICE {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(MediaDeviceFactoryObj {
            vtbl_factory: md_factory_vtbl(),
            vtbl_statics: md_statics_vtbl(),
            refs: AtomicU32::new(1),
            capture_events: EventTokenTable::new(),
            render_events: EventTokenTable::new(),
        }));
        let hr = mdf_qi(obj, iid, out);
        mdf_release(obj);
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
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn media_device_statics_selectors_and_default_ids() {
        unsafe {
            let cls = rust_to_hstring(CLASS_MEDIA_DEVICE).unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IMediaDeviceStatics, &mut statics), S_OK);

            // AudioCapture / AudioRender / VideoCapture selectors
            let mut cap_sel: usize = 0;
            let mut ren_sel: usize = 0;
            let mut vid_sel: usize = 0;
            assert_eq!(com_call_slot_raw(statics, 6, &[(&mut cap_sel as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(statics, 7, &[(&mut ren_sel as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(statics, 8, &[(&mut vid_sel as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            assert!(hstring_to_rust(cap_sel).contains("2EEF81BE-33FA-4800-9670-1CD474972C3F"));
            assert!(hstring_to_rust(ren_sel).contains("E6327CAD-DCEC-4949-AE8A-991E976A79D2"));
            assert!(hstring_to_rust(vid_sel).contains("E5323777-F976-4F5B-9B55-B94699C46E44"));
            let _ = WindowsDeleteString(cap_sel);
            let _ = WindowsDeleteString(ren_sel);
            let _ = WindowsDeleteString(vid_sel);

            // Default render/capture IDs
            let mut ren_id: usize = 0;
            let mut cap_id: usize = 0;
            assert_eq!(com_call_slot_raw(statics, 10, &[0, (&mut ren_id as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(statics, 9, &[0, (&mut cap_id as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            let ren_s = hstring_to_rust(ren_id);
            assert!(ren_s.starts_with("\\\\?\\SWD#MMDEVAPI#"));
            assert!(ren_s.ends_with(DEVINTERFACE_AUDIO_RENDER_STR));
            let _ = WindowsDeleteString(ren_id);
            let _ = WindowsDeleteString(cap_id);

            com_call_release(statics);
            com_call_release(fac);
            let _ = WindowsDeleteString(cls);
        }
    }
}
