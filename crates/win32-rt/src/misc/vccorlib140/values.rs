//! C++/CX primitive values. Platform.TypeCode and Windows.Foundation.PropertyType
//! have distinct numbering and names. These rows match the x64 VC14 projection.
use super::*;
use crate::misc::combase::WindowsDeleteString;
use std::sync::LazyLock;

pub(super) struct Mapping {
    pub code: i32,
    pub property: i32,
    pub short: &'static str,
    pub full: &'static str,
}

impl Mapping {
    const fn new(code: i32, property: i32, short: &'static str, full: &'static str) -> Self {
        Self {
            code,
            property,
            short,
            full,
        }
    }
}

pub(super) const TYPES: [Mapping; 20] = [
    Mapping::new(3, 11, "Boolean", "Boolean"),
    Mapping::new(4, 10, "Char16", "Char16"),
    Mapping::new(5, -1, "Int8", "Int8"),
    Mapping::new(6, 1, "UInt8", "UInt8"),
    Mapping::new(7, 2, "Int16", "Int16"),
    Mapping::new(8, 3, "UInt16", "UInt16"),
    Mapping::new(9, 4, "Int32", "Int32"),
    Mapping::new(10, 5, "UInt32", "UInt32"),
    Mapping::new(11, 6, "Int64", "Int64"),
    Mapping::new(12, 7, "UInt64", "UInt64"),
    Mapping::new(13, 8, "Single", "Single"),
    Mapping::new(14, 9, "Double", "Double"),
    Mapping::new(18, 12, "String", "Platform.String"),
    Mapping::new(23, 16, "Guid", "Platform.Guid"),
    Mapping::new(16, 14, "DateTime", "Windows.Foundation.DateTime"),
    Mapping::new(19, 15, "TimeSpan", "Windows.Foundation.TimeSpan"),
    Mapping::new(20, 17, "Point", "Windows.Foundation.Point"),
    Mapping::new(22, 19, "Rect", "Windows.Foundation.Rect"),
    Mapping::new(21, 18, "Size", "Windows.Foundation.Size"),
    Mapping::new(1, 13, "Object", "Platform.Object"),
];

pub(super) struct Descriptor {
    pub abi: AbiTypeDescriptor,
    _name: Box<[u16]>,
}

// The immutable descriptor points into its own boxed string. Moving the
// owner never moves that allocation.
unsafe impl Send for Descriptor {}
unsafe impl Sync for Descriptor {}

impl Descriptor {
    pub fn new(name: &str, type_id: i32) -> Self {
        let text = strings::to_wide_z(name).into_boxed_slice();
        Self {
            abi: AbiTypeDescriptor {
                name: text.as_ptr(),
                type_id,
            },
            _name: text,
        }
    }
}

static DESCRIPTORS: LazyLock<[Descriptor; 20]> =
    LazyLock::new(|| TYPES.map(|m| Descriptor::new(m.full, m.code)));

pub(super) unsafe extern "win64" fn get_type<const INDEX: usize>(_: *const c_void) -> *mut c_void {
    abi_make_type_id(&DESCRIPTORS[INDEX].abi)
}

pub(super) unsafe extern "win64" fn init<T: Copy>(this: *mut T, value: T) -> *mut T {
    this.write_unaligned(value);
    this
}

pub(super) unsafe extern "win64" fn init_float(this: *mut f32, value: f32) -> *mut f32 {
    init(this, value)
}
crate::win64_bridge!(fn init_float(*mut f32, f32) -> *mut f32);
pub(super) unsafe extern "win64" fn init_double(this: *mut f64, value: f64) -> *mut f64 {
    init(this, value)
}
crate::win64_bridge!(fn init_double(*mut f64, f64) -> *mut f64);

pub(super) unsafe extern "win64" fn hash_boolean(this: *const u8) -> i32 {
    i32::from(this.read_unaligned() != 0)
}

pub(super) unsafe extern "win64" fn hash_number<T: Copy + Into<i32>>(this: *const T) -> i32 {
    this.read_unaligned().into()
}

pub(super) unsafe extern "win64" fn hash_repeated(this: *const u16) -> i32 {
    i32::from(this.read_unaligned()).wrapping_mul(0x10001)
}

fn folded(bits: u64) -> i32 {
    (bits ^ (bits >> 32)) as i32
}

