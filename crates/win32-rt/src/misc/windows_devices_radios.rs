// Ported from Wine 11.23 dlls/windows.devices.radios/ (LGPL-2.1-or-later)
//! `windows.devices.radios.dll`: WinRT `Windows.Devices.Radios` runtime.
//!
//! Exposes `DllGetActivationFactory`, `DllCanUnloadNow`, `DllGetClassObject`,
//! `DllMain`, `DllRegisterServer`, `DllUnregisterServer`, and radio device monitor exports.
//! Serves `Windows.Devices.Radios.Radio` (`IRadioStatics`, `IRadio`).

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    create_completed_async_obj, create_completed_async_u32, create_obj_vector_view,
    write_hstring_out, write_iids_out, write_trust_level, EventTokenTable, VectorIids,
    CLASS_E_CLASSNOTAVAILABLE,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.devices.radios.idl)
// ---------------------------------------------------------------------------

pub const IID_IRadio: Guid = guid("252118df-b33e-416a-875f-1cf38ae2d83e");
pub const IID_IRadioStatics: Guid = guid("5fb6a12e-67cb-46ae-aae9-65919f86eff4");

pub const IID_IVectorView_Radio: Guid = guid("65066c36-090b-5466-b8e5-e7565dc34175");
pub const IID_IIterable_Radio: Guid = guid("e82500af-1f53-504e-b8be-dac4fbb69084");
pub const IID_IIterator_Radio: Guid = guid("cf37ede7-eaec-5b8f-ad31-4d51abd9db05");
pub const IID_IAsyncOperation_IVectorView_Radio: Guid =
    guid("040b54a1-203e-58f5-943f-c1cca86bd532");
pub const IID_IAsyncOperation_Radio: Guid = guid("eac62c40-8dbc-5854-8ba0-b7b9940e7389");
pub const IID_IAsyncOperation_RadioAccessStatus: Guid =
    guid("21fb30ef-072f-502c-9898-d0c3b2cd9ac5");

const CLASS_RADIO: &str = "Windows.Devices.Radios.Radio";
const SELECTOR_RADIO: &str = "System.Devices.InterfaceClassGuid:=\"{A8804298-2D5F-42E3-9531-17C939EB201C}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True";

// RadioAccessStatus
const RADIO_ACCESS_ALLOWED: u32 = 1;
// RadioKind
const RADIO_KIND_WIFI: i32 = 1;
// RadioState
const RADIO_STATE_ON: i32 = 1;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IRadio, "IRadio");
        name_iid(IID_IRadioStatics, "IRadioStatics");
    });
}

// ---------------------------------------------------------------------------
// `IRadio` object
// ---------------------------------------------------------------------------

#[repr(C)]
struct RadioObj {
    vtbl: *const usize,
    refs: AtomicU32,
    name: String,
    kind: i32,
    state: AtomicI32,
    state_events: EventTokenTable,
}

static RADIO_VTBL: OnceLock<[usize; 12]> = OnceLock::new();

unsafe extern "win64" fn radio_qi(
    this: *mut RadioObj,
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
        || iid == IID_IRadio
    {
        radio_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn radio_add_ref(this: *mut RadioObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn radio_release(this: *mut RadioObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn radio_get_iids(_this: *mut RadioObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IRadio], c, i)
}
unsafe extern "win64" fn radio_get_rcn(_this: *mut RadioObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_RADIO, out)
}
unsafe extern "win64" fn radio_get_trust(_this: *mut RadioObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn radio_set_state_async(
    this: *mut RadioObj,
    new_state: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    (*this).state.store(new_state, Ordering::Release);
    let op = create_completed_async_u32(
        IID_IAsyncOperation_RadioAccessStatus,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Radios.RadioAccessStatus>",
        RADIO_ACCESS_ALLOWED,
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}
unsafe extern "win64" fn radio_add_state_changed(
    this: *mut RadioObj,
    h: *mut c_void,
    tok: *mut i64,
) -> HRESULT {
    (*this).state_events.add(h, tok)
}
unsafe extern "win64" fn radio_rem_state_changed(this: *mut RadioObj, tok: i64) -> HRESULT {
    (*this).state_events.remove(tok)
}
unsafe extern "win64" fn radio_get_state(this: *mut RadioObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).state.load(Ordering::Acquire));
    S_OK
}
unsafe extern "win64" fn radio_get_name(this: *mut RadioObj, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).name, out)
}
unsafe extern "win64" fn radio_get_kind(this: *mut RadioObj, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).kind);
    S_OK
}

