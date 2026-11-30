// Ported from Wine 11.23 dlls/windows.devices.enumeration/ (LGPL-2.1-or-later)
//! `windows.devices.enumeration.dll`: WinRT `Windows.Devices.Enumeration` runtime.
//!
//! Exposes `DllGetActivationFactory`, `DllCanUnloadNow`, and `DllGetClassObject` for:
//! - `Windows.Devices.Enumeration.DeviceInformation`
//!   (`IDeviceInformationStatics`, `IDeviceInformationStatics2`, `IDeviceInformation`,
//!   `IDeviceWatcher`, `DeviceInformationCollection`)
//! - `Windows.Devices.Enumeration.DeviceAccessInformation`
//!   (`IDeviceAccessInformationStatics`, `IDeviceAccessInformation`)

pub(crate) mod rt;

use crate::com::{
    com_call_add_ref, com_call_release, guid, name_iid, read_guid, register_vtable_once,
    write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::types::*;
use rt::{
    create_completed_async_obj, create_obj_vector_view, create_property_map_view,
    format_guid_upper, invoke_delegate_2, write_hstring_out, write_iids_out, write_trust_level,
    EventTokenTable, VectorIids, CLASS_E_CLASSNOTAVAILABLE, E_ILLEGAL_STATE_CHANGE,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.devices.enumeration.idl)
// ---------------------------------------------------------------------------

pub const IID_IDeviceInformation: Guid = guid("aba0fb95-4398-489d-8e44-e6130927011f");
pub const IID_IDeviceInformationUpdate: Guid = guid("8f315305-d972-44b7-a37e-9e822c78213b");
pub const IID_IDeviceWatcher: Guid = guid("c9eab97d-8f6b-4f96-a9f4-abc814e22271");
pub const IID_IEnclosureLocation: Guid = guid("42340a27-5810-459c-aabb-c65e1f813ecf");
pub const IID_IDeviceInformationStatics: Guid = guid("c17f100e-3a46-4a78-8013-769dc9b97390");
pub const IID_IDeviceInformationStatics2: Guid = guid("493b4f34-a84f-45fd-9167-15d1cb1bd1f9");
pub const IID_IDeviceAccessInformation: Guid = guid("0baa9a73-6de5-4915-8ddd-9a0554a6f545");
pub const IID_IDeviceAccessInformationStatics: Guid =
    guid("574bd3d3-5f30-45cd-8a94-724fe5973084");

pub const IID_IVectorView_DeviceInformation: Guid = guid("e170688f-3495-5bf6-aab5-9cac17e0f10f");
pub const IID_IIterable_DeviceInformation: Guid = guid("dd9f8a5d-ec98-5f4b-a3ea-9c8b5ad53c4b");
pub const IID_IIterator_DeviceInformation: Guid = guid("6f85d843-e8ab-5b46-85d7-327c58d18712");
pub const IID_IAsyncOperation_DeviceInformation: Guid =
    guid("07faa053-eb2f-5cba-b25b-d9d57be6715f");
pub const IID_IAsyncOperation_DeviceInformationCollection: Guid =
    guid("45180254-082e-5274-b2e7-ac0517f44d07");

const CLASS_DEVICE_INFORMATION: &str = "Windows.Devices.Enumeration.DeviceInformation";
const CLASS_DEVICE_ACCESS_INFORMATION: &str =
    "Windows.Devices.Enumeration.DeviceAccessInformation";

// DeviceClass enum
const DEVICE_CLASS_ALL: i32 = 0;
const DEVICE_CLASS_AUDIO_CAPTURE: i32 = 1;
const DEVICE_CLASS_AUDIO_RENDER: i32 = 2;
const DEVICE_CLASS_PORTABLE_STORAGE: i32 = 3;
const DEVICE_CLASS_VIDEO_CAPTURE: i32 = 4;
const DEVICE_CLASS_IMAGE_SCANNER: i32 = 5;
const DEVICE_CLASS_LOCATION: i32 = 6;

// DeviceWatcherStatus enum
const WATCHER_STATUS_CREATED: i32 = 0;
const WATCHER_STATUS_STARTED: i32 = 1;
const WATCHER_STATUS_ENUMERATION_COMPLETED: i32 = 2;
const WATCHER_STATUS_STOPPING: i32 = 3;
const WATCHER_STATUS_STOPPED: i32 = 4;

// DeviceAccessStatus enum
const DEVICE_ACCESS_ALLOWED: i32 = 1;

const AQS_AUDIO_CAPTURE: &str = "System.Devices.InterfaceClassGuid:=\"{2EEF81BE-33FA-4800-9670-1CD474972C3F}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";
const AQS_AUDIO_RENDER: &str = "System.Devices.InterfaceClassGuid:=\"{E6327CAD-DCEC-4949-AE8A-991E976A79D2}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";
const AQS_PORTABLE_STORAGE: &str = "System.Devices.InterfaceClassGuid:=\"{6AC27878-A6FA-4155-BA85-F98F491D4F33}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";
const AQS_VIDEO_CAPTURE: &str = "System.Devices.InterfaceClassGuid:=\"{E5323777-F976-4F5B-9B55-B94699C46E44}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";
const AQS_IMAGE_SCANNER: &str = "System.Devices.InterfaceClassGuid:=\"{6BDD1FC6-810F-11D0-BEC7-08002BE2092F}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";
const AQS_LOCATION: &str = "System.Devices.InterfaceClassGuid:=\"{BFA794E4-F964-4FDB-90F6-51056BFE4B44}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IDeviceInformation, "IDeviceInformation");
        name_iid(IID_IDeviceInformationUpdate, "IDeviceInformationUpdate");
        name_iid(IID_IDeviceWatcher, "IDeviceWatcher");
        name_iid(IID_IEnclosureLocation, "IEnclosureLocation");
        name_iid(IID_IDeviceInformationStatics, "IDeviceInformationStatics");
        name_iid(IID_IDeviceInformationStatics2, "IDeviceInformationStatics2");
        name_iid(IID_IDeviceAccessInformation, "IDeviceAccessInformation");
        name_iid(
            IID_IDeviceAccessInformationStatics,
            "IDeviceAccessInformationStatics",
        );
    });
}