pub(super) unsafe extern "win64" fn hash_long(this: *const u64) -> i32 {
    folded(this.read_unaligned())
}

pub(super) unsafe extern "win64" fn hash_float(this: *const f32) -> i32 {
    let n = this.read_unaligned();
    if n == 0. {
        0
    } else {
        n.to_bits() as i32
    }
}

pub(super) unsafe extern "win64" fn hash_double(this: *const f64) -> i32 {
    let n = this.read_unaligned();
    if n == 0. {
        0
    } else {
        folded(n.to_bits())
    }
}

// The WinRT PropertyType enum starts with UInt8. The signed 8-bit
// projection has no boxed counterpart and VC14 always returns false.
pub(super) unsafe extern "win64" fn equals_i8(_: *const i8, _: *mut c_void) -> u8 {
    0
}

pub(super) unsafe extern "win64" fn equals<T: Copy + Default + PartialEq, const SLOT: usize>(
    this: *const T,
    other: *mut c_void,
) -> u8 {
    if this.is_null() || other.is_null() {
        return 0;
    }
    let mut property = std::ptr::null_mut();
    let hr = com_call_qi(other, &IID_IPropertyValue, &mut property);
    if hr < 0 || property.is_null() {
        winrt_raise_com_exception(if hr < 0 { hr } else { E_NOINTERFACE });
    }
    let mut value = T::default();
    let hr = com_call_slot_raw(property, SLOT, &[std::ptr::addr_of_mut!(value) as u64])
        .unwrap_or(E_NOINTERFACE as u32 as u64) as HRESULT;
    com_call_release(property);
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    u8::from(this.read_unaligned() == value)
}

pub(super) unsafe extern "win64" fn cmd_arguments(count: *mut i32) -> *mut *mut u16 {
    use crate::ucrt::runtime::{__p___argc, __p___wargv, _configure_wide_argv};
    if count.is_null() {
        return std::ptr::null_mut();
    }
    if _configure_wide_argv(1) != 0 {
        count.write_unaligned(0);
        return std::ptr::null_mut();
    }
    count.write_unaligned(__p___argc().read_unaligned());
    __p___wargv().read_unaligned() as *mut *mut u16
}

pub(super) unsafe extern "win64" fn dispose_string(value: usize) {
    WindowsDeleteString(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitive_initializers_and_hashes_preserve_their_bit_width() {
        unsafe {
            let mut bytes = [0xa5u8; 10];
            let dest = bytes.as_mut_ptr().add(1).cast::<f64>();
            assert_eq!(init_double(dest, -0.0), dest);
            assert_eq!(dest.read_unaligned().to_bits(), 1u64 << 63);
            assert_eq!(hash_double(dest), 0);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            let nan = f32::from_bits(0xffc01234);
            assert_eq!(
                hash_float(init_float(dest.cast(), nan)),
                nan.to_bits() as i32
            );
            assert_eq!(hash_float(&-0.0), 0);
            assert_eq!(hash_boolean(&2), 1);
            assert_eq!(hash_repeated(&0x8001) as u32, 0x80018001);
            assert_eq!(hash_long(&0x0123456789abcdef) as u32, 0x88888888);
            assert_eq!(hash_number(&-120i8), -120);
            assert_eq!(hash_number(&0xffffu16), 65535);
            assert_eq!(equals_i8(&0, std::ptr::null_mut()), 0);
        }
    }

    #[test]
    fn winrt_boxed_integer_comparison_and_projected_type() {
        unsafe {
            let n = -107i32;
            let object = create_value(9, std::ptr::addr_of!(n).cast());
            assert!(!object.is_null());
            assert_eq!(equals::<i32, 11>(&n, object), 1);
            assert_eq!(equals::<i32, 11>(&42, object), 0);
            assert_eq!(equals::<i32, 11>(&42, std::ptr::null_mut()), 0);
            let p = projection::obj_type(object);
            assert_eq!(platform_type_get_type_code(p), 9);
            let ty = get_type::<6>(std::ptr::null());
            assert_eq!(platform_type_get_type_code(ty.cast()), 9);
            assert_eq!(com_call_release(ty), 0);
            assert_eq!(com_call_release(p.cast()), 0);
            assert_eq!(com_call_release(object), 0);
        }
    }
}
