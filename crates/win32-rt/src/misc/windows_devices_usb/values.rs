//! USB value objects. No I/O or permission to open a physical device is required.
//! ABI reference: Wine 12.0-rc2 include/windows.devices.usb.idl,
//! Copyright (C) 2023 Mohamad Al-Jaf, LGPL-2.1-or-later.
//! Setup packet layout follows USB 2.0, section 9.3 and Windows.Devices.Usb.winmd.

use super::*;
use crate::com::{com_add_ref, com_call_qi, com_call_slot, com_release, qi_helper, ComObj, ComPtr};
use crate::misc::windows_devices_enumeration::rt::create_reference_u8;
use crate::misc::windows_storage::{create_buffer, IID_IBufferByteAccess};
use std::sync::atomic::AtomicU8;
use std::sync::{Arc, Mutex};

const DEVICE_CLASS: &str = "Windows.Devices.Usb.UsbDeviceClass";
const CONTROL: &str = "Windows.Devices.Usb.UsbControlRequestType";
const PACKET: &str = "Windows.Devices.Usb.UsbSetupPacket";
const CONFIG: &str = "Windows.Devices.Usb.UsbConfigurationDescriptor";
const INTERFACE: &str = "Windows.Devices.Usb.UsbInterfaceDescriptor";
const IID_CONTROL: Guid = guid("8e9465a6-d73d-46de-94be-aae7f07c0f5c");
const IID_PACKET: Guid = guid("104ba132-c78f-4c51-b654-e49d02f2cb03");
const IID_PACKET_FACTORY: Guid = guid("c9257d50-1b2e-4a41-a2a7-338f0cef3c14");
const IID_CONFIG: Guid = guid("f2176d92-b442-407a-8207-7d646c0385f3");
const IID_CONFIG_STATICS: Guid = guid("424ced93-e740-40a1-92bd-da120ea04914");
const IID_INTERFACE: Guid = guid("199670c7-b7ee-4f90-8cd5-94a2e257598a");
const IID_INTERFACE_STATICS: Guid = guid("e34a9ff5-77d6-48b6-b0be-16c6422316fe");

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Factory {
    Device,
    Class,
    Control,
    Packet,
    Configuration,
    Interface,
}

impl Factory {
    pub(super) fn lookup(name: &str) -> Option<Self> {
        Some(match name {
            CLASS_USB_DEVICE => Self::Device,
            DEVICE_CLASS => Self::Class,
            CONTROL => Self::Control,
            PACKET => Self::Packet,
            CONFIG => Self::Configuration,
            INTERFACE => Self::Interface,
            _ => return None,
        })
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Device => CLASS_USB_DEVICE,
            Self::Class => DEVICE_CLASS,
            Self::Control => CONTROL,
            Self::Packet => PACKET,
            Self::Configuration => CONFIG,
            Self::Interface => INTERFACE,
        }
    }

    pub(super) fn statics_iid(self) -> Option<Guid> {
        match self {
            Self::Device => Some(IID_IUsbDeviceStatics),
            Self::Class | Self::Control => None,
            Self::Packet => Some(IID_PACKET_FACTORY),
            Self::Configuration => Some(IID_CONFIG_STATICS),
            Self::Interface => Some(IID_INTERFACE_STATICS),
        }
    }

    pub(super) fn statics_vtbl(self) -> *const usize {
        static PKT: OnceLock<[usize; 7]> = OnceLock::new();
        static PARSE: OnceLock<[usize; 8]> = OnceLock::new();
        match self {
            Self::Device => usb_statics_vtbl(),
            Self::Class | Self::Control => std::ptr::null(),
            Self::Packet => register_vtable_once(&PKT, || {
                [
                    usbs_qi as *const () as usize,
                    usbs_add_ref as *const () as usize,
                    usbs_release as *const () as usize,
                    usbs_get_iids as *const () as usize,
                    usbs_get_rcn as *const () as usize,
                    usbs_get_trust as *const () as usize,
                    packet_from_buffer as *const () as usize,
                ]
            }),
            Self::Configuration | Self::Interface => register_vtable_once(&PARSE, || {
                [
                    usbs_qi as *const () as usize,
                    usbs_add_ref as *const () as usize,
                    usbs_release as *const () as usize,
                    usbs_get_iids as *const () as usize,
                    usbs_get_rcn as *const () as usize,
                    usbs_get_trust as *const () as usize,
                    try_parse as *const () as usize,
                    parse as *const () as usize,
                ]
            }),
        }
    }

    pub(super) unsafe fn activate(self, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        write_null_out(out);
        let value = match self {
            Self::Class => new_value(DeviceClass {
                class: AtomicU8::new(0),
                optional: [AtomicU32::new(UNSET), AtomicU32::new(UNSET)],
            }),
            Self::Control => new_value(Control(AtomicU8::new(0))),
            Self::Packet => new_value(Packet::from_bytes([0; 8])),
            _ => return E_NOTIMPL,
        };
        write(out, value)
    }
}

