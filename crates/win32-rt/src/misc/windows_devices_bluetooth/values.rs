//! Bluetooth value classes. These conversions are local and never discover,
//! open or create Bluetooth devices.
//!
//! ABI references: Wine 12.0-rc2 include/windows.devices.bluetooth.idl
//! (Copyright (C) 2023 Mohamad Al-Jaf) and windows.devices.bluetooth.rfcomm.idl
//! (Copyright 2025 Vibhav Pant), LGPL-2.1-or-later. Additional interfaces
//! follow Windows.Devices.Bluetooth.winmd. Assigned numbers and bit fields
//! follow the Windows SDK bthdef.h and bthledef.h.

mod assigned;

use super::*;
use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
use crate::misc::windows_devices_enumeration::rt::format_guid_upper;

const CLASS: &str = "Windows.Devices.Bluetooth.BluetoothClassOfDevice";
const APPEARANCE: &str = "Windows.Devices.Bluetooth.BluetoothLEAppearance";
const UUID_HELPER: &str = "Windows.Devices.Bluetooth.BluetoothUuidHelper";
const RFCOMM: &str = "Windows.Devices.Bluetooth.Rfcomm.RfcommServiceId";
const IID_CLASS: Guid = guid("d640227e-d7d7-4661-9454-65039ca17a2b");
const IID_CLASS_STATICS: Guid = guid("e46135bd-0fa2-416c-91b4-c1e48ca061c1");
const IID_APPEARANCE: Guid = guid("5d2079f2-66a8-4258-985e-02b4d9509f18");
const IID_APPEARANCE_STATICS: Guid = guid("a193c0c7-4504-4f4a-9ba5-cd1054e5e065");
const IID_UUID_HELPER_STATICS: Guid = guid("17df0cd8-cf74-4b21-afe6-f57a11bcdea0");
const IID_RFCOMM: Guid = guid("22629204-7e02-4017-8136-da1b6a1b9bbf");
const IID_RFCOMM_STATICS: Guid = guid("2a179eba-a975-46e3-b56b-08ffd783a5fe");
// pinterface({61c17706-2d65-11e0-9ae8-d48564015472};u4)
const IID_UINT32: Guid = guid("513ef3af-e784-5325-a91e-97c2b8111cf3");
const BASE: Guid = guid("00000000-0000-1000-8000-00805f9b34fb");

macro_rules! statics {
    ($size:expr, $($method:expr),+ $(,)?) => {{
        static TABLE: OnceLock<[usize; $size]> = OnceLock::new();
        register_vtable_once(&TABLE, || [
            btds_qi::<false> as *const () as usize,
            btds_add_ref::<false> as *const () as usize,
            btds_release::<false> as *const () as usize,
            btds_get_iids::<false> as *const () as usize,
            btds_get_rcn::<false> as *const () as usize,
            btds_get_trust::<false> as *const () as usize,
            $( $method as *const () as usize, )+
        ])
    }};
}

pub(super) unsafe fn factory(
    name: &str,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    let (class_name, statics_iid, vtbl_statics) = match name {
        CLASS_BT_DEVICE => (
            CLASS_BT_DEVICE,
            IID_IBluetoothDeviceStatics,
            btd_statics_vtbl(),
        ),
        CLASS => (
            CLASS,
            IID_CLASS_STATICS,
            statics!(8, class_from_raw, class_from_parts),
        ),
        APPEARANCE => (
            APPEARANCE,
            IID_APPEARANCE_STATICS,
            statics!(8, appearance_from_raw, appearance_from_parts),
        ),
        UUID_HELPER => (
            UUID_HELPER,
            IID_UUID_HELPER_STATICS,
            statics!(8, from_short_id, try_get_short_id),
        ),
        RFCOMM => (
            RFCOMM,
            IID_RFCOMM_STATICS,
            statics!(
                14,
                service_from_uuid,
                service_from_short_id,
                service::<0x1101>,
                service::<0x1105>,
                service::<0x1106>,
                service::<0x112e>,
                service::<0x112f>,
                service::<0x1202>
            ),
        ),
        _ => assigned::primary(name)?,
    };
    let second = assigned::secondary(name);
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(BtDeviceFactoryObj {
        vtbl_factory: btd_factory_vtbl(),
        vtbl_statics,
        vtbl_statics2: second.map_or(std::ptr::null(), |(_, table)| table),
        statics2_iid: second.map(|(iid, _)| iid),
        refs: AtomicU32::new(1),
        class_name,
        statics_iid,
    }));
    let hr = btdf_qi(obj, iid, out);
    btdf_release(obj);
    Some(hr)
}