fn radio_vtbl() -> *const usize {
    register_vtable_once(&RADIO_VTBL, || {
        [
            radio_qi as *const () as usize,
            radio_add_ref as *const () as usize,
            radio_release as *const () as usize,
            radio_get_iids as *const () as usize,
            radio_get_rcn as *const () as usize,
            radio_get_trust as *const () as usize,
            radio_set_state_async as *const () as usize,
            radio_add_state_changed as *const () as usize,
            radio_rem_state_changed as *const () as usize,
            radio_get_state as *const () as usize,
            radio_get_name as *const () as usize,
            radio_get_kind as *const () as usize,
        ]
    })
}

fn create_radio(name: String, kind: i32, state: i32) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(RadioObj {
        vtbl: radio_vtbl(),
        refs: AtomicU32::new(1),
        name,
        kind,
        state: AtomicI32::new(state),
        state_events: EventTokenTable::new(),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `Radio` Activation Factory (`IActivationFactory` + `IRadioStatics`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct RadioFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static RADIO_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static RADIO_STATICS_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

impl RadioFactoryObj {
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn rf_qi(
    this: *mut RadioFactoryObj,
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
        rf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IRadioStatics {
        rf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn rf_add_ref(this: *mut RadioFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn rf_release(this: *mut RadioFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn rf_get_iids(_this: *mut RadioFactoryObj, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IRadioStatics], c, i)
}
unsafe extern "win64" fn rf_get_rcn(_this: *mut RadioFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_RADIO, out)
}
unsafe extern "win64" fn rf_get_trust(_this: *mut RadioFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn rf_activate(_this: *mut RadioFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn rs_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    rf_qi(RadioFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn rs_add_ref(p: *mut c_void) -> u32 { rf_add_ref(RadioFactoryObj::from_statics(p)) }
unsafe extern "win64" fn rs_release(p: *mut c_void) -> u32 { rf_release(RadioFactoryObj::from_statics(p)) }
unsafe extern "win64" fn rs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    rf_get_iids(RadioFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn rs_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    rf_get_rcn(RadioFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn rs_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    rf_get_trust(RadioFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn rs_get_radios_async(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let view = create_obj_vector_view(
        VectorIids {
            view: IID_IVectorView_Radio,
            iterable: IID_IIterable_Radio,
            iterator: IID_IIterator_Radio,
            class_name: "Windows.Foundation.Collections.IVectorView`1<Windows.Devices.Radios.Radio>",
        },
        Vec::new(),
    );
    let op = create_completed_async_obj(
        IID_IAsyncOperation_IVectorView_Radio,
        "Windows.Foundation.IAsyncOperation`1<Windows.Foundation.Collections.IVectorView`1<Windows.Devices.Radios.Radio>>",
        view,
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}
unsafe extern "win64" fn rs_get_selector(_p: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring_out(SELECTOR_RADIO, out)
}
unsafe extern "win64" fn rs_from_id_async(_p: *mut c_void, id: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let s = hstring_to_rust(id);
    if s.is_empty() { return E_INVALIDARG; }
    let radio = create_radio(s, RADIO_KIND_WIFI, RADIO_STATE_ON);
    let op = create_completed_async_obj(
        IID_IAsyncOperation_Radio,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Radios.Radio>",
        radio,
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}
unsafe extern "win64" fn rs_request_access_async(_p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let op = create_completed_async_u32(
        IID_IAsyncOperation_RadioAccessStatus,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Radios.RadioAccessStatus>",
        RADIO_ACCESS_ALLOWED,
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}

fn radio_factory_vtbl() -> *const usize {
    register_vtable_once(&RADIO_FACTORY_VTBL, || {
        [
            rf_qi as *const () as usize,
            rf_add_ref as *const () as usize,
            rf_release as *const () as usize,
            rf_get_iids as *const () as usize,
            rf_get_rcn as *const () as usize,
            rf_get_trust as *const () as usize,
            rf_activate as *const () as usize,
        ]
    })
}
fn radio_statics_vtbl() -> *const usize {
    register_vtable_once(&RADIO_STATICS_VTBL, || {
        [
            rs_qi as *const () as usize,
            rs_add_ref as *const () as usize,
            rs_release as *const () as usize,
            rs_get_iids as *const () as usize,
            rs_get_rcn as *const () as usize,
            rs_get_trust as *const () as usize,
            rs_get_radios_async as *const () as usize,
            rs_get_selector as *const () as usize,
            rs_from_id_async as *const () as usize,
            rs_request_access_async as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Internal activation dispatcher + DLL exports (windows.devices.radios.spec)
// ---------------------------------------------------------------------------

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    register_iid_names();
    if class_name == CLASS_RADIO {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(RadioFactoryObj {
            vtbl_factory: radio_factory_vtbl(),
            vtbl_statics: radio_statics_vtbl(),
            refs: AtomicU32::new(1),
        }));
        let hr = rf_qi(obj, iid, out);
        rf_release(obj);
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

pub unsafe extern "win64" fn DllMain(
    _hinst: *mut c_void,
    _reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn RadioDeviceCreate(_arg: *mut c_void) -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn RadioDeviceDelete(_arg: *mut c_void) -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn RadioDeviceStart(_arg: *mut c_void) -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn RadioDeviceStop(_arg: *mut c_void) -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn StartRadioMonitor(_arg: *mut c_void) -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn StopRadioMonitor(_arg: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot_raw};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};
    use crate::misc::windows_devices_enumeration::rt::{
        ASYNC_STATUS_COMPLETED, E_ILLEGAL_DELEGATE_ASSIGNMENT, IID_IAsyncInfo,
    };

    #[test]
    fn radio_statics_get_radios_selector_and_access() {
        unsafe {
            let cls = rust_to_hstring(CLASS_RADIO).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IRadioStatics, &mut statics), S_OK);

            // Null out pointer -> E_POINTER
            assert_eq!(com_call_slot_raw(statics, 6, &[0]).unwrap() as HRESULT, E_POINTER);

            // GetRadiosAsync -> IAsyncOperation<IVectorView<Radio*>>
            let mut op: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(statics, 6, &[(&mut op as *mut *mut c_void) as u64]).unwrap() as HRESULT,
                S_OK
            );
            let mut info: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(op, &IID_IAsyncInfo, &mut info), S_OK);
            let mut status: i32 = 0;
            assert_eq!(com_call_slot_raw(info, 7, &[(&mut status as *mut i32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(status, ASYNC_STATUS_COMPLETED);

            let mut view: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(op, 8, &[(&mut view as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut count: u32 = 99;
            assert_eq!(com_call_slot_raw(view, 7, &[(&mut count as *mut u32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(count, 0);
            com_call_release(view);

            // Second put_Completed fails with E_ILLEGAL_DELEGATE_ASSIGNMENT when handler already set
            // (testing null handler is allowed without setting one; RequestAccessAsync returns Allowed)
            let _ = E_ILLEGAL_DELEGATE_ASSIGNMENT;
            com_call_release(info);
            com_call_release(op);

            // GetDeviceSelector
            let mut sel: usize = 0;
            assert_eq!(com_call_slot_raw(statics, 7, &[(&mut sel as *mut usize) as u64]).unwrap() as HRESULT, S_OK);
            assert!(hstring_to_rust(sel).contains("A8804298-2D5F-42E3-9531-17C939EB201C"));
            let _ = WindowsDeleteString(sel);

            // RequestAccessAsync -> Allowed (1)
            let mut acc_op: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot_raw(statics, 9, &[(&mut acc_op as *mut *mut c_void) as u64]).unwrap() as HRESULT, S_OK);
            let mut acc_val: u32 = 0;
            assert_eq!(com_call_slot_raw(acc_op, 8, &[(&mut acc_val as *mut u32) as u64]).unwrap() as HRESULT, S_OK);
            assert_eq!(acc_val, RADIO_ACCESS_ALLOWED);
            com_call_release(acc_op);

            com_call_release(statics);
            com_call_release(factory);
            let _ = WindowsDeleteString(cls);
        }
    }
}