unsafe fn write<T>(out: *mut T, value: T) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, value);
    S_OK
}

unsafe fn read_property<T: Default>(obj: *mut c_void, slot: usize) -> Result<T, HRESULT> {
    let mut result = T::default();
    let hr = com_call_slot(obj, slot, (&mut result as *mut T) as u64, 0, 0);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(result)
    }
}

trait Value {
    const IID: Guid;
    const NAME: &'static str;
    fn vtable() -> *const usize;
}

struct Counted<T>(T);
impl<T> Drop for Counted<T> {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type Obj<T> = ComObj<Counted<T>>;

fn new_value<T: Value>(data: T) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(T::vtable(), Counted(data)).cast()
}

unsafe extern "win64" fn query<T: Value>(
    this: *mut Obj<T>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[IID_IInspectable, IID_IAgileObject, T::IID],
    )
}
unsafe extern "win64" fn iids<T: Value>(
    _: *mut Obj<T>,
    count: *mut u32,
    out: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[T::IID], count, out)
}
unsafe extern "win64" fn class_name<T: Value>(_: *mut Obj<T>, out: *mut usize) -> HRESULT {
    write_hstring_out(T::NAME, out)
}

macro_rules! value_type {
    ($ty:ty, $iid:ident, $name:ident, $slots:expr, $($method:expr),+ $(,)?) => {
        impl Value for $ty {
            const IID: Guid = $iid;
            const NAME: &'static str = $name;
            fn vtable() -> *const usize {
                static VT: OnceLock<[usize; $slots]> = OnceLock::new();
                register_vtable_once(&VT, || [
                    query::<Self> as *const () as usize,
                    com_add_ref::<Counted<Self>> as *const () as usize,
                    com_release::<Counted<Self>> as *const () as usize,
                    iids::<Self> as *const () as usize,
                    class_name::<Self> as *const () as usize,
                    usbf_get_trust as *const () as usize,
                    $( $method as *const () as usize, )+
                ])
            }
        }
    };
}