struct Value<T> {
    name: &'static str,
    iid: Guid,
    value: T,
}
impl<T> Drop for Value<T> {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type Obj<T> = ComObj<Value<T>>;

unsafe fn write<T>(out: *mut T, value: T) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, value);
    S_OK
}
unsafe fn create<T>(
    table: *const usize,
    name: &'static str,
    iid: Guid,
    value: T,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    write(out, ComObj::new(table, Value { name, iid, value }).cast())
}
unsafe extern "win64" fn qi<T>(
    this: *mut Obj<T>,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        out,
        &[IID_IInspectable, IID_IAgileObject, (*this).inner.iid],
    )
}
unsafe extern "win64" fn iids<T>(
    this: *mut Obj<T>,
    count: *mut u32,
    ids: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[(*this).inner.iid], count, ids)
}
unsafe extern "win64" fn name<T>(this: *mut Obj<T>, out: *mut usize) -> HRESULT {
    write_hstring_out((*this).inner.name, out)
}
unsafe extern "win64" fn raw<T: Copy>(this: *mut Obj<T>, out: *mut T) -> HRESULT {
    write(out, (*this).inner.value)
}

macro_rules! value_table {
    ($ty:ty, $size:expr $(, $method:expr)* $(,)?) => {{
        static TABLE: OnceLock<[usize; $size]> = OnceLock::new();
        register_vtable_once(&TABLE, || [
            qi::<$ty> as *const () as usize,
            com_add_ref::<Value<$ty>> as *const () as usize,
            com_release::<Value<$ty>> as *const () as usize,
            iids::<$ty> as *const () as usize,
            name::<$ty> as *const () as usize,
            btdf_get_trust as *const () as usize,
            raw::<$ty> as *const () as usize,
            $( $method as *const () as usize, )*
        ])
    }};
}

// CoD is a 24-bit field: service capabilities [23:13], major [12:8],
// minor [7:2], format [1:0]. Unknown assigned numbers must round-trip.
unsafe extern "win64" fn class_from_raw(
    _: *mut c_void,
    bits: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if bits > 0x00ff_ffff {
        return E_INVALIDARG;
    }
    let table = value_table!(
        u32,
        10,
        class_part::<8, 31>,
        class_part::<2, 63>,
        class_part::<13, 2047>
    );
    create(table, CLASS, IID_CLASS, bits, out)
}
unsafe extern "win64" fn class_from_parts(
    this: *mut c_void,
    major: u32,
    minor: u32,
    services: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if major > 31 || minor > 63 || services > 2047 {
        write_null_out(out);
        return E_INVALIDARG;
    }
    class_from_raw(this, (major << 8) | (minor << 2) | (services << 13), out)
}
unsafe extern "win64" fn class_part<const SHIFT: u32, const MASK: u32>(
    this: *mut Obj<u32>,
    out: *mut u32,
) -> HRESULT {
    write(out, ((*this).inner.value >> SHIFT) & MASK)
}

// GAP Appearance: the upper ten bits are the category, the lower six its subcategory.
unsafe extern "win64" fn appearance_from_raw(
    _: *mut c_void,
    bits: u16,
    out: *mut *mut c_void,
) -> HRESULT {
    let table = value_table!(u16, 9, category, subcategory);
    create(table, APPEARANCE, IID_APPEARANCE, bits, out)
}
unsafe extern "win64" fn appearance_from_parts(
    this: *mut c_void,
    category: u16,
    subcategory: u16,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if category > 1023 || subcategory > 63 {
        write_null_out(out);
        return E_INVALIDARG;
    }
    appearance_from_raw(this, (category << 6) | subcategory, out)
}
unsafe extern "win64" fn category(this: *mut Obj<u16>, out: *mut u16) -> HRESULT {
    write(out, (*this).inner.value >> 6)
}
unsafe extern "win64" fn subcategory(this: *mut Obj<u16>, out: *mut u16) -> HRESULT {
    write(out, (*this).inner.value & 63)
}

