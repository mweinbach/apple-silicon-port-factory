//! VC14 projection between Platform.Type, Windows.UI.Xaml.Interop.TypeName,
//! and a boxed IInspectable. The 72-byte object includes a control block
//! installed by Heap::Allocate before the placement constructor runs.

use super::values::{Descriptor, TYPES};
use super::*;
use crate::misc::combase::{hstring_to_rust, WindowsDeleteString};
use std::collections::HashMap;
use std::ptr::{addr_of, addr_of_mut, null, null_mut};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};

#[repr(C)]
pub(super) struct TypeName {
    name: usize,
    kind: i32,
    reserved: u32,
}

pub(super) const EQUATABLE: Guid = guid("de0cbaec-e077-4e92-84be-c6d48dca3006");
const BLOCK: isize = std::mem::offset_of!(PlatformType, block) as isize;
const _: () = assert!(std::mem::size_of::<PlatformType>() == 72 && BLOCK == 48);

fn owned() -> MutexGuard<'static, HashMap<usize, Box<Descriptor>>> {
    static MAP: LazyLock<Mutex<HashMap<usize, Box<Descriptor>>>> = LazyLock::new(Default::default);
    MAP.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe fn init(
    this: *mut PlatformType,
    borrow: *const AbiTypeDescriptor,
    desc: Option<Descriptor>,
) -> *mut PlatformType {
    if this.is_null() {
        winrt_raise_com_exception(E_POINTER);
    }
    register_vtbl_struct(&PTYPE_INSPECTABLE_VTBL);
    register_vtbl_struct(&PTYPE_PRINTABLE_VTBL);
    register_vtbl_struct(&PTYPE_CLOSABLE_VTBL);
    let mut data = desc.map(Box::new);
    let ptr = data.as_ref().map_or(borrow, |d| &d.abi);
    let block = tracking::block(this.cast());
    let vtbl = equatable_vtable();
    let mut objects = owned();
    objects.remove(&(this as usize));
    if let Some(d) = data.take() {
        objects.insert(this as usize, d);
    }
    this.write_unaligned(PlatformType {
        inspectable_vtbl: &PTYPE_INSPECTABLE_VTBL,
        closable_vtbl: &PTYPE_CLOSABLE_VTBL,
        equatable_vtbl: vtbl,
        printable_vtbl: &PTYPE_PRINTABLE_VTBL,
        desc: ptr,
        owns_desc: u8::from(objects.contains_key(&(this as usize))),
        block,
        marshal: usize::MAX,
        disposed: 0,
    });
    this
}

unsafe fn alloc() -> *mut PlatformType {
    heap_allocate_with_weak_ref(BLOCK, std::mem::size_of::<PlatformType>()).cast()
}

pub(super) unsafe extern "win64" fn pointer_ctor(
    this: *mut PlatformType,
    desc: *const AbiTypeDescriptor,
) -> *mut PlatformType {
    init(this, desc, None)
}

pub(super) unsafe fn borrowed_type(desc: *const AbiTypeDescriptor) -> *mut c_void {
    pointer_ctor(alloc(), desc).cast()
}

unsafe fn from_name(input: *const TypeName) -> Descriptor {
    if input.is_null() {
        winrt_raise_com_exception(E_POINTER);
    }
    // C++/CX takes a value copy, duplicating and releasing the HSTRING
    // in the temporary. Copy the UTF-16 content and leave the owner live.
    let text = hstring_to_rust(addr_of!((*input).name).read_unaligned());
    let text = text.split('\0').next().unwrap_or_default();
    let (name, code) = match addr_of!((*input).kind).read_unaligned() {
        0 => TYPES
            .iter()
            .find(|m| m.short == text)
            .map_or((text, 0), |m| (m.full, m.code)),
        1 => (text, 1),
        2 => (text, 24),
        _ => winrt_raise_com_exception(E_FAIL),
    };
    Descriptor::new(name, code)
}

pub(super) unsafe extern "win64" fn name_ctor(
    this: *mut PlatformType,
    name: *const TypeName,
) -> *mut PlatformType {
    init(this, null(), Some(from_name(name)))
}

pub(super) unsafe extern "win64" fn name_to_type(name: *const TypeName) -> *mut PlatformType {
    let desc = from_name(name);
    init(alloc(), null(), Some(desc))
}

pub(super) unsafe extern "win64" fn type_to_name(
    out: *mut TypeName,
    ty: *mut PlatformType,
) -> *mut TypeName {
    if out.is_null() {
        winrt_raise_com_exception(E_POINTER);
    }
    let mut name = platform_type_to_string(ty);
    let full = hstring_to_rust(name);
    if let Some(m) = TYPES.iter().find(|m| m.full == full && m.short != m.full) {
        WindowsDeleteString(name);
        name = hstring_from_str(m.short).unwrap_or_else(|hr| winrt_raise_com_exception(hr));
    }
    let kind = match code(ty) {
        0 | 1 | 16 | 19..=22 => 1,
        24 => 2,
        _ => 0,
    };
    out.write_unaligned(TypeName {
        name,
        kind,
        reserved: 0,
    });
    out
}

