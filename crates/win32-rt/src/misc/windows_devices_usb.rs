// Ported from Wine 11.23 dlls/windows.devices.usb/ (LGPL-2.1-or-later)
//! `windows.devices.usb.dll`: WinRT `Windows.Devices.Usb` runtime.
//!
//! Exposes `DllGetActivationFactory`, `DllCanUnloadNow`, and `DllGetClassObject` for:
//! - `Windows.Devices.Usb.UsbDevice` (`IUsbDeviceStatics`)

use crate::com::{
    guid, name_iid, read_guid, register_vtable_once, write_null_out, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::{
    create_completed_async_obj, format_guid_upper, write_hstring_out, write_iids_out,
    write_trust_level, CLASS_E_CLASSNOTAVAILABLE,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IIDs & Constants (windows.devices.usb.idl)
// ---------------------------------------------------------------------------

pub const IID_IUsbDeviceStatics: Guid = guid("066b85a2-09b7-4446-8502-6fe6dcaa7309");
pub const IID_IUsbDeviceClass: Guid = guid("051942f9-845e-47eb-b12a-38f2f617afe7");
pub const IID_IAsyncOperation_UsbDevice: Guid = guid("2138c5ed-b71a-5166-9948-d55792748f5c");

const CLASS_USB_DEVICE: &str = "Windows.Devices.Usb.UsbDevice";
const WINUSB_INTERFACE_GUID: &str = "{DEE824EF-729B-4A0E-9C14-B7117D33A817}";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IUsbDeviceStatics, "IUsbDeviceStatics");
        name_iid(IID_IUsbDeviceClass, "IUsbDeviceClass");
    });
}

// ---------------------------------------------------------------------------
// `UsbDevice` Activation Factory (`IActivationFactory` + `IUsbDeviceStatics`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct UsbDeviceFactoryObj {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refs: AtomicU32,
}

static USB_FACTORY_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static USB_STATICS_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