// IReference<Byte> projects to a nullable byte. Zero and null are independent.
const UNSET: u32 = 256;
struct DeviceClass {
    class: AtomicU8,
    optional: [AtomicU32; 2],
}
value_type!(
    DeviceClass,
    IID_IUsbDeviceClass,
    DEVICE_CLASS,
    12,
    get_class,
    put_class,
    get_optional::<0>,
    put_optional::<0>,
    get_optional::<1>,
    put_optional::<1>
);
unsafe extern "win64" fn get_class(this: *mut Obj<DeviceClass>, out: *mut u8) -> HRESULT {
    write(out, (*this).inner.0.class.load(Ordering::Acquire))
}
unsafe extern "win64" fn put_class(this: *mut Obj<DeviceClass>, value: u8) -> HRESULT {
    (*this).inner.0.class.store(value, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn get_optional<const I: usize>(
    this: *mut Obj<DeviceClass>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let code = (*this).inner.0.optional[I].load(Ordering::Acquire);
    write(
        out,
        if code == UNSET {
            std::ptr::null_mut()
        } else {
            create_reference_u8(code as u8)
        },
    )
}
unsafe extern "win64" fn put_optional<const I: usize>(
    this: *mut Obj<DeviceClass>,
    value: *mut c_void,
) -> HRESULT {
    let code = if value.is_null() {
        UNSET
    } else {
        match read_property::<u8>(value, 6) {
            Ok(code) => u32::from(code),
            Err(hr) => return hr,
        }
    };
    (*this).inner.0.optional[I].store(code, Ordering::Release);
    S_OK
}

pub(super) unsafe fn class_filter(class: *mut c_void) -> Result<String, HRESULT> {
    let code: u8 = read_property(class, 6)?;
    let mut selector = format!(
        "System.Devices.InterfaceClassGuid:=\"{WINUSB_INTERFACE_GUID}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True AND System.DeviceInterface.WinUsb.UsbClass:={code}"
    );
    for (slot, key) in [(8, "UsbSubClass"), (10, "UsbProtocol")] {
        if let Some(reference) = ComPtr::from_raw(read_property(class, slot)?) {
            let value: u8 = read_property(reference.as_ptr(), 6)?;
            selector.push_str(&format!(
                " AND System.DeviceInterface.WinUsb.{key}:={value}"
            ));
        }
    }
    Ok(selector)
}

// bmRequestType packs direction, transfer type and recipient into 1:2:5 bits.
struct Control(AtomicU8);
value_type!(
    Control,
    IID_CONTROL,
    CONTROL,
    14,
    get_field::<7, 1>,
    put_field::<7, 1, 1>,
    get_field::<5, 3>,
    put_field::<5, 3, 2>,
    get_field::<0, 31>,
    put_field::<0, 31, 4>,
    get_byte,
    put_byte
);
unsafe extern "win64" fn get_field<const SHIFT: u8, const MASK: u8>(
    this: *mut Obj<Control>,
    out: *mut i32,
) -> HRESULT {
    let raw = (*this).inner.0 .0.load(Ordering::Acquire);
    write(out, i32::from((raw >> SHIFT) & MASK))
}
unsafe extern "win64" fn put_field<const SHIFT: u8, const MASK: u8, const MAX: u8>(
    this: *mut Obj<Control>,
    value: i32,
) -> HRESULT {
    if !(0..=i32::from(MAX)).contains(&value) {
        return E_INVALIDARG;
    }
    let _ = (*this)
        .inner
        .0
         .0
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
            Some((old & !(MASK << SHIFT)) | ((value as u8) << SHIFT))
        });
    S_OK
}
unsafe extern "win64" fn get_byte(this: *mut Obj<Control>, out: *mut u8) -> HRESULT {
    write(out, (*this).inner.0 .0.load(Ordering::Acquire))
}
unsafe extern "win64" fn put_byte(this: *mut Obj<Control>, value: u8) -> HRESULT {
    (*this).inner.0 .0.store(value, Ordering::Release);
    S_OK
}

struct Packet {
    control: Mutex<Arc<ComPtr>>,
    request: AtomicU8,
    words: [AtomicU32; 3],
}
impl Packet {
    unsafe fn from_bytes(bytes: [u8; 8]) -> Self {
        let control = new_value(Control(AtomicU8::new(bytes[0])));
        Self {
            control: Mutex::new(Arc::new(ComPtr::from_raw(control).unwrap())),
            request: AtomicU8::new(bytes[1]),
            words: std::array::from_fn(|i| {
                AtomicU32::new(u16::from_le_bytes([bytes[2 + 2 * i], bytes[3 + 2 * i]]) as u32)
            }),
        }
    }
}
value_type!(
    Packet,
    IID_PACKET,
    PACKET,
    16,
    get_control,
    put_control,
    get_request,
    put_request,
    get_word::<0>,
    put_word::<0>,
    get_word::<1>,
    put_word::<1>,
    get_word::<2>,
    put_word::<2>
);
unsafe extern "win64" fn get_control(this: *mut Obj<Packet>, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // Guest AddRef/Release can re-enter the same packet. Do both outside the lock.
    let control = (*this).inner.0.control.lock().unwrap().clone();
    write(out, control.as_ref().clone().into_raw())
}
unsafe extern "win64" fn put_control(this: *mut Obj<Packet>, value: *mut c_void) -> HRESULT {
    let Some(control) = ComPtr::retain(value) else {
        return E_INVALIDARG;
    };
    let old = std::mem::replace(
        &mut *(*this).inner.0.control.lock().unwrap(),
        Arc::new(control),
    );
    drop(old);
    S_OK
}
unsafe extern "win64" fn get_request(this: *mut Obj<Packet>, out: *mut u8) -> HRESULT {
    write(out, (*this).inner.0.request.load(Ordering::Acquire))
}
unsafe extern "win64" fn put_request(this: *mut Obj<Packet>, value: u8) -> HRESULT {
    (*this).inner.0.request.store(value, Ordering::Release);
    S_OK
}
unsafe extern "win64" fn get_word<const I: usize>(
    this: *mut Obj<Packet>,
    out: *mut u32,
) -> HRESULT {
    write(out, (*this).inner.0.words[I].load(Ordering::Acquire))
}
unsafe extern "win64" fn put_word<const I: usize>(this: *mut Obj<Packet>, value: u32) -> HRESULT {
    if value > u16::MAX as u32 {
        return E_INVALIDARG;
    }
    (*this).inner.0.words[I].store(value, Ordering::Release);
    S_OK
}