unsafe fn from_object(obj: *mut c_void) -> Descriptor {
    if obj.is_null() {
        winrt_raise_com_exception(E_POINTER);
    }
    let mut property = null_mut();
    if com_call_qi(obj, &IID_IPropertyValue, &mut property) >= 0 && !property.is_null() {
        let mut kind = 0i32;
        let hr = com_call_slot_raw(property, 6, &[addr_of_mut!(kind) as u64])
            .unwrap_or(E_NOINTERFACE as u32 as u64) as HRESULT;
        com_call_release(property);
        if hr < 0 {
            winrt_raise_com_exception(hr);
        }
        if let Some(m) = TYPES.iter().find(|m| m.property == kind) {
            return Descriptor::new(m.full, m.code);
        }
    }
    let mut h = 0usize;
    let hr = com_call_slot_raw(obj, 4, &[addr_of_mut!(h) as u64])
        .unwrap_or(E_NOINTERFACE as u32 as u64) as HRESULT;
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    let name = hstring_to_rust(h);
    WindowsDeleteString(h);
    Descriptor::new(&name, 1)
}

pub(super) unsafe extern "win64" fn object_ctor(
    this: *mut PlatformType,
    obj: *mut c_void,
) -> *mut PlatformType {
    init(this, null(), Some(from_object(obj)))
}

pub(super) unsafe extern "win64" fn obj_type(obj: *mut c_void) -> *mut PlatformType {
    let desc = from_object(obj);
    init(alloc(), null(), Some(desc))
}

pub(super) unsafe extern "win64" fn dispose(this: *mut PlatformType) {
    if this.is_null() {
        return;
    }
    let mut lock = owned();
    if lock.remove(&(this as usize)).is_some() {
        addr_of_mut!((*this).desc).write_unaligned(null());
        addr_of_mut!((*this).owns_desc).write_unaligned(0);
    }
}

pub(super) unsafe fn close(this: *mut PlatformType) -> HRESULT {
    if this.is_null() {
        return E_POINTER;
    }
    {
        let _lock = owned();
        addr_of_mut!((*this).disposed).write_unaligned(1);
    }
    dispose(this);
    S_OK
}

pub(super) unsafe fn code(this: *const PlatformType) -> i32 {
    if this.is_null() {
        return 0;
    }
    let _lock = owned();
    let desc = addr_of!((*this).desc).read_unaligned();
    if desc.is_null() {
        0
    } else {
        addr_of!((*desc).type_id).read_unaligned()
    }
}

pub(super) unsafe fn equal(this: *const PlatformType, other: *const PlatformType) -> u8 {
    if this == other {
        return 1;
    }
    if this.is_null()
        || other.is_null()
        || addr_of!((*other).inspectable_vtbl).read_unaligned() != &PTYPE_INSPECTABLE_VTBL
    {
        return 0;
    }
    let _lock = owned();
    u8::from(addr_of!((*this).desc).read_unaligned() == addr_of!((*other).desc).read_unaligned())
}

pub(super) unsafe fn name(this: *const PlatformType, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    let _lock = owned();
    if addr_of!((*this).disposed).read_unaligned() != 0 {
        return RO_E_CLOSED;
    }
    let desc = addr_of!((*this).desc).read_unaligned();
    if desc.is_null() {
        return S_OK;
    }
    let ptr = addr_of!((*desc).name).read_unaligned();
    if ptr.is_null() {
        return S_OK;
    }
    let mut len = 0usize;
    while ptr.add(len).read_unaligned() != 0 {
        len += 1;
    }
    WindowsCreateString(ptr, len as u32, out)
}

pub(super) unsafe fn add_ref(obj: *mut c_void) -> u32 {
    let cb = tracking::block(obj);
    if cb.is_null() {
        return 1;
    }
    (*cb)
        .ref_strong
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1) as u32
}

pub(super) unsafe fn release(obj: *mut c_void, dispose_type: bool) -> u32 {
    let cb = tracking::block(obj);
    if cb.is_null() {
        return 1;
    }
    let prev = (*cb).ref_strong.fetch_sub(1, Ordering::AcqRel);
    if prev > 1 {
        return (prev - 1) as u32;
    }
    if dispose_type {
        dispose(obj.cast());
    }
    let marshaler = MARSHALERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(obj as usize));
    drop(marshaler);
    (*cb).ref_strong.store(-1, Ordering::Release);
    control_block_release_target(cb);
    control_block_release(cb);
    0
}

// QI(IMarshal) on an aggregated free-threaded marshaler increments
// the OUTER object's count. Its non-delegating inner IUnknown must
// survive until the controlling object's final Release.
static MARSHALERS: LazyLock<Mutex<HashMap<usize, crate::com::ComPtr>>> =
    LazyLock::new(Default::default);

