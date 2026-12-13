// Ported from Wine 11.23 dlls/windows.devices.bluetooth/ (LGPL-2.1-or-later)
//! `windows.devices.bluetooth.dll`: WinRT `Windows.Devices.Bluetooth` runtime.
//!
//! Exposes `DllGetActivationFactory`, `DllCanUnloadNow`, and `DllGetClassObject` for:
//! - `Windows.Devices.Bluetooth.BluetoothAdapter` (`IBluetoothAdapterStatics`, `IBluetoothAdapter`)
//! - `Windows.Devices.Bluetooth.BluetoothDevice` (`IBluetoothDeviceStatics`, `IBluetoothDevice`)
//! - `Windows.Devices.Bluetooth.BluetoothLEDevice` (`IBluetoothLEDeviceStatics`, `IBluetoothLEDevice`, `IGattDeviceService`)
//! - `Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementWatcher` (`IBluetoothLEAdvertisementWatcher`)

mod values;

use crate::com::{
    com_call_add_ref, com_call_release, guid, name_iid, read_guid, register_vtable_once,
    write_null_out, Guid, IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    create_completed_async_obj, create_obj_vector_view, write_hstring_out, write_iids_out,
    write_trust_level, EventTokenTable, VectorIids, CLASS_E_CLASSNOTAVAILABLE,
    E_ILLEGAL_STATE_CHANGE, IID_IClosable,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.devices.bluetooth*.idl)
// ---------------------------------------------------------------------------

pub const IID_IBluetoothAdapter: Guid = guid("7974f04c-5f7a-4a34-9225-a855f84b1a8b");
pub const IID_IBluetoothAdapterStatics: Guid = guid("8b02fb6a-ac4c-4741-8661-8eab7d17ea9f");
pub const IID_IBluetoothDevice: Guid = guid("2335b156-90d2-4a04-aef5-0e20b9e6b707");
pub const IID_IBluetoothDeviceStatics: Guid = guid("0991df51-57db-4725-bbd7-84f64327ec2c");
pub const IID_IBluetoothLEDevice: Guid = guid("b5ee2f7b-4ad8-4642-ac48-80a0b500e887");
pub const IID_IBluetoothLEDeviceStatics: Guid = guid("c8cf1a19-f0b6-4bf0-8689-41303de2d9f4");
pub const IID_IBluetoothLEAdvertisementWatcher: Guid =
    guid("a6ac336f-f3d3-4297-8d6c-c81ea6623f40");
pub const IID_IGattDeviceService: Guid = guid("ac7b7c05-b33c-47cf-990f-6b8f5577df71");

pub const IID_IAsyncOperation_BluetoothAdapter: Guid =
    guid("46fce70c-6c07-5a3a-b775-26f99402553f");
pub const IID_IAsyncOperation_BluetoothDevice: Guid =
    guid("b58d8d19-44bd-5ac0-a0d6-1b50800f3181");
pub const IID_IAsyncOperation_BluetoothLEDevice: Guid =
    guid("375f9d67-74a2-5f91-a11d-169093718d41");
pub const IID_IVectorView_GattDeviceService: Guid = guid("7c8e7fdd-a1a1-528a-81d1-296769227a08");
pub const IID_IIterable_GattDeviceService: Guid = guid("4b192e23-4893-56b2-8eff-439c3ab7fd1f");
pub const IID_IIterator_GattDeviceService: Guid = guid("8beb3a26-73ca-50f3-a1d3-418c60a9f3b2");
const IID_IAsyncOperation_Radio: Guid = guid("eac62c40-8dbc-5854-8ba0-b7b9940e7389");

const CLASS_BT_ADAPTER: &str = "Windows.Devices.Bluetooth.BluetoothAdapter";
const CLASS_BT_DEVICE: &str = "Windows.Devices.Bluetooth.BluetoothDevice";
const CLASS_BLE_DEVICE: &str = "Windows.Devices.Bluetooth.BluetoothLEDevice";
const CLASS_BLE_ADV_WATCHER: &str =
    "Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementWatcher";

const SELECTOR_BT_ADAPTER: &str = "System.Devices.InterfaceClassGuid:=\"{92383B0E-F90E-4AC9-8D44-8C2D0D0EBDA2}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";
const SELECTOR_BT_DEVICE: &str = "System.Devices.Aep.ProtocolId:=\"{E0CBF06C-CD8B-4647-BB8A-263B43F0F974}\" AND System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True";
const SELECTOR_BLE_DEVICE: &str = "System.Devices.Aep.ProtocolId:=\"{BB7BB05E-5972-42B5-94FC-76EAA7084D49}\" AND System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True";

// BluetoothLEAdvertisementWatcherStatus
const ADV_WATCHER_CREATED: i32 = 0;
const ADV_WATCHER_STARTED: i32 = 1;
const ADV_WATCHER_STOPPING: i32 = 2;
const ADV_WATCHER_STOPPED: i32 = 3;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IBluetoothAdapter, "IBluetoothAdapter");
        name_iid(IID_IBluetoothAdapterStatics, "IBluetoothAdapterStatics");
        name_iid(IID_IBluetoothDevice, "IBluetoothDevice");
        name_iid(IID_IBluetoothDeviceStatics, "IBluetoothDeviceStatics");
        name_iid(IID_IBluetoothLEDevice, "IBluetoothLEDevice");
        name_iid(IID_IBluetoothLEDeviceStatics, "IBluetoothLEDeviceStatics");
        name_iid(
            IID_IBluetoothLEAdvertisementWatcher,
            "IBluetoothLEAdvertisementWatcher",
        );
        name_iid(IID_IGattDeviceService, "IGattDeviceService");
    });
}