unsafe fn buffer_bytes<const N: usize>(buffer: *mut c_void) -> Result<[u8; N], HRESULT> {
    if buffer.is_null() {
        return Err(E_INVALIDARG);
    }
    let len: u32 = read_property(buffer, 7)?;
    if len as usize != N || read_property::<u32>(buffer, 6)? < len {
        return Err(E_INVALIDARG);
    }
    let mut access = std::ptr::null_mut();
    let hr = com_call_qi(buffer, &IID_IBufferByteAccess, &mut access);
    if hr < 0 {
        return Err(hr);
    }
    let access = ComPtr::from_raw(access).ok_or(E_NOINTERFACE)?;
    let data: *const u8 = read_property(access.as_ptr(), 3)?;
    if data.is_null() {
        return Err(E_POINTER);
    }
    Ok(std::ptr::read_unaligned(data.cast()))
}
unsafe extern "win64" fn packet_from_buffer(
    _: *mut c_void,
    buffer: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match buffer_bytes(buffer) {
        Ok(bytes) => write(out, new_value(Packet::from_bytes(bytes))),
        Err(hr) => hr,
    }
}

// Both standard descriptors are nine bytes. Read through IUsbDescriptor and
// IBuffer, so a guest-supplied descriptor needs no knowledge of our layout.
struct Configuration([u8; 9]);
struct Interface([u8; 9]);
value_type!(
    Configuration,
    IID_CONFIG,
    CONFIG,
    10,
    config_value,
    max_power,
    config_flag::<0x40>,
    config_flag::<0x20>
);
value_type!(
    Interface,
    IID_INTERFACE,
    INTERFACE,
    11,
    interface_byte::<5>,
    interface_byte::<6>,
    interface_byte::<7>,
    interface_byte::<3>,
    interface_byte::<2>
);
unsafe extern "win64" fn config_value(this: *mut Obj<Configuration>, out: *mut u8) -> HRESULT {
    write(out, (*this).inner.0 .0[5])
}
unsafe extern "win64" fn max_power(this: *mut Obj<Configuration>, out: *mut u32) -> HRESULT {
    write(out, u32::from((*this).inner.0 .0[8]) * 2)
}
unsafe extern "win64" fn config_flag<const MASK: u8>(
    this: *mut Obj<Configuration>,
    out: *mut u8,
) -> HRESULT {
    write(out, u8::from((*this).inner.0 .0[7] & MASK != 0))
}
unsafe extern "win64" fn interface_byte<const OFFSET: usize>(
    this: *mut Obj<Interface>,
    out: *mut u8,
) -> HRESULT {
    write(out, (*this).inner.0 .0[OFFSET])
}