impl UsbDeviceFactoryObj {
    unsafe fn from_statics(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_statics);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn usbf_qi(
    this: *mut UsbDeviceFactoryObj,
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
        usbf_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IUsbDeviceStatics {
        usbf_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn usbf_add_ref(this: *mut UsbDeviceFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn usbf_release(this: *mut UsbDeviceFactoryObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn usbf_get_iids(
    _this: *mut UsbDeviceFactoryObj,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IActivationFactory, IID_IUsbDeviceStatics], c, i)
}
unsafe extern "win64" fn usbf_get_rcn(_this: *mut UsbDeviceFactoryObj, out: *mut usize) -> HRESULT {
    write_hstring_out(CLASS_USB_DEVICE, out)
}
unsafe extern "win64" fn usbf_get_trust(_this: *mut UsbDeviceFactoryObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn usbf_activate(_this: *mut UsbDeviceFactoryObj, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn usbs_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    usbf_qi(UsbDeviceFactoryObj::from_statics(p), riid, ppv)
}
unsafe extern "win64" fn usbs_add_ref(p: *mut c_void) -> u32 {
    usbf_add_ref(UsbDeviceFactoryObj::from_statics(p))
}
unsafe extern "win64" fn usbs_release(p: *mut c_void) -> u32 {
    usbf_release(UsbDeviceFactoryObj::from_statics(p))
}
unsafe extern "win64" fn usbs_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    usbf_get_iids(UsbDeviceFactoryObj::from_statics(p), c, i)
}
unsafe extern "win64" fn usbs_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    usbf_get_rcn(UsbDeviceFactoryObj::from_statics(p), out)
}
unsafe extern "win64" fn usbs_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    usbf_get_trust(UsbDeviceFactoryObj::from_statics(p), out)
}
/// Win64 passes 16-byte `GUID class` by hidden pointer (`*const Guid`).
unsafe extern "win64" fn usbs_get_selector(
    _p: *mut c_void,
    vendor: u32,
    product: u32,
    class_guid: *const Guid,
    value: *mut usize,
) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(class_guid) else {
        return E_INVALIDARG;
    };
    let s = format!(
        "System.Devices.InterfaceClassGuid:=\"{}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True AND System.DeviceInterface.WinUsb.UsbVendorId:={} AND System.DeviceInterface.WinUsb.UsbProductId:={}",
        format_guid_upper(&g),
        vendor as i32,
        product as i32
    );
    write_hstring_out(&s, value)
}
/// Win64 passes 16-byte `GUID class` by hidden pointer (`*const Guid`).
unsafe extern "win64" fn usbs_get_selector_guid_only(
    _p: *mut c_void,
    class_guid: *const Guid,
    value: *mut usize,
) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(class_guid) else {
        return E_INVALIDARG;
    };
    let s = format!(
        "System.Devices.InterfaceClassGuid:=\"{}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True",
        format_guid_upper(&g)
    );
    write_hstring_out(&s, value)
}
unsafe extern "win64" fn usbs_get_selector_vid_pid_only(
    _p: *mut c_void,
    vendor: u32,
    product: u32,
    value: *mut usize,
) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    let s = format!(
        "System.Devices.InterfaceClassGuid:=\"{WINUSB_INTERFACE_GUID}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True AND System.DeviceInterface.WinUsb.UsbVendorId:={} AND System.DeviceInterface.WinUsb.UsbProductId:={}",
        vendor as i32,
        product as i32
    );
    write_hstring_out(&s, value)
}
unsafe extern "win64" fn usbs_get_class_selector(
    _p: *mut c_void,
    usb_class: *mut c_void,
    value: *mut usize,
) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    if usb_class.is_null() {
        return E_INVALIDARG;
    }
    let mut class_code: u8 = 0;
    let vtbl = std::ptr::read_unaligned(usb_class as *const *const usize);
    if !vtbl.is_null() {
        let get_cc = std::ptr::read_unaligned(vtbl.add(6));
        if get_cc != 0 {
            let _ = crate::call_guest8(
                get_cc,
                usb_class as u64,
                (&mut class_code as *mut u8) as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }
    let s = format!(
        "System.Devices.InterfaceClassGuid:=\"{WINUSB_INTERFACE_GUID}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True AND System.DeviceInterface.WinUsb.UsbClass:={class_code}"
    );
    write_hstring_out(&s, value)
}
unsafe extern "win64" fn usbs_from_id_async(
    _p: *mut c_void,
    id: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if hstring_to_rust(id).is_empty() {
        return E_INVALIDARG;
    }
    let op = create_completed_async_obj(
        IID_IAsyncOperation_UsbDevice,
        "Windows.Foundation.IAsyncOperation`1<Windows.Devices.Usb.UsbDevice>",
        std::ptr::null_mut(),
    );
    std::ptr::write_unaligned(out, op);
    S_OK
}

fn usb_factory_vtbl() -> *const usize {
    register_vtable_once(&USB_FACTORY_VTBL, || {
        [
            usbf_qi as *const () as usize,
            usbf_add_ref as *const () as usize,
            usbf_release as *const () as usize,
            usbf_get_iids as *const () as usize,
            usbf_get_rcn as *const () as usize,
            usbf_get_trust as *const () as usize,
            usbf_activate as *const () as usize,
        ]
    })
}
fn usb_statics_vtbl() -> *const usize {
    register_vtable_once(&USB_STATICS_VTBL, || {
        [
            usbs_qi as *const () as usize,
            usbs_add_ref as *const () as usize,
            usbs_release as *const () as usize,
            usbs_get_iids as *const () as usize,
            usbs_get_rcn as *const () as usize,
            usbs_get_trust as *const () as usize,
            usbs_get_selector as *const () as usize,
            usbs_get_selector_guid_only as *const () as usize,
            usbs_get_selector_vid_pid_only as *const () as usize,
            usbs_get_class_selector as *const () as usize,
            usbs_from_id_async as *const () as usize,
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
    if class_name == CLASS_USB_DEVICE {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(UsbDeviceFactoryObj {
            vtbl_factory: usb_factory_vtbl(),
            vtbl_statics: usb_statics_vtbl(),
            refs: AtomicU32::new(1),
        }));
        let hr = usbf_qi(obj, iid, out);
        usbf_release(obj);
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
    fn usb_device_selectors_match_windows_aqs_format() {
        unsafe {
            let cls = rust_to_hstring(CLASS_USB_DEVICE).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut factory), S_OK);
            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(factory, &IID_IUsbDeviceStatics, &mut statics), S_OK);

            // Null output -> E_INVALIDARG (matches Wine conformance test)
            assert_eq!(
                com_call_slot_raw(statics, 8, &[5, 10, 0]).unwrap() as HRESULT,
                E_INVALIDARG
            );

            let mut out: usize = 0;
            assert_eq!(
                com_call_slot_raw(statics, 8, &[0x054C, 0x0CE6, (&mut out as *mut usize) as u64]).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                hstring_to_rust(out),
                "System.Devices.InterfaceClassGuid:=\"{DEE824EF-729B-4A0E-9C14-B7117D33A817}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True AND System.DeviceInterface.WinUsb.UsbVendorId:=1356 AND System.DeviceInterface.WinUsb.UsbProductId:=3302"
            );
            let _ = WindowsDeleteString(out);

            // GetDeviceSelector with explicit GUID
            let g = guid("11112222-3333-4444-5555-666677778888");
            let mut out2: usize = 0;
            assert_eq!(
                com_call_slot_raw(
                    statics,
                    6,
                    &[1, 2, (&g as *const Guid) as u64, (&mut out2 as *mut usize) as u64],
                ).unwrap() as HRESULT,
                S_OK
            );
            assert!(hstring_to_rust(out2).contains("{11112222-3333-4444-5555-666677778888}"));
            let _ = WindowsDeleteString(out2);

            // GetDeviceSelectorGuidOnly
            let mut out3: usize = 0;
            assert_eq!(
                com_call_slot_raw(
                    statics,
                    7,
                    &[(&g as *const Guid) as u64, (&mut out3 as *mut usize) as u64],
                ).unwrap() as HRESULT,
                S_OK
            );
            assert_eq!(
                hstring_to_rust(out3),
                "System.Devices.InterfaceClassGuid:=\"{11112222-3333-4444-5555-666677778888}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True"
            );
            let _ = WindowsDeleteString(out3);

            com_call_release(statics);
            com_call_release(factory);
            let _ = WindowsDeleteString(cls);
        }
    }
}