fn bluetooth_uuid(short: u32) -> Guid {
    Guid { d1: short, ..BASE }
}
fn short_id(uuid: Guid) -> Option<u32> {
    (uuid == bluetooth_uuid(uuid.d1)).then_some(uuid.d1)
}

unsafe extern "win64" fn from_short_id(_: *mut c_void, short: u32, out: *mut Guid) -> HRESULT {
    write(out, bluetooth_uuid(short))
}
// On Win64 a GUID passed by value is supplied as a pointer to a 16-byte copy.
unsafe extern "win64" fn try_get_short_id(
    _: *mut c_void,
    value: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(uuid) = read_guid(value) else {
        return E_INVALIDARG;
    };
    let Some(short) = short_id(uuid) else {
        return S_OK;
    };
    create(
        value_table!(u32, 7),
        "Windows.Foundation.IReference`1<UInt32>",
        IID_UINT32,
        short,
        out,
    )
}

unsafe extern "win64" fn service_from_uuid(
    _: *mut c_void,
    value: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(uuid) = read_guid(value) else {
        return E_INVALIDARG;
    };
    let table = value_table!(Guid, 9, service_short_id, service_string);
    create(table, RFCOMM, IID_RFCOMM, uuid, out)
}
unsafe extern "win64" fn service_from_short_id(
    this: *mut c_void,
    short: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    service_from_uuid(this, &bluetooth_uuid(short), out)
}
unsafe extern "win64" fn service<const ID: u32>(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    service_from_short_id(this, ID, out)
}
unsafe extern "win64" fn service_short_id(this: *mut Obj<Guid>, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match short_id((*this).inner.value) {
        Some(short) => write(out, short),
        None => E_INVALIDARG,
    }
}
unsafe extern "win64" fn service_string(this: *mut Obj<Guid>, out: *mut usize) -> HRESULT {
    write_hstring_out(&format_guid_upper(&(*this).inner.value), out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot, com_call_slot_raw, ComPtr};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    unsafe fn statics(name: &str, iid: Guid) -> ComPtr {
        let id = rust_to_hstring(name).unwrap();
        let mut out = std::ptr::null_mut();
        assert_eq!(DllGetActivationFactory(id, &mut out), S_OK);
        WindowsDeleteString(id);
        let factory = ComPtr::from_raw(out).unwrap();
        let value = factory.query_interface(&iid).unwrap();
        assert_eq!(value.query_interface(&IID_IUnknown).unwrap().as_ptr(), out);
        let class: usize = property(value.as_ptr(), 4);
        assert_eq!(hstring_to_rust(class), name);
        WindowsDeleteString(class);
        value
    }

    unsafe fn property<T: Default>(obj: *mut c_void, slot: usize) -> T {
        let mut out = T::default();
        assert_eq!(
            com_call_slot(obj, slot, (&mut out as *mut T) as u64, 0, 0),
            S_OK
        );
        out
    }

    #[test]
    fn class_and_appearance_preserve_bit_fields_and_check_boundaries() {
        unsafe {
            let classes = statics(CLASS, IID_CLASS_STATICS);
            let mut raw = std::ptr::null_mut::<c_void>();
            let output = (&mut raw as *mut *mut c_void) as u64;
            let parts = |major, minor, services| {
                com_call_slot_raw(classes.as_ptr(), 7, &[major, minor, services, output]).unwrap()
                    as HRESULT
            };
            assert_eq!(parts(5, 2, 0x120), S_OK);
            let class = ComPtr::from_raw(raw).unwrap();
            assert_eq!(class.query_interface(&IID_CLASS).unwrap().as_ptr(), raw);
            for (slot, expected) in [(6, 0x240508), (7, 5), (8, 2), (9, 0x120)] {
                assert_eq!(property::<u32>(raw, slot), expected);
            }
            assert_eq!(parts(32, 2, 0), E_INVALIDARG);
            assert!(raw.is_null());
            assert_eq!(parts(2, 64, 0), E_INVALIDARG);
            assert_eq!(parts(2, 1, 2048), E_INVALIDARG);
            assert_eq!(
                com_call_slot(classes.as_ptr(), 6, 0x1000000, output, 0),
                E_INVALIDARG
            );
            let appearances = statics(APPEARANCE, IID_APPEARANCE_STATICS);
            assert_eq!(com_call_slot(appearances.as_ptr(), 7, 15, 4, output), S_OK);
            let appearance = ComPtr::from_raw(raw).unwrap();
            assert_eq!(
                appearance
                    .query_interface(&IID_APPEARANCE)
                    .unwrap()
                    .as_ptr(),
                raw
            );
            assert_eq!(property::<u16>(raw, 6), 0x03c4);
            assert_eq!(property::<u16>(raw, 7), 15);
            assert_eq!(property::<u16>(raw, 8), 4);
            assert_eq!(
                com_call_slot(appearances.as_ptr(), 7, 1, 64, output),
                E_INVALIDARG
            );
            assert!(raw.is_null());
            assert_eq!(
                com_call_slot(appearances.as_ptr(), 7, 1024, 0, output),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn uuid_helper_handles_full_width_ids_and_rfcomm_service_constructors() {
        unsafe {
            let helper = statics(UUID_HELPER, IID_UUID_HELPER_STATICS);
            let mut bytes = [0xa5u8; 18];
            let id = bytes.as_mut_ptr().add(1).cast::<Guid>();
            let mut raw = std::ptr::null_mut::<c_void>();
            let output = (&mut raw as *mut *mut c_void) as u64;
            assert_eq!(
                com_call_slot(helper.as_ptr(), 6, 0xfedcba98, id as u64, 0),
                S_OK
            );
            assert_eq!(
                id.read_unaligned(),
                guid("fedcba98-0000-1000-8000-00805f9b34fb")
            );
            assert_eq!((bytes[0], bytes[17]), (0xa5, 0xa5));
            assert_eq!(
                com_call_slot(helper.as_ptr(), 7, id as u64, output, 0),
                S_OK
            );
            let boxed = ComPtr::from_raw(raw).unwrap();
            assert_eq!(boxed.query_interface(&IID_UINT32).unwrap().as_ptr(), raw);
            assert_eq!(property::<u32>(raw, 6), 0xfedcba98);
            let private = guid("12340000-2000-1000-8000-00805f9b34fb");
            id.write_unaligned(private);
            assert_eq!(
                com_call_slot(helper.as_ptr(), 7, id as u64, output, 0),
                S_OK
            );
            assert!(raw.is_null());
            let services = statics(RFCOMM, IID_RFCOMM_STATICS);
            assert_eq!(
                com_call_slot(services.as_ptr(), 6, id as u64, output, 0),
                S_OK
            );
            let custom = ComPtr::from_raw(raw).unwrap();
            assert_eq!(property::<Guid>(custom.as_ptr(), 6), private);
            let mut short = 42u32;
            assert_eq!(
                com_call_slot(raw, 7, (&mut short as *mut u32) as u64, 0, 0),
                E_INVALIDARG
            );
            assert_eq!(short, 42);
            for (i, short) in [0x1101, 0x1105, 0x1106, 0x112e, 0x112f, 0x1202]
                .into_iter()
                .enumerate()
            {
                let service = ComPtr::from_raw(property(services.as_ptr(), 8 + i)).unwrap();
                assert_eq!(property::<Guid>(service.as_ptr(), 6), bluetooth_uuid(short));
                assert_eq!(property::<u32>(service.as_ptr(), 7), short);
                let text: usize = property(service.as_ptr(), 8);
                assert_eq!(
                    hstring_to_rust(text),
                    format_guid_upper(&bluetooth_uuid(short))
                );
                WindowsDeleteString(text);
            }
        }
    }
}