pub(super) unsafe fn query_marshal(
    obj: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if tracking::block(obj).is_null() {
        return E_NOINTERFACE;
    }
    let old = MARSHALERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(obj as usize))
        .map(crate::com::ComPtr::as_ptr);
    let marshaler = if let Some(inner) = old {
        inner
    } else {
        let mut raw = null_mut();
        let hr = CoCreateFreeThreadedMarshaler(obj, &mut raw);
        if hr < 0 {
            return hr;
        }
        let Some(inner) = crate::com::ComPtr::from_raw(raw) else {
            return E_NOINTERFACE;
        };
        MARSHALERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(obj as usize)
            .or_insert(inner)
            .as_ptr()
    };
    com_call_qi(marshaler, iid, out)
}

unsafe fn primary(p: *mut c_void) -> *mut c_void {
    p.byte_sub(std::mem::offset_of!(PlatformType, equatable_vtbl))
}

unsafe extern "win64" fn eq_qi(p: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    platform_type_qi(primary(p), iid, out)
}
unsafe extern "win64" fn eq_add(p: *mut c_void) -> u32 {
    platform_type_add_ref(primary(p))
}
unsafe extern "win64" fn eq_drop(p: *mut c_void) -> u32 {
    platform_type_release(primary(p))
}
unsafe extern "win64" fn eq_equals(p: *mut c_void, other: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(equal(primary(p).cast(), other.cast()));
    S_OK
}
unsafe extern "win64" fn eq_hash(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(platform_object_get_hash_code(primary(p)));
    S_OK
}
unsafe extern "win64" fn raw_equals(p: *mut c_void, other: *mut c_void) -> u8 {
    equal(primary(p).cast(), other.cast())
}
unsafe extern "win64" fn raw_hash(p: *mut c_void) -> i32 {
    platform_object_get_hash_code(primary(p))
}

fn equatable_vtable() -> *const usize {
    static VT: OnceLock<[usize; 10]> = OnceLock::new();
    crate::com::register_vtable_once(&VT, || {
        [
            eq_qi as *const () as usize,
            eq_add as *const () as usize,
            eq_drop as *const () as usize,
            platform_type_get_iids as *const () as usize,
            platform_type_get_name as *const () as usize,
            platform_type_get_trust as *const () as usize,
            eq_equals as *const () as usize,
            eq_hash as *const () as usize,
            raw_equals as *const () as usize,
            raw_hash as *const () as usize,
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_name_projected_from_primitive_metadata_custom_and_unknown_inputs() {
        unsafe {
            for (input, kind, code, full, result_kind) in [
                ("Int32", 0, 9, "Int32", 0),
                ("Point", 0, 20, "Windows.Foundation.Point", 1),
                ("String", 0, 18, "Platform.String", 0),
                ("Other", 0, 0, "Other", 1),
                ("Custom.Task", 1, 1, "Custom.Task", 1),
                ("Custom.Box", 2, 24, "Custom.Box", 2),
            ] {
                let input_name = TypeName {
                    name: hstring_from_str(input).unwrap(),
                    kind,
                    reserved: 0,
                };
                let obj = name_to_type(&input_name);
                assert_eq!(platform_type_get_type_code(obj), code);
                let h = platform_type_get_full_name(obj);
                assert_eq!(hstring_to_rust(h), full);
                WindowsDeleteString(h);
                let mut output = TypeName {
                    name: 0,
                    kind: -1,
                    reserved: 0xdeadbeef,
                };
                type_to_name(&mut output, obj);
                assert_eq!(output.kind, result_kind);
                assert_eq!(output.reserved, 0);
                assert_eq!(hstring_to_rust(output.name), input);
                WindowsDeleteString(output.name);
                assert_eq!(hstring_to_rust(input_name.name), input);
                WindowsDeleteString(input_name.name);
                assert_eq!(platform_type_release(obj.cast()), 0);
                assert!(!owned().contains_key(&(obj as usize)));
            }
        }
    }

    #[test]
    fn caller_owned_constructor_accepts_unaligned_storage_and_disposes_once() {
        unsafe {
            let mut bytes = [0xa5u8; 74];
            let obj = bytes.as_mut_ptr().add(1).cast::<PlatformType>();
            let name = TypeName {
                name: hstring_from_str("Int16").unwrap(),
                kind: 0,
                reserved: 0,
            };
            assert_eq!(name_ctor(obj, &name), obj);
            assert!(addr_of!((*obj).block).read_unaligned().is_null());
            assert_eq!(platform_type_get_type_code(obj), 7);
            dispose(obj);
            dispose(obj);
            assert_eq!(platform_type_get_type_code(obj), 0);
            assert_eq!((bytes[0], bytes[73]), (0xa5, 0xa5));
            WindowsDeleteString(name.name);
            let data = Descriptor::new("Int32", 9);
            assert_eq!(pointer_ctor(obj, &data.abi), obj);
            dispose(obj);
            assert_eq!(platform_type_get_type_code(obj), 9);
            assert_eq!((bytes[0], bytes[73]), (0xa5, 0xa5));
        }
    }
}
