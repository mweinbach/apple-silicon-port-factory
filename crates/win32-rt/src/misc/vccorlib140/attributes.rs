//! Metadata attributes, delegates and value base classes. The x64 VC14
//! marker classes have a primary IInspectable, control block at +8 and
//! lazy marshal sentinel at +16. Attribute, Enum and ValueType are abstract.
use super::*;
use crate::misc::combase::WindowsDeleteString;
use std::ptr::{addr_of_mut, null_mut};

const NAMES: [&str; 5] = [
    "Platform.Attribute",
    "Platform.STAThreadAttribute",
    "Platform.MTAThreadAttribute",
    "Platform.Runtime.CompilerServices.OnePhaseConstructedAttribute",
    "Platform.Delegate",
];

pub(super) unsafe extern "win64" fn base(p: *mut *const IInspectableVtbl) -> *mut c_void {
    platform_object_ctor(p)
}

pub(super) unsafe extern "win64" fn marker<const INDEX: usize>(p: *mut c_void) -> *mut c_void {
    if !p.is_null() {
        let table = &MARKERS[INDEX - 1];
        register_vtbl_struct(table);
        p.cast::<*const IInspectableVtbl>().write_unaligned(table);
        p.byte_add(16).cast::<usize>().write_unaligned(usize::MAX);
    }
    p
}