// ---------------------------------------------------------------------------
// `IBluetoothAdapter` + `BluetoothAdapter` Factory
// ---------------------------------------------------------------------------

#[repr(C)]
struct BtAdapterObj {
    vtbl: *const usize,
    refs: AtomicU32,
    device_id: String,
    address: u64,
}

static BT_ADAPTER_VTBL: OnceLock<[usize; 14]> = OnceLock::new();

unsafe extern "win64" fn bta_qi(
    this: *mut BtAdapterObj,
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
        || iid == IID_IBluetoothAdapter
    {
        bta_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn bta_add_ref(this: *mut BtAdapterObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn bta_release(this: *mut BtAdapterObj) -> u32 {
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
unsafe extern "win64" fn bta_get_iids(
    _this: *mut BtAdapterObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IBluetoothAdapter], c, i)
}
unsafe extern "win64" fn bta_get_rcn(_this: *mut BtAdapterObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_BT_ADAPTER, out)
}
unsafe extern "win64" fn bta_get_trust(_this: *mut BtAdapterObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn bta_get_device_id(this: *mut BtAdapterObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).device_id, out)
}
unsafe extern "win64" fn bta_get_address(this: *mut BtAdapterObj, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (*this).address);
    S_OK
}
unsafe extern "win64" fn bta_bool_true(_this: *mut BtAdapterObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn bta_bool_false(_this: *mut BtAdapterObj, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn bta_get_radio_async(
    _this: *mut BtAdapterObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let op = create_completed_async_obj(
        IID_IAsyncOperation_Radio,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Radios.Radio>",
        std::ptr::null_mut(),
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}

fn bt_adapter_vtbl() -> *const usize {
    register_vtable_once(&BT_ADAPTER_VTBL, || {
        [
            bta_qi as *const () as usize,
            bta_add_ref as *const () as usize,
            bta_release as *const () as usize,
            bta_get_iids as *const () as usize,
            bta_get_rcn as *const () as usize,
            bta_get_trust as *const () as usize,
            bta_get_device_id as *const () as usize,
            bta_get_address as *const () as usize,
            bta_bool_true as *const () as usize,  // IsClassicSupported
            bta_bool_true as *const () as usize,  // IsLowEnergySupported
            bta_bool_false as *const () as usize, // IsPeripheralRoleSupported
            bta_bool_true as *const () as usize,  // IsCentralRoleSupported
            bta_bool_false as *const () as usize, // IsAdvertisementOffloadSupported
            bta_get_radio_async as *const () as usize,
        ]
    })
}

fn create_bt_adapter(device_id: String, address: u64) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(BtAdapterObj {
        vtbl: bt_adapter_vtbl(),
        refs: AtomicU32::new(1),
        device_id,
        address,
    })) as *mut c_void
}

#[repr(C)]
struct BtAdapterFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static BTA_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static BTA_STATICS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

impl BtAdapterFactoryObj {
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn btaf_qi(
    this: *mut BtAdapterFactoryObj,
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
        btaf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IBluetoothAdapterStatics {
        btaf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn btaf_add_ref(this: *mut BtAdapterFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn btaf_release(this: *mut BtAdapterFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn btaf_get_iids(_this: *mut BtAdapterFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IBluetoothAdapterStatics], c, i)
}
unsafe extern "win64" fn btaf_get_rcn(_this: *mut BtAdapterFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_BT_ADAPTER, out)
}
unsafe extern "win64" fn btaf_get_trust(_this: *mut BtAdapterFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn btaf_activate(_this: *mut BtAdapterFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn btas_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    btaf_qi(BtAdapterFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn btas_add_ref(p: *mut c_void) -> u32 {
    btaf_add_ref(BtAdapterFactoryObj::from_statics(p))
}
unsafe extern "win64" fn btas_release(p: *mut c_void) -> u32 {
    btaf_release(BtAdapterFactoryObj::from_statics(p))
}
unsafe extern "win64" fn btas_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    btaf_get_iids(BtAdapterFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn btas_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    btaf_get_rcn(BtAdapterFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn btas_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    btaf_get_trust(BtAdapterFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn btas_get_selector(_p: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out(SELECTOR_BT_ADAPTER, out)
}
unsafe extern "win64" fn btas_from_id_async(_p: *mut c_void, id: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = hstring_to_rust(id);
    if s.is_empty() { return E_INVALIDARG; }
    let adapter = create_bt_adapter(s, 0);
    let op = create_completed_async_obj(
        IID_IAsyncOperation_BluetoothAdapter,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Bluetooth.BluetoothAdapter>",
        adapter,
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}
unsafe extern "win64" fn btas_get_default_async(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let op = create_completed_async_obj(
        IID_IAsyncOperation_BluetoothAdapter,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Bluetooth.BluetoothAdapter>",
        std::ptr::null_mut(),
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}

fn bta_factory_vtbl() -> *const usize {
    register_vtable_once(&BTA_FACTORY_VTBL, || {
        [
            btaf_qi as *const () as usize,
            btaf_add_ref as *const () as usize,
            btaf_release as *const () as usize,
            btaf_get_iids as *const () as usize,
            btaf_get_rcn as *const () as usize,
            btaf_get_trust as *const () as usize,
            btaf_activate as *const () as usize,
        ]
    })
}
fn bta_statics_vtbl() -> *const usize {
    register_vtable_once(&BTA_STATICS_VTBL, || {
        [
            btas_qi as *const () as usize,
            btas_add_ref as *const () as usize,
            btas_release as *const () as usize,
            btas_get_iids as *const () as usize,
            btas_get_rcn as *const () as usize,
            btas_get_trust as *const () as usize,
            btas_get_selector as *const () as usize,
            btas_from_id_async as *const () as usize,
            btas_get_default_async as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// `IBluetoothDevice` + `BluetoothDevice` Factory
// ---------------------------------------------------------------------------

#[repr(C)]
struct BtDeviceObj {
    vtbl_dev: *const usize,
    vtbl_close: *const usize,
    refs: AtomicU32,
    device_id: String,
    name: String,
    address: u64,
    name_events: EventTokenTable,
    sdp_events: EventTokenTable,
    conn_events: EventTokenTable,
}

static BT_DEVICE_VTBL: OnceLock<[usize; 20]> = OnceLock::new();
static BT_DEVICE_CLOSE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl BtDeviceObj {
    unsafe fn from_close(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_close);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn btd_qi(this: *mut BtDeviceObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IBluetoothDevice {
        btd_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IClosable {
        btd_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_close) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn btd_add_ref(this: *mut BtDeviceObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn btd_release(this: *mut BtDeviceObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn btd_get_iids(_this: *mut BtDeviceObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IBluetoothDevice, IID_IClosable], c, i)
}
unsafe extern "win64" fn btd_get_rcn(_this: *mut BtDeviceObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_BT_DEVICE, out)
}
unsafe extern "win64" fn btd_get_trust(_this: *mut BtDeviceObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn btd_get_device_id(this: *mut BtDeviceObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).device_id, out)
}
unsafe extern "win64" fn btd_get_host_name(_this: *mut BtDeviceObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn btd_get_name(this: *mut BtDeviceObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).name, out)
}
unsafe extern "win64" fn btd_get_cod(_this: *mut BtDeviceObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn btd_get_sdp(_this: *mut BtDeviceObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn btd_get_rfcomm(_this: *mut BtDeviceObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn btd_get_conn_status(_this: *mut BtDeviceObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0); // Disconnected
    S_OK
}
unsafe extern "win64" fn btd_get_address(this: *mut BtDeviceObj, out: *mut u64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).address);
    S_OK
}
unsafe extern "win64" fn btd_add_name(this: *mut BtDeviceObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).name_events.add(h, t)
}
unsafe extern "win64" fn btd_rem_name(this: *mut BtDeviceObj, t: i64) -> HRESULT {
    (*this).name_events.remove(t)
}
unsafe extern "win64" fn btd_add_sdp(this: *mut BtDeviceObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).sdp_events.add(h, t)
}
unsafe extern "win64" fn btd_rem_sdp(this: *mut BtDeviceObj, t: i64) -> HRESULT {
    (*this).sdp_events.remove(t)
}
unsafe extern "win64" fn btd_add_conn(this: *mut BtDeviceObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).conn_events.add(h, t)
}
unsafe extern "win64" fn btd_rem_conn(this: *mut BtDeviceObj, t: i64) -> HRESULT {
    (*this).conn_events.remove(t)
}
unsafe extern "win64" fn btd_cl_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    btd_qi(BtDeviceObj::from_close(p), riid, ppv)
}
unsafe extern "win64" fn btd_cl_add_ref(p: *mut c_void) -> u32 { btd_add_ref(BtDeviceObj::from_close(p)) }
unsafe extern "win64" fn btd_cl_release(p: *mut c_void) -> u32 { btd_release(BtDeviceObj::from_close(p)) }
unsafe extern "win64" fn btd_cl_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    btd_get_iids(BtDeviceObj::from_close(p), c, i)
}
unsafe extern "win64" fn btd_cl_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    btd_get_rcn(BtDeviceObj::from_close(p), out)
}
unsafe extern "win64" fn btd_cl_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    btd_get_trust(BtDeviceObj::from_close(p), out)
}
unsafe extern "win64" fn btd_cl_close(_p: *mut c_void) -> HRESULT { S_OK }

fn bt_device_vtbl() -> *const usize {
    register_vtable_once(&BT_DEVICE_VTBL, || {
        [
            btd_qi as *const () as usize,
            btd_add_ref as *const () as usize,
            btd_release as *const () as usize,
            btd_get_iids as *const () as usize,
            btd_get_rcn as *const () as usize,
            btd_get_trust as *const () as usize,
            btd_get_device_id as *const () as usize,
            btd_get_host_name as *const () as usize,
            btd_get_name as *const () as usize,
            btd_get_cod as *const () as usize,
            btd_get_sdp as *const () as usize,
            btd_get_rfcomm as *const () as usize,
            btd_get_conn_status as *const () as usize,
            btd_get_address as *const () as usize,
            btd_add_name as *const () as usize,
            btd_rem_name as *const () as usize,
            btd_add_sdp as *const () as usize,
            btd_rem_sdp as *const () as usize,
            btd_add_conn as *const () as usize,
            btd_rem_conn as *const () as usize,
        ]
    })
}
fn bt_device_close_vtbl() -> *const usize {
    register_vtable_once(&BT_DEVICE_CLOSE_VTBL, || {
        [
            btd_cl_qi as *const () as usize,
            btd_cl_add_ref as *const () as usize,
            btd_cl_release as *const () as usize,
            btd_cl_get_iids as *const () as usize,
            btd_cl_get_rcn as *const () as usize,
            btd_cl_get_trust as *const () as usize,
            btd_cl_close as *const () as usize,
        ]
    })
}

fn create_bt_device(device_id: String, address: u64) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(BtDeviceObj {
        vtbl_dev: bt_device_vtbl(),
        vtbl_close: bt_device_close_vtbl(),
        refs: AtomicU32::new(1),
        name: device_id.clone(),
        device_id,
        address,
        name_events: EventTokenTable::new(),
        sdp_events: EventTokenTable::new(),
        conn_events: EventTokenTable::new(),
    })) as *mut c_void
}

#[repr(C)]
struct BtDeviceFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    vtbl_statics2: *const usize,
    refs: AtomicU32,
    class_name: &'static str,
    statics_iid: Guid,
    statics2_iid: Option<Guid>,
}

static BTD_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static BTD_STATICS_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

impl BtDeviceFactoryObj {
    unsafe fn from_statics<const SECOND: bool>(p: *mut c_void) -> *mut Self {
        let off = if SECOND {
            std::mem::offset_of!(Self, vtbl_statics2)
        } else {
            std::mem::offset_of!(Self, vtbl_statics)
        };
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn btdf_qi(this: *mut BtDeviceFactoryObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IActivationFactory {
        btdf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == (*this).statics_iid {
        btdf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else if (*this).statics2_iid == Some(iid) {
        btdf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics2).cast());
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn btdf_add_ref(this: *mut BtDeviceFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn btdf_release(this: *mut BtDeviceFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn btdf_get_iids(this: *mut BtDeviceFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    if let Some(second) = (*this).statics2_iid {
        write_iids_out(&[IID_IActivationFactory, (*this).statics_iid, second], c, i)
    } else {
        write_iids_out(&[IID_IActivationFactory, (*this).statics_iid], c, i)
    }
}
unsafe extern "win64" fn btdf_get_rcn(this: *mut BtDeviceFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out((*this).class_name, out)
}
unsafe extern "win64" fn btdf_get_trust(_this: *mut BtDeviceFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn btdf_activate(_this: *mut BtDeviceFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn btds_qi<const SECOND: bool>(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    btdf_qi(BtDeviceFactoryObj::from_statics::<SECOND>(p), riid, ppv)
}
unsafe extern "win64" fn btds_add_ref<const SECOND: bool>(p: *mut c_void) -> u32 { btdf_add_ref(BtDeviceFactoryObj::from_statics::<SECOND>(p)) }
unsafe extern "win64" fn btds_release<const SECOND: bool>(p: *mut c_void) -> u32 { btdf_release(BtDeviceFactoryObj::from_statics::<SECOND>(p)) }
unsafe extern "win64" fn btds_get_iids<const SECOND: bool>(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    btdf_get_iids(BtDeviceFactoryObj::from_statics::<SECOND>(p), c, i)
}
unsafe extern "win64" fn btds_get_rcn<const SECOND: bool>(p: *mut c_void, out: *mut usize) -> HRESULT {
    btdf_get_rcn(BtDeviceFactoryObj::from_statics::<SECOND>(p), out)
}
unsafe extern "win64" fn btds_get_trust<const SECOND: bool>(p: *mut c_void, out: *mut i32) -> HRESULT {
    btdf_get_trust(BtDeviceFactoryObj::from_statics::<SECOND>(p), out)
}
unsafe extern "win64" fn btds_from_id_async(_p: *mut c_void, id: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = hstring_to_rust(id);
    let dev = if s.is_empty() { std::ptr::null_mut() } else { create_bt_device(s, 0) };
    std::ptr::write_unaligned(
        out,
        create_completed_async_obj(
            IID_IAsyncOperation_BluetoothDevice,
            "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Bluetooth.BluetoothDevice>",
            dev,
        ),
    );
    S_OK
}
unsafe extern "win64" fn btds_from_hostname_async(
    _p: *mut c_void,
    _host: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(
        out,
        create_completed_async_obj(
            IID_IAsyncOperation_BluetoothDevice,
            "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Bluetooth.BluetoothDevice>",
            std::ptr::null_mut(),
        ),
    );
    S_OK
}
unsafe extern "win64" fn btds_from_addr_async(
    _p: *mut c_void,
    addr: u64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let dev = if addr == 0 {
        std::ptr::null_mut()
    } else {
        create_bt_device(format!("Bluetooth#Bluetooth{:012x}", addr), addr)
    };
    std::ptr::write_unaligned(
        out,
        create_completed_async_obj(
            IID_IAsyncOperation_BluetoothDevice,
            "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Bluetooth.BluetoothDevice>",
            dev,
        ),
    );
    S_OK
}
unsafe extern "win64" fn btds_get_selector(_p: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out(SELECTOR_BT_DEVICE, out)
}

fn btd_factory_vtbl() -> *const usize {
    register_vtable_once(&BTD_FACTORY_VTBL, || {
        [
            btdf_qi as *const () as usize,
            btdf_add_ref as *const () as usize,
            btdf_release as *const () as usize,
            btdf_get_iids as *const () as usize,
            btdf_get_rcn as *const () as usize,
            btdf_get_trust as *const () as usize,
            btdf_activate as *const () as usize,
        ]
    })
}
fn btd_statics_vtbl() -> *const usize {
    register_vtable_once(&BTD_STATICS_VTBL, || {
        [
            btds_qi::<false> as *const () as usize,
            btds_add_ref::<false> as *const () as usize,
            btds_release::<false> as *const () as usize,
            btds_get_iids::<false> as *const () as usize,
            btds_get_rcn::<false> as *const () as usize,
            btds_get_trust::<false> as *const () as usize,
            btds_from_id_async as *const () as usize,
            btds_from_hostname_async as *const () as usize,
            btds_from_addr_async as *const () as usize,
            btds_get_selector as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// `IBluetoothLEDevice` + `BluetoothLEDevice` Factory
// ---------------------------------------------------------------------------

#[repr(C)]
struct BleDeviceObj {
    vtbl_dev: *const usize,
    vtbl_close: *const usize,
    refs: AtomicU32,
    device_id: String,
    name: String,
    address: u64,
    name_events: EventTokenTable,
    gatt_events: EventTokenTable,
    conn_events: EventTokenTable,
}

static BLE_DEVICE_VTBL: OnceLock<[usize; 18]> = OnceLock::new();
static BLE_DEVICE_CLOSE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl BleDeviceObj {
    unsafe fn from_close(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_close);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn bled_qi(this: *mut BleDeviceObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IBluetoothLEDevice {
        bled_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IClosable {
        bled_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_close) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn bled_add_ref(this: *mut BleDeviceObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn bled_release(this: *mut BleDeviceObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn bled_get_iids(_this: *mut BleDeviceObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IBluetoothLEDevice, IID_IClosable], c, i)
}
unsafe extern "win64" fn bled_get_rcn(_this: *mut BleDeviceObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_BLE_DEVICE, out)
}
unsafe extern "win64" fn bled_get_trust(_this: *mut BleDeviceObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn bled_get_device_id(this: *mut BleDeviceObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).device_id, out)
}
unsafe extern "win64" fn bled_get_name(this: *mut BleDeviceObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).name, out)
}
unsafe extern "win64" fn bled_get_gatt_services(_this: *mut BleDeviceObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let view = create_obj_vector_view(
        VectorIids {
            view: IID_IVectorView_GattDeviceService,
            iterable: IID_IIterable_GattDeviceService,
            iterator: IID_IIterator_GattDeviceService,
            class_name: "Windows.Foundation.Collections.IVectorView`1<Windows.Devices.Bluetooth.GenericAttributeProfile.GattDeviceService>",
        },
        Vec::new(),
    );
    std::ptr::write_unaligned(out, view);
    S_OK
}
unsafe extern "win64" fn bled_get_conn_status(_this: *mut BleDeviceObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn bled_get_address(this: *mut BleDeviceObj, out: *mut u64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).address);
    S_OK
}
/// Win64 passes 16-byte `GUID` by hidden pointer (`*const Guid`).
unsafe extern "win64" fn bled_get_gatt_service(
    _this: *mut BleDeviceObj,
    _uuid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_INVALIDARG
}
unsafe extern "win64" fn bled_add_name(this: *mut BleDeviceObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).name_events.add(h, t)
}
unsafe extern "win64" fn bled_rem_name(this: *mut BleDeviceObj, t: i64) -> HRESULT {
    (*this).name_events.remove(t)
}
unsafe extern "win64" fn bled_add_gatt(this: *mut BleDeviceObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).gatt_events.add(h, t)
}
unsafe extern "win64" fn bled_rem_gatt(this: *mut BleDeviceObj, t: i64) -> HRESULT {
    (*this).gatt_events.remove(t)
}
unsafe extern "win64" fn bled_add_conn(this: *mut BleDeviceObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).conn_events.add(h, t)
}
unsafe extern "win64" fn bled_rem_conn(this: *mut BleDeviceObj, t: i64) -> HRESULT {
    (*this).conn_events.remove(t)
}
unsafe extern "win64" fn bled_cl_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    bled_qi(BleDeviceObj::from_close(p), riid, ppv)
}
unsafe extern "win64" fn bled_cl_add_ref(p: *mut c_void) -> u32 { bled_add_ref(BleDeviceObj::from_close(p)) }
unsafe extern "win64" fn bled_cl_release(p: *mut c_void) -> u32 { bled_release(BleDeviceObj::from_close(p)) }
unsafe extern "win64" fn bled_cl_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    bled_get_iids(BleDeviceObj::from_close(p), c, i)
}
unsafe extern "win64" fn bled_cl_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    bled_get_rcn(BleDeviceObj::from_close(p), out)
}
unsafe extern "win64" fn bled_cl_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    bled_get_trust(BleDeviceObj::from_close(p), out)
}
unsafe extern "win64" fn bled_cl_close(_p: *mut c_void) -> HRESULT { S_OK }

fn ble_device_vtbl() -> *const usize {
    register_vtable_once(&BLE_DEVICE_VTBL, || {
        [
            bled_qi as *const () as usize,
            bled_add_ref as *const () as usize,
            bled_release as *const () as usize,
            bled_get_iids as *const () as usize,
            bled_get_rcn as *const () as usize,
            bled_get_trust as *const () as usize,
            bled_get_device_id as *const () as usize,
            bled_get_name as *const () as usize,
            bled_get_gatt_services as *const () as usize,
            bled_get_conn_status as *const () as usize,
            bled_get_address as *const () as usize,
            bled_get_gatt_service as *const () as usize,
            bled_add_name as *const () as usize,
            bled_rem_name as *const () as usize,
            bled_add_gatt as *const () as usize,
            bled_rem_gatt as *const () as usize,
            bled_add_conn as *const () as usize,
            bled_rem_conn as *const () as usize,
        ]
    })
}
fn ble_device_close_vtbl() -> *const usize {
    register_vtable_once(&BLE_DEVICE_CLOSE_VTBL, || {
        [
            bled_cl_qi as *const () as usize,
            bled_cl_add_ref as *const () as usize,
            bled_cl_release as *const () as usize,
            bled_cl_get_iids as *const () as usize,
            bled_cl_get_rcn as *const () as usize,
            bled_cl_get_trust as *const () as usize,
            bled_cl_close as *const () as usize,
        ]
    })
}

fn create_ble_device(device_id: String, address: u64) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(BleDeviceObj {
        vtbl_dev: ble_device_vtbl(),
        vtbl_close: ble_device_close_vtbl(),
        refs: AtomicU32::new(1),
        name: device_id.clone(),
        device_id,
        address,
        name_events: EventTokenTable::new(),
        gatt_events: EventTokenTable::new(),
        conn_events: EventTokenTable::new(),
    })) as *mut c_void
}

#[repr(C)]
struct BleDeviceFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static BLED_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static BLED_STATICS_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

impl BleDeviceFactoryObj {
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn bledf_qi(this: *mut BleDeviceFactoryObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IActivationFactory {
        bledf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IBluetoothLEDeviceStatics {
        bledf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn bledf_add_ref(this: *mut BleDeviceFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn bledf_release(this: *mut BleDeviceFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn bledf_get_iids(_this: *mut BleDeviceFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IBluetoothLEDeviceStatics], c, i)
}
unsafe extern "win64" fn bledf_get_rcn(_this: *mut BleDeviceFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_BLE_DEVICE, out)
}
unsafe extern "win64" fn bledf_get_trust(_this: *mut BleDeviceFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn bledf_activate(_this: *mut BleDeviceFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn bleds_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    bledf_qi(BleDeviceFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn bleds_add_ref(p: *mut c_void) -> u32 { bledf_add_ref(BleDeviceFactoryObj::from_statics(p)) }
unsafe extern "win64" fn bleds_release(p: *mut c_void) -> u32 { bledf_release(BleDeviceFactoryObj::from_statics(p)) }
unsafe extern "win64" fn bleds_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    bledf_get_iids(BleDeviceFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn bleds_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    bledf_get_rcn(BleDeviceFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn bleds_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    bledf_get_trust(BleDeviceFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn bleds_from_id_async(_p: *mut c_void, id: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = hstring_to_rust(id);
    let dev = if s.is_empty() { std::ptr::null_mut() } else { create_ble_device(s, 0) };
    std::ptr::write_unaligned(
        out,
        create_completed_async_obj(
            IID_IAsyncOperation_BluetoothLEDevice,
            "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Bluetooth.BluetoothLEDevice>",
            dev,
        ),
    );
    S_OK
}
unsafe extern "win64" fn bleds_from_addr_async(_p: *mut c_void, addr: u64, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let dev = if addr == 0 {
        std::ptr::null_mut()
    } else {
        create_ble_device(format!("BluetoothLE#BluetoothLE{:012x}", addr), addr)
    };
    std::ptr::write_unaligned(
        out,
        create_completed_async_obj(
            IID_IAsyncOperation_BluetoothLEDevice,
            "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Bluetooth.BluetoothLEDevice>",
            dev,
        ),
    );
    S_OK
}
unsafe extern "win64" fn bleds_get_selector(_p: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out(SELECTOR_BLE_DEVICE, out)
}

fn bled_factory_vtbl() -> *const usize {
    register_vtable_once(&BLED_FACTORY_VTBL, || {
        [
            bledf_qi as *const () as usize,
            bledf_add_ref as *const () as usize,
            bledf_release as *const () as usize,
            bledf_get_iids as *const () as usize,
            bledf_get_rcn as *const () as usize,
            bledf_get_trust as *const () as usize,
            bledf_activate as *const () as usize,
        ]
    })
}
fn bled_statics_vtbl() -> *const usize {
    register_vtable_once(&BLED_STATICS_VTBL, || {
        [
            bleds_qi as *const () as usize,
            bleds_add_ref as *const () as usize,
            bleds_release as *const () as usize,
            bleds_get_iids as *const () as usize,
            bleds_get_rcn as *const () as usize,
            bleds_get_trust as *const () as usize,
            bleds_from_id_async as *const () as usize,
            bleds_from_addr_async as *const () as usize,
            bleds_get_selector as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// `BluetoothLEAdvertisementWatcher` (`IActivationFactory` + `IBluetoothLEAdvertisementWatcher`)
// ---------------------------------------------------------------------------

struct AdvWatcherFilters {
    signal_filter: usize,
    adv_filter: usize,
}

#[repr(C)]
struct AdvWatcherObj {
    vtbl: *const usize,
    refs: AtomicU32,
    status: AtomicI32,
    scanning_mode: AtomicI32,
    filters: Mutex<AdvWatcherFilters>,
    received_events: EventTokenTable,
    stopped_events: EventTokenTable,
}

static ADV_WATCHER_VTBL: OnceLock<[usize; 23]> = OnceLock::new();
static ADV_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe extern "win64" fn advw_qi(this: *mut AdvWatcherObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IBluetoothLEAdvertisementWatcher
    {
        advw_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn advw_add_ref(this: *mut AdvWatcherObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn advw_release(this: *mut AdvWatcherObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (sf, af) = {
            let mut g = (*this).filters.lock().unwrap_or_else(|e| e.into_inner());
            let pair = (g.signal_filter, g.adv_filter);
            g.signal_filter = 0;
            g.adv_filter = 0;
            pair
        };
        if sf != 0 { com_call_release(sf as *mut c_void); }
        if af != 0 { com_call_release(af as *mut c_void); }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn advw_get_iids(_this: *mut AdvWatcherObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IBluetoothLEAdvertisementWatcher], c, i)
}
unsafe extern "win64" fn advw_get_rcn(_this: *mut AdvWatcherObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_BLE_ADV_WATCHER, out)
}
unsafe extern "win64" fn advw_get_trust(_this: *mut AdvWatcherObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn advw_min_sampling(_this: *mut AdvWatcherObj, out: *mut i64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 1_000_000); // 100ms in 100ns ticks
    S_OK
}
unsafe extern "win64" fn advw_max_sampling(_this: *mut AdvWatcherObj, out: *mut i64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 255_000_000); // 25.5s
    S_OK
}
unsafe extern "win64" fn advw_min_timeout(_this: *mut AdvWatcherObj, out: *mut i64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 10_000_000); // 1s
    S_OK
}
unsafe extern "win64" fn advw_max_timeout(_this: *mut AdvWatcherObj, out: *mut i64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 600_000_000); // 60s
    S_OK
}
unsafe extern "win64" fn advw_get_status(this: *mut AdvWatcherObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).status.load(Ordering::Acquire));
    S_OK
}
unsafe extern "win64" fn advw_get_mode(this: *mut AdvWatcherObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).scanning_mode.load(Ordering::Acquire));
    S_OK
}
unsafe extern "win64" fn advw_put_mode(this: *mut AdvWatcherObj, val: i32) -> HRESULT {
    (*this).scanning_mode.store(val, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn advw_get_sig_filter(this: *mut AdvWatcherObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let sf = (*this).filters.lock().unwrap_or_else(|e| e.into_inner()).signal_filter;
    if sf != 0 {
        com_call_add_ref(sf as *mut c_void);
        std::ptr::write_unaligned(out, sf as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn advw_put_sig_filter(this: *mut AdvWatcherObj, val: *mut c_void) -> HRESULT {
    if !val.is_null() { com_call_add_ref(val); }
    let old = {
        let mut g = (*this).filters.lock().unwrap_or_else(|e| e.into_inner());
        let old = g.signal_filter;
        g.signal_filter = val as usize;
        old
    };
    if old != 0 { com_call_release(old as *mut c_void); }
    S_OK
}
unsafe extern "win64" fn advw_get_adv_filter(this: *mut AdvWatcherObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let af = (*this).filters.lock().unwrap_or_else(|e| e.into_inner()).adv_filter;
    if af != 0 {
        com_call_add_ref(af as *mut c_void);
        std::ptr::write_unaligned(out, af as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn advw_put_adv_filter(this: *mut AdvWatcherObj, val: *mut c_void) -> HRESULT {
    if !val.is_null() { com_call_add_ref(val); }
    let old = {
        let mut g = (*this).filters.lock().unwrap_or_else(|e| e.into_inner());
        let old = g.adv_filter;
        g.adv_filter = val as usize;
        old
    };
    if old != 0 { com_call_release(old as *mut c_void); }
    S_OK
}
unsafe extern "win64" fn advw_start(this: *mut AdvWatcherObj) -> HRESULT {
    let cur = (*this).status.load(Ordering::Acquire);
    if cur != ADV_WATCHER_CREATED && cur != ADV_WATCHER_STOPPED {
        return E_ILLEGAL_STATE_CHANGE;
    }
    (*this).status.store(ADV_WATCHER_STARTED, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn advw_stop(this: *mut AdvWatcherObj) -> HRESULT {
    let cur = (*this).status.load(Ordering::Acquire);
    if cur != ADV_WATCHER_STARTED {
        return E_ILLEGAL_STATE_CHANGE;
    }
    (*this).status.store(ADV_WATCHER_STOPPING, Ordering::Release);
    (*this).status.store(ADV_WATCHER_STOPPED, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn advw_add_received(this: *mut AdvWatcherObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).received_events.add(h, t)
}
unsafe extern "win64" fn advw_rem_received(this: *mut AdvWatcherObj, t: i64) -> HRESULT {
    (*this).received_events.remove(t)
}
unsafe extern "win64" fn advw_add_stopped(this: *mut AdvWatcherObj, h: *mut c_void, t: *mut i64) -> HRESULT {
    (*this).stopped_events.add(h, t)
}
unsafe extern "win64" fn advw_rem_stopped(this: *mut AdvWatcherObj, t: i64) -> HRESULT {
    (*this).stopped_events.remove(t)
}

fn adv_watcher_vtbl() -> *const usize {
    register_vtable_once(&ADV_WATCHER_VTBL, || {
        [
            advw_qi as *const () as usize,
            advw_add_ref as *const () as usize,
            advw_release as *const () as usize,
            advw_get_iids as *const () as usize,
            advw_get_rcn as *const () as usize,
            advw_get_trust as *const () as usize,
            advw_min_sampling as *const () as usize,
            advw_max_sampling as *const () as usize,
            advw_min_timeout as *const () as usize,
            advw_max_timeout as *const () as usize,
            advw_get_status as *const () as usize,
            advw_get_mode as *const () as usize,
            advw_put_mode as *const () as usize,
            advw_get_sig_filter as *const () as usize,
            advw_put_sig_filter as *const () as usize,
            advw_get_adv_filter as *const () as usize,
            advw_put_adv_filter as *const () as usize,
            advw_start as *const () as usize,
            advw_stop as *const () as usize,
            advw_add_received as *const () as usize,
            advw_rem_received as *const () as usize,
            advw_add_stopped as *const () as usize,
            advw_rem_stopped as *const () as usize,
        ]
    })
}

#[repr(C)]
struct AdvWatcherFactoryObj {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe extern "win64" fn advf_qi(this: *mut AdvWatcherFactoryObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IActivationFactory {
        advf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn advf_add_ref(this: *mut AdvWatcherFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn advf_release(this: *mut AdvWatcherFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn advf_get_iids(_this: *mut AdvWatcherFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory], c, i)
}
unsafe extern "win64" fn advf_get_rcn(_this: *mut AdvWatcherFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_BLE_ADV_WATCHER, out)
}
unsafe extern "win64" fn advf_get_trust(_this: *mut AdvWatcherFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn advf_activate(_this: *mut AdvWatcherFactoryObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(AdvWatcherObj {
        vtbl: adv_watcher_vtbl(),
        refs: AtomicU32::new(1),
        status: AtomicI32::new(ADV_WATCHER_CREATED),
        scanning_mode: AtomicI32::new(0),
        filters: Mutex::new(AdvWatcherFilters { signal_filter: 0, adv_filter: 0 }),
        received_events: EventTokenTable::new(),
        stopped_events: EventTokenTable::new(),
    }));
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

fn adv_factory_vtbl() -> *const usize {
    register_vtable_once(&ADV_FACTORY_VTBL, || {
        [
            advf_qi as *const () as usize,
            advf_add_ref as *const () as usize,
            advf_release as *const () as usize,
            advf_get_iids as *const () as usize,
            advf_get_rcn as *const () as usize,
            advf_get_trust as *const () as usize,
            advf_activate as *const () as usize,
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
        CLASS_BT_ADAPTER => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(BtAdapterFactoryObj {
                vtbl_factory: bta_factory_vtbl(),
                vtbl_statics: bta_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = btaf_qi(obj, iid, out);
            btaf_release(obj);
            Some(hr)
        }
        CLASS_BLE_DEVICE => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(BleDeviceFactoryObj {
                vtbl_factory: bled_factory_vtbl(),
                vtbl_statics: bled_statics_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = bledf_qi(obj, iid, out);
            bledf_release(obj);
            Some(hr)
        }
        CLASS_BLE_ADV_WATCHER => {
            LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(AdvWatcherFactoryObj {
                vtbl: adv_factory_vtbl(),
                refs: AtomicU32::new(1),
            }));
            let hr = advf_qi(obj, iid, out);
            advf_release(obj);
            Some(hr)
        }
        _ => values::factory(class_name, iid, out),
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
    use crate::com::{com_call_qi, com_call_slot_raw};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn bluetooth_adapter_device_le_and_adv_watcher() {
        unsafe {
            // BluetoothAdapter
            let cls = rust_to_hstring(CLASS_BT_ADAPTER).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IBluetoothAdapterStatics, &mut statics), S_OK);
            let mut sel: usize = 0;
            assert_eq!(
                com_call_slot_raw(statics, 6, &[(&mut sel as *mut usize) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert!(hstring_to_rust(sel).contains("92383B0E-F90E-4AC9-8D44-8C2D0D0EBDA2"));
            let _ = WindowsDeleteString(sel);

            let mut op: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(statics, 8, &[(&mut op as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut adapter: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(op, 8, &[(&mut adapter as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert!(adapter.is_null());
            com_call_release(op);
            com_call_release(statics);
            com_call_release(factory);
            let _ = WindowsDeleteString(cls);

            // BluetoothLEDevice::FromBluetoothAddressAsync
            let ble_cls = rust_to_hstring(CLASS_BLE_DEVICE).unwrap();
            let mut ble_fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(ble_cls, &mut ble_fac), S_OK);
            let mut ble_st: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ble_fac, &IID_IBluetoothLEDeviceStatics, &mut ble_st), S_OK);
            let mut ble_op: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(ble_st, 7, &[0x112233445566u64, (&mut ble_op as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut ble_dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(ble_op, 8, &[(&mut ble_dev as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert!(!ble_dev.is_null());
            let mut addr: u64 = 0;
            assert_eq!(
                com_call_slot_raw(ble_dev, 10, &[(&mut addr as *mut u64) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(addr, 0x112233445566u64);
            com_call_release(ble_dev);
            com_call_release(ble_op);
            com_call_release(ble_st);
            com_call_release(ble_fac);
            let _ = WindowsDeleteString(ble_cls);

            // BluetoothLEAdvertisementWatcher activate + Start/Stop
            let adv_cls = rust_to_hstring(CLASS_BLE_ADV_WATCHER).unwrap();
            let mut adv_fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(adv_cls, &mut adv_fac), S_OK);
            let mut watcher: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(adv_fac, 6, &[(&mut watcher as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut st: i32 = -1;
            assert_eq!(com_call_slot_raw(watcher, 10, &[(&mut st as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(st, ADV_WATCHER_CREATED);
            assert_eq!(com_call_slot_raw(watcher, 17, &[]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(watcher, 10, &[(&mut st as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(st, ADV_WATCHER_STARTED);
            assert_eq!(com_call_slot_raw(watcher, 18, &[]).unwrap() as HRESULT, S_OK);
            assert_eq!(com_call_slot_raw(watcher, 10, &[(&mut st as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(st, ADV_WATCHER_STOPPED);
            com_call_release(watcher);
            com_call_release(adv_fac);
            let _ = WindowsDeleteString(adv_cls);
        }
    }
}