pub(crate) fn aqs_filter_for_device_class(device_class: i32) -> Result<&'static str, HRESULT> {
    match device_class {
        DEVICE_CLASS_ALL => Ok(""),
        DEVICE_CLASS_AUDIO_CAPTURE => Ok(AQS_AUDIO_CAPTURE),
        DEVICE_CLASS_AUDIO_RENDER => Ok(AQS_AUDIO_RENDER),
        DEVICE_CLASS_PORTABLE_STORAGE => Ok(AQS_PORTABLE_STORAGE),
        DEVICE_CLASS_VIDEO_CAPTURE => Ok(AQS_VIDEO_CAPTURE),
        DEVICE_CLASS_IMAGE_SCANNER => Ok(AQS_IMAGE_SCANNER),
        DEVICE_CLASS_LOCATION => Ok(AQS_LOCATION),
        _ => Err(E_INVALIDARG),
    }
}

// ---------------------------------------------------------------------------
// `IDeviceInformation` implementation
// ---------------------------------------------------------------------------

struct DeviceInfoData {
    id: String,
    name: String,
    is_enabled: bool,
    is_default: bool,
}

#[repr(C)]
struct DeviceInfoObj {
    vtbl: *const usize,
    refs: AtomicU32,
    data: Mutex<DeviceInfoData>,
}

static DEVICE_INFO_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