unsafe extern "win64" fn qi(p: *mut c_void, id: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(id) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject {
        add(p);
        out.write_unaligned(p);
        S_OK
    } else if iid == IID_IMarshal {
        projection::query_marshal(p, id, out)
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn add(p: *mut c_void) -> u32 {
    projection::add_ref(p)
}
unsafe extern "win64" fn release(p: *mut c_void) -> u32 {
    projection::release(p, false)
}
unsafe extern "win64" fn class_name<const INDEX: usize>(
    _: *mut c_void,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match hstring_from_str(NAMES[INDEX]) {
        Ok(h) => {
            out.write_unaligned(h);
            S_OK
        }
        Err(hr) => hr,
    }
}
const fn marker_methods<const INDEX: usize>() -> IInspectableVtbl {
    IInspectableVtbl {
        qi,
        add_ref: add,
        release,
        get_iids: platform_type_get_iids,
        get_runtime_class_name: class_name::<INDEX>,
        get_trust_level: platform_type_get_trust,
    }
}
static MARKERS: [IInspectableVtbl; 3] = [
    marker_methods::<1>(),
    marker_methods::<2>(),
    marker_methods::<3>(),
];

pub(super) unsafe extern "win64" fn display<const INDEX: usize>(_: *mut c_void) -> usize {
    // The VC14 ToString literal has a double colon for MTA only.
    let name = if INDEX == 2 {
        "Platform::MTAThreadAttribute"
    } else {
        NAMES[INDEX]
    };
    hstring_from_str(name).unwrap_or_else(|hr| winrt_raise_com_exception(hr))
}

pub(super) unsafe extern "win64" fn marker_hash<const CODE: i32>(_: *mut c_void) -> i32 {
    CODE
}

pub(super) unsafe extern "win64" fn delegate_hash(p: *mut c_void) -> i32 {
    p as usize as i32
}
pub(super) unsafe extern "win64" fn delegate_equal(a: *mut c_void, b: *mut c_void) -> u8 {
    u8::from(a == b)
}

unsafe fn interface(obj: *mut c_void, iid: &Guid) -> Option<crate::com::ComPtr> {
    if obj.is_null() {
        return None;
    }
    let mut p = null_mut();
    let hr = com_call_qi(obj, iid, &mut p);
    if hr >= 0 {
        crate::com::ComPtr::from_raw(p)
    } else {
        None
    }
}

pub(super) unsafe extern "win64" fn marker_equal(_: *mut c_void, other: *mut c_void) -> u8 {
    // Each VC14 marker probes IUnknown, even if its class name differs.
    u8::from(interface(other, &IID_IUnknown).is_some())
}

unsafe fn call(p: *mut c_void, index: usize, args: &[u64]) -> Result<(), HRESULT> {
    let hr = com_call_slot_raw(p, index, args).unwrap_or(E_NOINTERFACE as u32 as u64) as HRESULT;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

#[repr(align(8))]
struct Property {
    bytes: [u8; 16],
    kind: i32,
}

impl Property {
    unsafe fn read(obj: *mut c_void) -> Result<Option<Self>, HRESULT> {
        let Some(prop) = interface(obj, &IID_IPropertyValue) else {
            return Ok(None);
        };
        let mut kind = 0i32;
        call(prop.as_ptr(), 6, &[addr_of_mut!(kind) as u64])?;
        let slot = match kind {
            1..=12 => kind + 7,
            14 => 21,
            15 => 22,
            16 => 20,
            17..=19 => kind + 6,
            _ => return Ok(None),
        };
        let mut bytes = [0u8; 16];
        call(prop.as_ptr(), slot as usize, &[bytes.as_mut_ptr() as u64])?;
        Ok(Some(Self { bytes, kind }))
    }

    unsafe fn string(&self) -> usize {
        self.bytes.as_ptr().cast::<usize>().read_unaligned()
    }
    unsafe fn units(&self) -> Vec<u16> {
        let mut n = 0;
        let start = WindowsGetStringRawBuffer(self.string(), &mut n);
        (0..n as usize)
            .map(|i| start.add(i).read_unaligned())
            .collect()
    }
    unsafe fn equal(&self, other: &Self) -> bool {
        if self.kind != other.kind {
            return false;
        }
        let a = self.bytes.as_ptr();
        let b = other.bytes.as_ptr();
        match self.kind {
            8 | 17..=19 => {
                let n = match self.kind {
                    8 => 1,
                    19 => 4,
                    _ => 2,
                };
                (0..n).all(|i| {
                    a.cast::<f32>().add(i).read_unaligned()
                        == b.cast::<f32>().add(i).read_unaligned()
                })
            }
            9 => a.cast::<f64>().read_unaligned() == b.cast::<f64>().read_unaligned(),
            12 => self.units() == other.units(),
            _ => self.bytes == other.bytes,
        }
    }

    unsafe fn hash(&self) -> Option<i32> {
        let p = self.bytes.as_ptr();
        match self.kind {
            1 => Some(*p as i32),
            2 | 10 => Some(values::hash_repeated(p.cast())),
            3 => Some(p.cast::<u16>().read_unaligned() as i32),
            4 | 5 | 16 => Some(p.cast::<i32>().read_unaligned()),
            6 | 7 => Some(values::hash_long(p.cast())),
            8 => Some(values::hash_float(p.cast())),
            9 => Some(values::hash_double(p.cast())),
            11 => Some(values::hash_boolean(p)),
            12 => Some(
                self.units()
                    .into_iter()
                    .fold(0i32, |a, b| a.wrapping_add(i32::from(b))),
            ),
            _ => None,
        }
    }

    unsafe fn display(&self) -> Option<usize> {
        let p = self.bytes.as_ptr();
        Some(match self.kind {
            1 => uint8_to_string(p),
            2 => int16_to_string(p.cast()),
            3 => uint16_to_string(p.cast()),
            4 => int32_to_string(p.cast()),
            5 => uint32_to_string(p.cast()),
            6 => int64_to_string(p.cast()),
            7 => uint64_to_string(p.cast()),
            8 => float32_to_string(p.cast()),
            9 => float64_to_string(p.cast()),
            10 => char16_to_string(p.cast()),
            11 => boolean_to_string(p),
            12 => {
                let mut h = 0usize;
                let hr = crate::misc::combase::WindowsDuplicateString(self.string(), &mut h);
                if hr < 0 {
                    winrt_raise_com_exception(hr);
                }
                h
            }
            16 => guid_to_string(p.cast()),
            _ => return None,
        })
    }
}

impl Drop for Property {
    fn drop(&mut self) {
        if self.kind == 12 {
            unsafe { WindowsDeleteString(self.string()) };
        }
    }
}

unsafe fn compare(a: *mut c_void, b: *mut c_void) -> Result<u8, HRESULT> {
    if let Some(iface) = interface(a, &projection::EQUATABLE) {
        let mut out = 0u8;
        call(iface.as_ptr(), 6, &[b as u64, addr_of_mut!(out) as u64])?;
        return Ok(out);
    }
    if a.is_null() || b.is_null() {
        return Ok(u8::from(a == b));
    }
    if let Some(left) = Property::read(a)? {
        return Ok(u8::from(
            Property::read(b)?.is_some_and(|right| left.equal(&right)),
        ));
    }
    let left = interface(a, &IID_IUnknown);
    let right = interface(b, &IID_IUnknown);
    Ok(u8::from(
        matches!((left,right),(Some(x),Some(y)) if x.as_ptr()==y.as_ptr()),
    ))
}

pub(super) unsafe extern "win64" fn value_equal(a: *mut c_void, b: *mut c_void) -> u8 {
    compare(a, b).unwrap_or_else(|hr| winrt_raise_com_exception(hr))
}

unsafe fn hash(p: *mut c_void) -> Result<i32, HRESULT> {
    if let Some(iface) = interface(p, &projection::EQUATABLE) {
        let mut result = 0i32;
        call(iface.as_ptr(), 7, &[addr_of_mut!(result) as u64])?;
        return Ok(result);
    }
    if let Some(value) = Property::read(p)? {
        if let Some(code) = value.hash() {
            return Ok(code);
        }
    }
    Ok(interface(p, &IID_IUnknown).map_or(0, |id| id.as_ptr() as usize as i32))
}

pub(super) unsafe extern "win64" fn value_hash(p: *mut c_void) -> i32 {
    hash(p).unwrap_or_else(|hr| winrt_raise_com_exception(hr))
}

unsafe fn display_value(p: *mut c_void) -> Result<usize, HRESULT> {
    if let Some(print) = interface(p, &IID_IStringable).or_else(|| interface(p, &IID_IPrintable)) {
        let mut text = 0usize;
        call(print.as_ptr(), 6, &[addr_of_mut!(text) as u64])?;
        return Ok(text);
    }
    if let Some(value) = Property::read(p)? {
        if let Some(text) = value.display() {
            return Ok(text);
        }
    }
    Ok(abi_object_to_string(p, 0))
}

pub(super) unsafe extern "win64" fn value_display(p: *mut c_void) -> usize {
    if p.is_null() {
        return 0;
    }
    display_value(p).unwrap_or_else(|hr| winrt_raise_com_exception(hr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::hstring_to_rust;

    #[test]
    fn marker_names_and_controller_layout_follow_their_distinct_abis() {
        unsafe {
            let p = heap_allocate_with_weak_ref(8, 24);
            let original = tracking::block(p);
            assert_eq!(marker::<2>(p), p);
            assert_eq!(
                p.byte_add(8).cast::<*mut ControlBlock>().read_unaligned(),
                original
            );
            assert_eq!(p.byte_add(16).cast::<usize>().read_unaligned(), usize::MAX);
            let mut name = 0usize;
            assert_eq!(call(p, 4, &[addr_of_mut!(name) as u64]), Ok(()));
            assert_eq!(hstring_to_rust(name), "Platform.MTAThreadAttribute");
            WindowsDeleteString(name);
            let display_name = display::<2>(p);
            assert_eq!(
                hstring_to_rust(display_name),
                "Platform::MTAThreadAttribute"
            );
            WindowsDeleteString(display_name);
            assert_eq!(marker_equal(p, null_mut()), 0);
            assert_eq!(marker_equal(p, p), 1);
            assert_eq!(marker_hash::<1>(p), 1);
            assert_eq!(com_call_release(p), 0);
        }
    }

    #[test]
    fn value_equality_uses_content_while_delegate_equality_uses_identity() {
        unsafe {
            let h = hstring_from_str("abc").unwrap();
            let a = boxing::to_object(h);
            let b = boxing::to_object(h);
            WindowsDeleteString(h);
            assert_eq!(delegate_equal(a, b), 0);
            assert_eq!(value_equal(a, b), 1);
            assert_eq!(value_hash(a), 294);
            assert_eq!(value_hash(b), 294);
            let text = value_display(b);
            assert_eq!(hstring_to_rust(text), "abc");
            WindowsDeleteString(text);
            assert_eq!(com_call_release(a), 0);
            assert_eq!(com_call_release(b), 0);
        }
    }
}