unsafe fn parse_descriptor(
    kind: Factory,
    descriptor: *mut c_void,
) -> Result<Option<*mut c_void>, HRESULT> {
    if descriptor.is_null() {
        return Err(E_INVALIDARG);
    }
    let expected = if kind == Factory::Configuration { 2 } else { 4 };
    if read_property::<u8>(descriptor, 6)? != 9 || read_property::<u8>(descriptor, 7)? != expected {
        return Ok(None);
    }
    let buffer = ComPtr::from_raw(create_buffer(9, &[])?).ok_or(E_OUTOFMEMORY)?;
    let hr = com_call_slot(descriptor, 8, buffer.as_ptr() as u64, 0, 0);
    if hr < 0 {
        return Err(hr);
    }
    let bytes = buffer_bytes::<9>(buffer.as_ptr())?;
    if bytes[0] != 9 || bytes[1] != expected {
        return Ok(None);
    }
    if kind == Factory::Configuration {
        if u16::from_le_bytes([bytes[2], bytes[3]]) < 9 {
            return Ok(None);
        }
        Ok(Some(new_value(Configuration(bytes))))
    } else {
        Ok(Some(new_value(Interface(bytes))))
    }
}
unsafe extern "win64" fn try_parse(
    this: *mut c_void,
    descriptor: *mut c_void,
    out: *mut *mut c_void,
    success: *mut u8,
) -> HRESULT {
    if out.is_null() || success.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    std::ptr::write_unaligned(success, 0);
    let kind = (*UsbDeviceFactoryObj::from_statics(this)).kind;
    match parse_descriptor(kind, descriptor) {
        Ok(Some(value)) => {
            std::ptr::write_unaligned(success, 1);
            write(out, value)
        }
        Ok(None) => S_OK,
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn parse(
    this: *mut c_void,
    descriptor: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    let mut success = 0;
    let hr = try_parse(this, descriptor, out, &mut success);
    if hr >= 0 && success == 0 {
        E_INVALIDARG
    } else {
        hr
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    unsafe fn factory(name: &str, iid: Guid) -> ComPtr {
        let name = rust_to_hstring(name).unwrap();
        let mut raw = std::ptr::null_mut();
        assert_eq!(DllGetActivationFactory(name, &mut raw), S_OK);
        WindowsDeleteString(name);
        let factory = ComPtr::from_raw(raw).unwrap();
        let interface = factory.query_interface(&iid).unwrap();
        assert_eq!(
            interface.query_interface(&IID_IUnknown).unwrap().as_ptr(),
            raw
        );
        interface
    }

    unsafe fn activate(name: &str, iid: Guid) -> ComPtr {
        let factory = factory(name, IID_IActivationFactory);
        let raw = read_property::<*mut c_void>(factory.as_ptr(), 6).unwrap();
        let value = ComPtr::from_raw(raw).unwrap();
        assert_eq!(value.query_interface(&iid).unwrap().as_ptr(), raw);
        let actual = read_property::<usize>(raw, 4).unwrap();
        assert_eq!(hstring_to_rust(actual), name);
        WindowsDeleteString(actual);
        value
    }

    #[test]
    fn usb_class_filter_distinguishes_absent_and_zero_codes_and_propagates_errors() {
        unsafe {
            let statics = factory(CLASS_USB_DEVICE, IID_IUsbDeviceStatics);
            let class = activate(DEVICE_CLASS, IID_IUsbDeviceClass);
            assert_eq!(com_call_slot(class.as_ptr(), 7, 0xfe, 0, 0), S_OK);
            let mut out = 0;
            let mut selector = |c: *mut c_void| {
                let hr = com_call_slot(
                    statics.as_ptr(),
                    9,
                    c as u64,
                    (&mut out as *mut usize) as u64,
                    0,
                );
                if hr < 0 {
                    assert_eq!(out, 0);
                    return Err(hr);
                }
                let s = hstring_to_rust(out);
                WindowsDeleteString(out);
                Ok(s)
            };
            assert!(selector(class.as_ptr())
                .unwrap()
                .ends_with(".UsbClass:=254"));
            for (slot, value) in [(9, 0), (11, 9)] {
                let byte = ComPtr::from_raw(create_reference_u8(value)).unwrap();
                assert_eq!(
                    com_call_slot(class.as_ptr(), slot, byte.as_ptr() as u64, 0, 0),
                    S_OK
                );
            }
            let s = selector(class.as_ptr()).unwrap();
            assert!(s.ends_with(".UsbClass:=254 AND System.DeviceInterface.WinUsb.UsbSubClass:=0 AND System.DeviceInterface.WinUsb.UsbProtocol:=9"));
            assert_eq!(com_call_slot(class.as_ptr(), 11, 0, 0, 0), S_OK);
            assert!(selector(class.as_ptr())
                .unwrap()
                .ends_with(".UsbSubClass:=0"));
            assert_eq!(selector(std::ptr::null_mut()), Err(E_INVALIDARG));
            let mut broken = Descriptor::new([0; 9]);
            broken.failure = E_FAIL;
            assert_eq!(selector(broken.ptr()), Err(E_FAIL));
            assert_eq!(
                com_call_slot(class.as_ptr(), 9, broken.ptr() as u64, 0, 0),
                E_FAIL
            );
            assert!(selector(class.as_ptr())
                .unwrap()
                .ends_with(".UsbSubClass:=0"));
        }
    }

    #[test]
    fn setup_packet_decodes_exact_length_little_endian_and_retains_request_type() {
        unsafe {
            let before = LIVE_OBJECTS.load(Ordering::Acquire);
            let factory = factory(PACKET, IID_PACKET_FACTORY);
            let mut raw = std::ptr::null_mut::<c_void>();
            let bytes = [0xa1, 0x07, 0x78, 0x56, 0x34, 0x12, 0xcd, 0xab, 0];
            for size in [7, 9, 8] {
                let buffer = ComPtr::from_raw(create_buffer(16, &bytes[..size]).unwrap()).unwrap();
                let hr = com_call_slot(
                    factory.as_ptr(),
                    6,
                    buffer.as_ptr() as u64,
                    (&mut raw as *mut *mut c_void) as u64,
                    0,
                );
                if size == 8 {
                    assert_eq!(hr, S_OK);
                } else {
                    assert_eq!(hr, E_INVALIDARG);
                    assert!(raw.is_null());
                }
            }
            let packet = ComPtr::from_raw(raw).unwrap();
            let control = ComPtr::from_raw(read_property(raw, 6).unwrap()).unwrap();
            for (slot, expected) in [(6, 1), (8, 1), (10, 1)] {
                assert_eq!(read_property::<i32>(control.as_ptr(), slot), Ok(expected));
            }
            assert_eq!(read_property::<u8>(raw, 8), Ok(7));
            for (slot, expected) in [(10, 0x5678), (12, 0x1234), (14, 0xabcd)] {
                let mut guard = [0x55u8; 6];
                assert_eq!(
                    com_call_slot(raw, slot, guard.as_mut_ptr().add(1) as u64, 0, 0),
                    S_OK
                );
                assert_eq!(
                    std::ptr::read_unaligned(guard.as_ptr().add(1).cast::<u32>()),
                    expected
                );
                assert_eq!((guard[0], guard[5]), (0x55, 0x55));
                assert_eq!(com_call_slot(raw, slot + 1, 0x10000, 0, 0), E_INVALIDARG);
                assert_eq!(read_property::<u32>(raw, slot), Ok(expected));
                assert_eq!(com_call_slot(raw, slot + 1, 0xffff, 0, 0), S_OK);
                assert_eq!(read_property::<u32>(raw, slot), Ok(0xffff));
            }
            assert_eq!(com_call_slot(control.as_ptr(), 9, 2, 0, 0), S_OK);
            assert_eq!(com_call_slot(control.as_ptr(), 11, 2, 0, 0), S_OK);
            assert_eq!(com_call_slot(control.as_ptr(), 7, 7, 0, 0), E_INVALIDARG);
            assert_eq!(read_property::<u8>(control.as_ptr(), 12), Ok(0xc2));
            let replacement = activate(CONTROL, IID_CONTROL);
            assert_eq!(
                com_call_slot(raw, 7, replacement.as_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(com_call_slot(replacement.as_ptr(), 13, 0x80, 0, 0), S_OK);
            drop(replacement);
            let current = ComPtr::from_raw(read_property(raw, 6).unwrap()).unwrap();
            assert_eq!(read_property::<u8>(current.as_ptr(), 12), Ok(0x80));
            assert_eq!(com_call_slot(raw, 7, 0, 0, 0), E_INVALIDARG);
            drop((current, control, packet, factory));
            assert_eq!(LIVE_OBJECTS.load(Ordering::Acquire), before);
        }
    }

    #[repr(C)]
    struct Descriptor {
        vtable: *const usize,
        bytes: [u8; 9],
        failure: HRESULT,
    }
    impl Descriptor {
        fn new(bytes: [u8; 9]) -> Self {
            static VT: OnceLock<[usize; 9]> = OnceLock::new();
            let vtable = register_vtable_once(&VT, || {
                [
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    length as *const () as usize,
                    kind as *const () as usize,
                    read as *const () as usize,
                ]
            });
            Self {
                vtable,
                bytes,
                failure: S_OK,
            }
        }
        fn ptr(&mut self) -> *mut c_void {
            (self as *mut Self).cast()
        }
    }
    unsafe extern "win64" fn length(this: *mut Descriptor, out: *mut u8) -> HRESULT {
        if (*this).failure < 0 {
            return (*this).failure;
        }
        write(out, (*this).bytes[0])
    }
    unsafe extern "win64" fn kind(this: *mut Descriptor, out: *mut u8) -> HRESULT {
        write(out, (*this).bytes[1])
    }
    unsafe extern "win64" fn read(this: *mut Descriptor, buffer: *mut c_void) -> HRESULT {
        let mut raw = std::ptr::null_mut();
        let hr = com_call_qi(buffer, &IID_IBufferByteAccess, &mut raw);
        if hr < 0 {
            return hr;
        }
        let access = ComPtr::from_raw(raw).unwrap();
        let data: *mut u8 = read_property(access.as_ptr(), 3).unwrap();
        std::ptr::copy_nonoverlapping((*this).bytes.as_ptr(), data, 9);
        com_call_slot(buffer, 8, 9, 0, 0)
    }

    #[test]
    fn descriptor_factories_parse_through_ibuffer_and_reject_wrong_types() {
        unsafe {
            let mut configuration = Descriptor::new([9, 2, 32, 0, 1, 9, 0, 0xa0, 125]);
            let mut interface = Descriptor::new([9, 4, 8, 1, 2, 3, 4, 5, 0]);
            let configs = factory(CONFIG, IID_CONFIG_STATICS);
            let interfaces = factory(INTERFACE, IID_INTERFACE_STATICS);
            let mut raw = std::ptr::null_mut::<c_void>();
            let output = (&mut raw as *mut *mut c_void) as u64;
            let mut success = 0u8;
            let flag = (&mut success as *mut u8) as u64;
            assert_eq!(
                com_call_slot(
                    configs.as_ptr(),
                    6,
                    configuration.ptr() as u64,
                    output,
                    flag
                ),
                S_OK
            );
            assert_eq!(success, 1);
            let config = ComPtr::from_raw(raw).unwrap();
            assert_eq!(config.query_interface(&IID_CONFIG).unwrap().as_ptr(), raw);
            assert_eq!(read_property::<u8>(raw, 6), Ok(9));
            assert_eq!(read_property::<u32>(raw, 7), Ok(250));
            assert_eq!(read_property::<u8>(raw, 8), Ok(0));
            assert_eq!(read_property::<u8>(raw, 9), Ok(1));
            assert_eq!(
                com_call_slot(configs.as_ptr(), 6, interface.ptr() as u64, output, flag),
                S_OK
            );
            assert!(raw.is_null());
            assert_eq!(success, 0);
            assert_eq!(
                com_call_slot(
                    interfaces.as_ptr(),
                    7,
                    configuration.ptr() as u64,
                    output,
                    0
                ),
                E_INVALIDARG
            );
            assert!(raw.is_null());
            assert_eq!(
                com_call_slot(interfaces.as_ptr(), 7, interface.ptr() as u64, output, 0),
                S_OK
            );
            let parsed = ComPtr::from_raw(raw).unwrap();
            assert_eq!(
                parsed.query_interface(&IID_INTERFACE).unwrap().as_ptr(),
                raw
            );
            for (slot, expected) in [(6, 3), (7, 4), (8, 5), (9, 1), (10, 8)] {
                assert_eq!(read_property::<u8>(raw, slot), Ok(expected));
            }
            configuration.bytes[2] = 7;
            assert_eq!(
                com_call_slot(
                    configs.as_ptr(),
                    6,
                    configuration.ptr() as u64,
                    output,
                    flag
                ),
                S_OK
            );
            assert!(raw.is_null());
            assert_eq!(success, 0);
            interface.failure = E_FAIL;
            assert_eq!(
                com_call_slot(interfaces.as_ptr(), 7, interface.ptr() as u64, output, 0),
                E_FAIL
            );
            assert!(raw.is_null());
        }
    }
}