unsafe extern "win64" fn dev_info_qi(
    this: *mut DeviceInfoObj,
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
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IDeviceInformation
    {
        dev_info_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn dev_info_add_ref(this: *mut DeviceInfoObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn dev_info_release(this: *mut DeviceInfoObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn dev_info_get_iids(
    _this: *mut DeviceInfoObj,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IDeviceInformation], count, iids)
}
unsafe extern "win64" fn dev_info_get_rcn(_this: *mut DeviceInfoObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_DEVICE_INFORMATION, out)
}
unsafe extern "win64" fn dev_info_get_trust(_this: *mut DeviceInfoObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn dev_info_get_id(this: *mut DeviceInfoObj, out: *mut usize) -> HRESULT {
    let s = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).id.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn dev_info_get_name(this: *mut DeviceInfoObj, out: *mut usize) -> HRESULT {
    let s = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).name.clone();
    write_hstring_out(&s, out)
}
unsafe extern "win64" fn dev_info_get_is_enabled(this: *mut DeviceInfoObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).is_enabled;
    std::ptr::write_unaligned(out, v as u8);
    S_OK
}
unsafe extern "win64" fn dev_info_get_is_default(this: *mut DeviceInfoObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).is_default;
    std::ptr::write_unaligned(out, v as u8);
    S_OK
}
unsafe extern "win64" fn dev_info_get_enclosure(
    _this: *mut DeviceInfoObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    S_OK
}
unsafe extern "win64" fn dev_info_get_properties(
    _this: *mut DeviceInfoObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_property_map_view(Vec::new()));
    S_OK
}
unsafe extern "win64" fn dev_info_update(
    _this: *mut DeviceInfoObj,
    update: *mut c_void,
) -> HRESULT {
    if update.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn dev_info_get_thumbnail_async(
    _this: *mut DeviceInfoObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn dev_info_get_glyph_thumbnail_async(
    _this: *mut DeviceInfoObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

fn device_info_vtbl() -> *const usize {
    register_vtable_once(&DEVICE_INFO_VTBL, || {
        [
            dev_info_qi as *const () as usize,
            dev_info_add_ref as *const () as usize,
            dev_info_release as *const () as usize,
            dev_info_get_iids as *const () as usize,
            dev_info_get_rcn as *const () as usize,
            dev_info_get_trust as *const () as usize,
            dev_info_get_id as *const () as usize,
            dev_info_get_name as *const () as usize,
            dev_info_get_is_enabled as *const () as usize,
            dev_info_get_is_default as *const () as usize,
            dev_info_get_enclosure as *const () as usize,
            dev_info_get_properties as *const () as usize,
            dev_info_update as *const () as usize,
            dev_info_get_thumbnail_async as *const () as usize,
            dev_info_get_glyph_thumbnail_async as *const () as usize,
        ]
    })
}

pub(crate) fn create_device_information(
    id: String,
    name: String,
    is_enabled: bool,
    is_default: bool,
) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(DeviceInfoObj {
        vtbl: device_info_vtbl(),
        refs: AtomicU32::new(1),
        data: Mutex::new(DeviceInfoData { id, name, is_enabled, is_default }),
    })) as *mut c_void
}

/// Enumerate real host devices matching a `DeviceClass` or AQS filter string.
fn enumerate_devices_for_filter(filter: &str) -> Vec<*mut c_void> {
    let lower = filter.to_ascii_lowercase();
    let include_render = lower.is_empty()
        || lower.contains("e6327cad-dcec-4949-ae8a-991e976a79d2");
    let include_capture = lower.is_empty()
        || lower.contains("2eef81be-33fa-4800-9670-1cd474972c3f");
    let mut items = Vec::new();
    if include_render {
        for ep in crate::audio::mmdevapi::endpoints() {
            let dev_id = format!(
                "\\\\?\\SWD#MMDEVAPI#{}#{{E6327CAD-DCEC-4949-AE8A-991E976A79D2}}",
                ep.id
            );
            items.push(create_device_information(
                dev_id,
                ep.info.name.clone(),
                true,
                ep.info.is_default,
            ));
        }
    }
    if include_capture {
        for ep in crate::audio::mmdevapi::capture_endpoints() {
            let dev_id = format!(
                "\\\\?\\SWD#MMDEVAPI#{}#{{2EEF81BE-33FA-4800-9670-1CD474972C3F}}",
                ep.id
            );
            items.push(create_device_information(
                dev_id,
                ep.info.name.clone(),
                true,
                ep.info.is_default,
            ));
        }
    }
    items
}

fn device_collection_iids() -> VectorIids {
    VectorIids {
        view: IID_IVectorView_DeviceInformation,
        iterable: IID_IIterable_DeviceInformation,
        iterator: IID_IIterator_DeviceInformation,
        class_name: "Windows.Devices.Enumeration.DeviceInformationCollection",
    }
}

// ---------------------------------------------------------------------------
// `IDeviceWatcher` implementation
// ---------------------------------------------------------------------------

#[repr(C)]
struct DeviceWatcherObj {
    vtbl: *const usize,
    refs: AtomicU32,
    filter: String,
    status: AtomicI32,
    added: EventTokenTable,
    updated: EventTokenTable,
    removed: EventTokenTable,
    enum_completed: EventTokenTable,
    stopped: EventTokenTable,
}

static DEVICE_WATCHER_VTBL: OnceLock<[usize; 19]> = OnceLock::new();

unsafe extern "win64" fn watcher_qi(
    this: *mut DeviceWatcherObj,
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
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IDeviceWatcher
    {
        watcher_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn watcher_add_ref(this: *mut DeviceWatcherObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn watcher_release(this: *mut DeviceWatcherObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn watcher_get_iids(
    _this: *mut DeviceWatcherObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IDeviceWatcher], c, i)
}
unsafe extern "win64" fn watcher_get_rcn(_this: *mut DeviceWatcherObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Devices.Enumeration.DeviceWatcher", out)
}
unsafe extern "win64" fn watcher_get_trust(_this: *mut DeviceWatcherObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn watcher_add_added(
    this: *mut DeviceWatcherObj,
    h: *mut c_void,
    tok: *mut i64,
) -> HRESULT {
    (*this).added.add(h, tok)
}
unsafe extern "win64" fn watcher_remove_added(this: *mut DeviceWatcherObj, tok: i64) -> HRESULT {
    (*this).added.remove(tok)
}
unsafe extern "win64" fn watcher_add_updated(
    this: *mut DeviceWatcherObj,
    h: *mut c_void,
    tok: *mut i64,
) -> HRESULT {
    (*this).updated.add(h, tok)
}
unsafe extern "win64" fn watcher_remove_updated(this: *mut DeviceWatcherObj, tok: i64) -> HRESULT {
    (*this).updated.remove(tok)
}
unsafe extern "win64" fn watcher_add_removed(
    this: *mut DeviceWatcherObj,
    h: *mut c_void,
    tok: *mut i64,
) -> HRESULT {
    (*this).removed.add(h, tok)
}
unsafe extern "win64" fn watcher_remove_removed(this: *mut DeviceWatcherObj, tok: i64) -> HRESULT {
    (*this).removed.remove(tok)
}
unsafe extern "win64" fn watcher_add_enum_completed(
    this: *mut DeviceWatcherObj,
    h: *mut c_void,
    tok: *mut i64,
) -> HRESULT {
    (*this).enum_completed.add(h, tok)
}
unsafe extern "win64" fn watcher_remove_enum_completed(
    this: *mut DeviceWatcherObj,
    tok: i64,
) -> HRESULT {
    (*this).enum_completed.remove(tok)
}
unsafe extern "win64" fn watcher_add_stopped(
    this: *mut DeviceWatcherObj,
    h: *mut c_void,
    tok: *mut i64,
) -> HRESULT {
    (*this).stopped.add(h, tok)
}
unsafe extern "win64" fn watcher_remove_stopped(this: *mut DeviceWatcherObj, tok: i64) -> HRESULT {
    (*this).stopped.remove(tok)
}
unsafe extern "win64" fn watcher_get_status(
    this: *mut DeviceWatcherObj,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*this).status.load(Ordering::Acquire));
    S_OK
}
unsafe extern "win64" fn watcher_start(this: *mut DeviceWatcherObj) -> HRESULT {
    let filter = &(*this).filter;
    if !filter.is_empty() && filter.trim().is_empty() {
        return E_INVALIDARG;
    }
    let cur = (*this).status.load(Ordering::Acquire);
    if cur != WATCHER_STATUS_CREATED && cur != WATCHER_STATUS_STOPPED {
        return E_ILLEGAL_STATE_CHANGE;
    }
    (*this).status.store(WATCHER_STATUS_STARTED, Ordering::Release);

    // Fire Added for matching devices, then transition to EnumerationCompleted and fire handlers.
    watcher_add_ref(this);
    let added_handlers = (*this).added.snapshot_addref();
    if !added_handlers.is_empty() {
        let devs = enumerate_devices_for_filter(&(*this).filter);
        for dev in devs {
            for &h in &added_handlers {
                let _ = invoke_delegate_2(h, this as u64, dev as u64);
            }
            com_call_release(dev);
        }
        for h in added_handlers {
            com_call_release(h);
        }
    }
    (*this)
        .status
        .store(WATCHER_STATUS_ENUMERATION_COMPLETED, Ordering::Release);
    let completed_handlers = (*this).enum_completed.snapshot_addref();
    for h in completed_handlers {
        let _ = invoke_delegate_2(h, this as u64, 0);
        com_call_release(h);
    }
    watcher_release(this);
    S_OK
}
unsafe extern "win64" fn watcher_stop(this: *mut DeviceWatcherObj) -> HRESULT {
    let cur = (*this).status.load(Ordering::Acquire);
    if cur != WATCHER_STATUS_STARTED && cur != WATCHER_STATUS_ENUMERATION_COMPLETED {
        return E_ILLEGAL_STATE_CHANGE;
    }
    (*this).status.store(WATCHER_STATUS_STOPPING, Ordering::Release);
    (*this).status.store(WATCHER_STATUS_STOPPED, Ordering::Release);

    watcher_add_ref(this);
    let stopped_handlers = (*this).stopped.snapshot_addref();
    for h in stopped_handlers {
        let _ = invoke_delegate_2(h, this as u64, 0);
        com_call_release(h);
    }
    watcher_release(this);
    S_OK
}

fn device_watcher_vtbl() -> *const usize {
    register_vtable_once(&DEVICE_WATCHER_VTBL, || {
        [
            watcher_qi as *const () as usize,
            watcher_add_ref as *const () as usize,
            watcher_release as *const () as usize,
            watcher_get_iids as *const () as usize,
            watcher_get_rcn as *const () as usize,
            watcher_get_trust as *const () as usize,
            watcher_add_added as *const () as usize,
            watcher_remove_added as *const () as usize,
            watcher_add_updated as *const () as usize,
            watcher_remove_updated as *const () as usize,
            watcher_add_removed as *const () as usize,
            watcher_remove_removed as *const () as usize,
            watcher_add_enum_completed as *const () as usize,
            watcher_remove_enum_completed as *const () as usize,
            watcher_add_stopped as *const () as usize,
            watcher_remove_stopped as *const () as usize,
            watcher_get_status as *const () as usize,
            watcher_start as *const () as usize,
            watcher_stop as *const () as usize,
        ]
    })
}

fn create_device_watcher(filter: String) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(DeviceWatcherObj {
        vtbl: device_watcher_vtbl(),
        refs: AtomicU32::new(1),
        filter,
        status: AtomicI32::new(WATCHER_STATUS_CREATED),
        added: EventTokenTable::new(),
        updated: EventTokenTable::new(),
        removed: EventTokenTable::new(),
        enum_completed: EventTokenTable::new(),
        stopped: EventTokenTable::new(),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `DeviceInformation` Activation Factory (`IActivationFactory` + `Statics` + `Statics2`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct DeviceInfoFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    vtbl_statics2: *const usize,
    refs: AtomicU32,
}

static DEVINFO_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static DEVINFO_STATICS_VTBL: OnceLock<[usize; 16]> = OnceLock::new();
static DEVINFO_STATICS2_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

impl DeviceInfoFactoryObj {
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics);
        (p as *mut u8).sub(off) as *mut Self
    }
    unsafe fn from_statics2(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics2);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn dif_qi(
    this: *mut DeviceInfoFactoryObj,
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
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        dif_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDeviceInformationStatics {
        dif_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else if iid == IID_IDeviceInformationStatics2 {
        dif_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).vtbl_statics2) as *mut c_void,
        );
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn dif_add_ref(this: *mut DeviceInfoFactoryObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn dif_release(this: *mut DeviceInfoFactoryObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn dif_get_iids(
    _this: *mut DeviceInfoFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(
        &[
            IID_IActivationFactory,
            IID_IDeviceInformationStatics,
            IID_IDeviceInformationStatics2,
        ],
        c,
        i,
    )
}
unsafe extern "win64" fn dif_get_rcn(_this: *mut DeviceInfoFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_DEVICE_INFORMATION, out)
}
unsafe extern "win64" fn dif_get_trust(_this: *mut DeviceInfoFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn dif_activate(
    _this: *mut DeviceInfoFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn dis_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    dif_qi(DeviceInfoFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn dis_add_ref(p: *mut c_void) -> u32 {
    dif_add_ref(DeviceInfoFactoryObj::from_statics(p))
}
unsafe extern "win64" fn dis_release(p: *mut c_void) -> u32 {
    dif_release(DeviceInfoFactoryObj::from_statics(p))
}
unsafe extern "win64" fn dis_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    dif_get_iids(DeviceInfoFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn dis_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    dif_get_rcn(DeviceInfoFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn dis_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    dif_get_trust(DeviceInfoFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn dis_create_from_id_async(
    _p: *mut c_void,
    id: usize,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    let id_str = hstring_to_rust(id);
    if id_str.is_empty() {
        return E_INVALIDARG;
    }
    let dev = create_device_information(id_str.clone(), id_str, true, false);
    let op = create_completed_async_obj(
        IID_IAsyncOperation_DeviceInformation,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Enumeration.DeviceInformation>",
        dev,
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}
unsafe extern "win64" fn dis_create_from_id_props_async(
    p: *mut c_void,
    id: usize,
    _props: *mut c_void,
    op_out: *mut *mut c_void,
) -> HRESULT {
    dis_create_from_id_async(p, id, op_out)
}
unsafe extern "win64" fn dis_find_all_async(
    _p: *mut c_void,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    let items = enumerate_devices_for_filter("");
    let view = create_obj_vector_view(device_collection_iids(), items);
    let op = create_completed_async_obj(
        IID_IAsyncOperation_DeviceInformationCollection,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Enumeration.DeviceInformationCollection>",
        view,
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}
unsafe extern "win64" fn dis_find_all_class_async(
    _p: *mut c_void,
    device_class: i32,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    write_null_out(op_out);
    let filter = match aqs_filter_for_device_class(device_class) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let items = enumerate_devices_for_filter(filter);
    let view = create_obj_vector_view(device_collection_iids(), items);
    let op = create_completed_async_obj(
        IID_IAsyncOperation_DeviceInformationCollection,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Enumeration.DeviceInformationCollection>",
        view,
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}
unsafe extern "win64" fn dis_find_all_aqs_async(
    _p: *mut c_void,
    filter: usize,
    op_out: *mut *mut c_void,
) -> HRESULT {
    if op_out.is_null() {
        return E_POINTER;
    }
    let filter_s = hstring_to_rust(filter);
    let items = enumerate_devices_for_filter(&filter_s);
    let view = create_obj_vector_view(device_collection_iids(), items);
    let op = create_completed_async_obj(
        IID_IAsyncOperation_DeviceInformationCollection,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Enumeration.DeviceInformationCollection>",
        view,
    );
    std::ptr::write_unaligned(op_out, op);
    S_OK
}
unsafe extern "win64" fn dis_find_all_aqs_props_async(
    p: *mut c_void,
    filter: usize,
    _props: *mut c_void,
    op_out: *mut *mut c_void,
) -> HRESULT {
    dis_find_all_aqs_async(p, filter, op_out)
}
unsafe extern "win64" fn dis_create_watcher(
    _p: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_device_watcher(String::new()));
    S_OK
}
unsafe extern "win64" fn dis_create_watcher_class(
    _p: *mut c_void,
    device_class: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let filter = match aqs_filter_for_device_class(device_class) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    std::ptr::write_unaligned(out, create_device_watcher(filter.to_string()));
    S_OK
}
unsafe extern "win64" fn dis_create_watcher_aqs(
    _p: *mut c_void,
    filter: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_device_watcher(hstring_to_rust(filter)));
    S_OK
}
unsafe extern "win64" fn dis_create_watcher_aqs_props(
    p: *mut c_void,
    filter: usize,
    _props: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    dis_create_watcher_aqs(p, filter, out)
}

unsafe extern "win64" fn dis2_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    dif_qi(DeviceInfoFactoryObj::from_statics2(p), riid, ppv)
}
unsafe extern "win64" fn dis2_add_ref(p: *mut c_void) -> u32 {
    dif_add_ref(DeviceInfoFactoryObj::from_statics2(p))
}
unsafe extern "win64" fn dis2_release(p: *mut c_void) -> u32 {
    dif_release(DeviceInfoFactoryObj::from_statics2(p))
}
unsafe extern "win64" fn dis2_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    dif_get_iids(DeviceInfoFactoryObj::from_statics2(p), c, i)
}
unsafe extern "win64" fn dis2_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    dif_get_rcn(DeviceInfoFactoryObj::from_statics2(p), out)
}
unsafe extern "win64" fn dis2_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    dif_get_trust(DeviceInfoFactoryObj::from_statics2(p), out)
}
unsafe extern "win64" fn dis2_get_aqs_filter(
    _p: *mut c_void,
    device_class: i32,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    match aqs_filter_for_device_class(device_class) {
        Ok(s) => write_hstring_out(s, out),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn dis2_create_from_id_kind_async(
    p: *mut c_void,
    id: usize,
    _props: *mut c_void,
    _kind: i32,
    op_out: *mut *mut c_void,
) -> HRESULT {
    dis_create_from_id_async(p, id, op_out)
}
unsafe extern "win64" fn dis2_find_all_kind_async(
    p: *mut c_void,
    filter: usize,
    _props: *mut c_void,
    _kind: i32,
    op_out: *mut *mut c_void,
) -> HRESULT {
    dis_find_all_aqs_async(p, filter, op_out)
}
unsafe extern "win64" fn dis2_create_watcher_kind(
    p: *mut c_void,
    filter: usize,
    _props: *mut c_void,
    _kind: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    dis_create_watcher_aqs(p, filter, out)
}

fn devinfo_factory_vtbl() -> *const usize {
    register_vtable_once(&DEVINFO_FACTORY_VTBL, || {
        [
            dif_qi as *const () as usize,
            dif_add_ref as *const () as usize,
            dif_release as *const () as usize,
            dif_get_iids as *const () as usize,
            dif_get_rcn as *const () as usize,
            dif_get_trust as *const () as usize,
            dif_activate as *const () as usize,
        ]
    })
}
fn devinfo_statics_vtbl() -> *const usize {
    register_vtable_once(&DEVINFO_STATICS_VTBL, || {
        [
            dis_qi as *const () as usize,
            dis_add_ref as *const () as usize,
            dis_release as *const () as usize,
            dis_get_iids as *const () as usize,
            dis_get_rcn as *const () as usize,
            dis_get_trust as *const () as usize,
            dis_create_from_id_async as *const () as usize,
            dis_create_from_id_props_async as *const () as usize,
            dis_find_all_async as *const () as usize,
            dis_find_all_class_async as *const () as usize,
            dis_find_all_aqs_async as *const () as usize,
            dis_find_all_aqs_props_async as *const () as usize,
            dis_create_watcher as *const () as usize,
            dis_create_watcher_class as *const () as usize,
            dis_create_watcher_aqs as *const () as usize,
            dis_create_watcher_aqs_props as *const () as usize,
        ]
    })
}
fn devinfo_statics2_vtbl() -> *const usize {
    register_vtable_once(&DEVINFO_STATICS2_VTBL, || {
        [
            dis2_qi as *const () as usize,
            dis2_add_ref as *const () as usize,
            dis2_release as *const () as usize,
            dis2_get_iids as *const () as usize,
            dis2_get_rcn as *const () as usize,
            dis2_get_trust as *const () as usize,
            dis2_get_aqs_filter as *const () as usize,
            dis2_create_from_id_kind_async as *const () as usize,
            dis2_find_all_kind_async as *const () as usize,
            dis2_create_watcher_kind as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// `DeviceAccessInformation` (`IDeviceAccessInformationStatics` + `IDeviceAccessInformation`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct DeviceAccessObj {
    vtbl: *const usize,
    refs: AtomicU32,
    _target_id: String,
    events: EventTokenTable,
}

static DEVACCESS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

unsafe extern "win64" fn da_qi(
    this: *mut DeviceAccessObj,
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
        || iid == IID_IDeviceAccessInformation
    {
        da_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn da_add_ref(this: *mut DeviceAccessObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn da_release(this: *mut DeviceAccessObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn da_get_iids(
    _this: *mut DeviceAccessObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IDeviceAccessInformation], c, i)
}
unsafe extern "win64" fn da_get_rcn(_this: *mut DeviceAccessObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_DEVICE_ACCESS_INFORMATION, out)
}
unsafe extern "win64" fn da_get_trust(_this: *mut DeviceAccessObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn da_add_changed(
    this: *mut DeviceAccessObj,
    h: *mut c_void,
    tok: *mut i64,
) -> HRESULT {
    (*this).events.add(h, tok)
}
unsafe extern "win64" fn da_remove_changed(this: *mut DeviceAccessObj, tok: i64) -> HRESULT {
    (*this).events.remove(tok)
}
unsafe extern "win64" fn da_current_status(
    _this: *mut DeviceAccessObj,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, DEVICE_ACCESS_ALLOWED);
    S_OK
}

fn devaccess_vtbl() -> *const usize {
    register_vtable_once(&DEVACCESS_VTBL, || {
        [
            da_qi as *const () as usize,
            da_add_ref as *const () as usize,
            da_release as *const () as usize,
            da_get_iids as *const () as usize,
            da_get_rcn as *const () as usize,
            da_get_trust as *const () as usize,
            da_add_changed as *const () as usize,
            da_remove_changed as *const () as usize,
            da_current_status as *const () as usize,
        ]
    })
}

fn create_device_access(target_id: String) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(DeviceAccessObj {
        vtbl: devaccess_vtbl(),
        refs: AtomicU32::new(1),
        _target_id: target_id,
        events: EventTokenTable::new(),
    })) as *mut c_void
}

#[repr(C)]
struct DeviceAccessFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static DEVACCESS_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static DEVACCESS_STATICS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

impl DeviceAccessFactoryObj {
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn daf_qi(
    this: *mut DeviceAccessFactoryObj,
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
        daf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDeviceAccessInformationStatics {
        daf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn daf_add_ref(this: *mut DeviceAccessFactoryObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn daf_release(this: *mut DeviceAccessFactoryObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn daf_get_iids(
    _this: *mut DeviceAccessFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IDeviceAccessInformationStatics], c, i)
}
unsafe extern "win64" fn daf_get_rcn(_this: *mut DeviceAccessFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_DEVICE_ACCESS_INFORMATION, out)
}
unsafe extern "win64" fn daf_get_trust(_this: *mut DeviceAccessFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn daf_activate(
    _this: *mut DeviceAccessFactoryObj,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn das_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    daf_qi(DeviceAccessFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn das_add_ref(p: *mut c_void) -> u32 {
    daf_add_ref(DeviceAccessFactoryObj::from_statics(p))
}
unsafe extern "win64" fn das_release(p: *mut c_void) -> u32 {
    daf_release(DeviceAccessFactoryObj::from_statics(p))
}
unsafe extern "win64" fn das_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    daf_get_iids(DeviceAccessFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn das_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    daf_get_rcn(DeviceAccessFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn das_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    daf_get_trust(DeviceAccessFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn das_create_from_id(
    _p: *mut c_void,
    device_id: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let s = hstring_to_rust(device_id);
    if s.is_empty() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, create_device_access(s));
    S_OK
}
/// Win64 passes 16-byte `GUID` by hidden pointer (`*const Guid`).
unsafe extern "win64" fn das_create_from_class_id(
    _p: *mut c_void,
    device_class_id: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(g) = read_guid(device_class_id) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, create_device_access(format_guid_upper(&g)));
    S_OK
}
unsafe extern "win64" fn das_create_from_class(
    _p: *mut c_void,
    device_class: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let filter = match aqs_filter_for_device_class(device_class) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    std::ptr::write_unaligned(out, create_device_access(filter.to_string()));
    S_OK
}

fn devaccess_factory_vtbl() -> *const usize {
    register_vtable_once(&DEVACCESS_FACTORY_VTBL, || {
        [
            daf_qi as *const () as usize,
            daf_add_ref as *const () as usize,
            daf_release as *const () as usize,
            daf_get_iids as *const () as usize,
            daf_get_rcn as *const () as usize,
            daf_get_trust as *const () as usize,
            daf_activate as *const () as usize,
        ]
    })
}
fn devaccess_statics_vtbl() -> *const usize {
    register_vtable_once(&DEVACCESS_STATICS_VTBL, || {
        [
            das_qi as *const () as usize,
            das_add_ref as *const () as usize,
            das_release as *const () as usize,
            das_get_iids as *const () as usize,
            das_get_rcn as *const () as usize,
            das_get_trust as *const () as usize,
            das_create_from_id as *const () as usize,
            das_create_from_class_id as *const () as usize,
            das_create_from_class as *const () as usize,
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
        CLASS_DEVICE_INFORMATION => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(DeviceInfoFactoryObj {
                vtbl_factory: devinfo_factory_vtbl(),
                vtbl_statics: devinfo_statics_vtbl(),
                vtbl_statics2: devinfo_statics2_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = dif_qi(obj, iid, out);
            dif_release(obj);
            Some(hr)
        }
        CLASS_DEVICE_ACCESS_INFORMATION => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(DeviceAccessFactoryObj {
                vtbl_factory: devaccess_factory_vtbl(),
                vtbl_statics: devaccess_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = daf_qi(obj, iid, out);
            daf_release(obj);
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

// Keep unused import lint quiet if `com_call_add_ref` isn't directly called here.
const _: unsafe fn(*mut c_void) -> u32 = com_call_add_ref;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_slot_raw};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn device_information_aqs_filter_find_all_and_watcher() {
        unsafe {
            let cls = rust_to_hstring(CLASS_DEVICE_INFORMATION).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            assert!(!factory.is_null());

            // QI IDeviceInformationStatics2 -> GetAqsFilterFromDeviceClass
            let mut statics2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IDeviceInformationStatics2, &mut statics2), S_OK);
            let mut aqs: usize = 0;
            assert_eq!(
                com_call_slot_raw(statics2, 6, &[DEVICE_CLASS_AUDIO_RENDER as u64, (&mut aqs as *mut usize) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert!(hstring_to_rust(aqs).contains("E6327CAD-DCEC-4949-AE8A-991E976A79D2"));
            let _ = WindowsDeleteString(aqs);
            assert_eq!(
                com_call_slot_raw(statics2, 6, &[999, (&mut aqs as *mut usize) as u64]).unwrap() as HRESULT,
                E_INVALIDARG
            );

            // QI IDeviceInformationStatics -> FindAllAsyncDeviceClass + CreateWatcher
            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IDeviceInformationStatics, &mut statics), S_OK);

            let mut op: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(statics, 9, &[DEVICE_CLASS_AUDIO_RENDER as u64, (&mut op as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert!(!op.is_null());
            let mut col: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(op, 8, &[(&mut col as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert!(!col.is_null());
            let mut size: u32 = 0;
            assert_eq!(
                com_call_slot_raw(col, 7, &[(&mut size as *mut u32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            com_call_release(col);
            com_call_release(op);

            // DeviceWatcher lifecycle: Created -> Start -> EnumerationCompleted -> Stop -> Stopped
            let mut watcher: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(statics, 12, &[(&mut watcher as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut status: i32 = -1;
            assert_eq!(
                com_call_slot_raw(watcher, 16, &[(&mut status as *mut i32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(status, WATCHER_STATUS_CREATED);
            assert_eq!(com_call_slot_raw(watcher, 17, &[]).unwrap() as HRESULT, S_OK);
            assert_eq!(
                com_call_slot_raw(watcher, 16, &[(&mut status as *mut i32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(status, WATCHER_STATUS_ENUMERATION_COMPLETED);
            // Second Start fails with E_ILLEGAL_STATE_CHANGE
            assert_eq!(
                com_call_slot_raw(watcher, 17, &[]).unwrap() as HRESULT,
                E_ILLEGAL_STATE_CHANGE
            );
            assert_eq!(com_call_slot_raw(watcher, 18, &[]).unwrap() as HRESULT, S_OK);
            assert_eq!(
                com_call_slot_raw(watcher, 16, &[(&mut status as *mut i32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(status, WATCHER_STATUS_STOPPED);

            com_call_release(watcher);
            com_call_release(statics);
            com_call_release(statics2);
            com_call_release(factory);
            let _ = WindowsDeleteString(cls);
        }
    }

    #[test]
    fn device_access_information_factory_and_status() {
        unsafe {
            let cls = rust_to_hstring(CLASS_DEVICE_ACCESS_INFORMATION).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IDeviceAccessInformationStatics, &mut statics), S_OK);

            let mut access: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(statics, 8, &[DEVICE_CLASS_AUDIO_RENDER as u64, (&mut access as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut status: i32 = 0;
            assert_eq!(
                com_call_slot_raw(access, 8, &[(&mut status as *mut i32) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(status, DEVICE_ACCESS_ALLOWED);

            com_call_release(access);
            com_call_release(statics);
            com_call_release(factory);
            let _ = WindowsDeleteString(cls);

            let unknown = rust_to_hstring("Windows.Devices.Enumeration.Unknown").unwrap();
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(unknown, &mut out), CLASS_E_CLASSNOTAVAILABLE);
            let _ = WindowsDeleteString(unknown);
        }
    }
}
