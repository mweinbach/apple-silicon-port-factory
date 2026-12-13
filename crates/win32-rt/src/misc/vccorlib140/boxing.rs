//! C++/CX IBox<T> implements IPropertyValue at offset 8 from the primary
//! IInspectable. VC14 exposes it as OtherType. IBoxArray<T> selects a typed
//! IReferenceArray<T> through the primary's GetIids. See VC14 x64 RVAs
//! 43c0..44f0, 5adc..6c40 and 24b30..24c60.

use super::*;
use crate::misc::combase::{RoOriginateError, WindowsDeleteString, WindowsDuplicateString};
use crate::misc::ole32::CoTaskMemFree;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::OnceLock;

const STRING_REF: Guid = guid("fd416dfb-2a07-52eb-aae3-dfce14116c05");
const MISMATCH: HRESULT = 0x8002_8ca0u32 as i32;

// UUIDv5 parameterized IIDs for IReferenceArray<T>, in the same order as
// IPropertyValue array getters. Each signature is pinterface({61c17707-
// 2d65-11e0-9ae8-d48564015472};T) using the WinRT parameterized-IID namespace.
const ARRAYS: [Guid; 19] = [
    guid("2af22683-3734-56d0-a60e-688cc85d1619"), // UInt8
    guid("912f8fd7-adc0-5d60-a896-7ed76089cc5b"),
    guid("6624a2dd-83f7-519c-9d55-bb1f6560456b"),
    guid("a6d080a5-b087-5bc2-9a9f-5cd687b4d1f7"),
    guid("97374b68-eb87-56cc-b18e-27ef0f9cfc0c"),
    guid("6e333271-2e2a-5955-8790-836c76ee53b6"),
    guid("38b60434-d67c-523e-9d0e-24d643411073"),
    guid("6ab1ea83-cb41-5f99-92cc-23bd4336a1fb"), // Single
    guid("d301f253-e0a3-5d2b-9a41-a4d62bec4623"),
    guid("a4095aab-eb7d-5782-8fad-1609dea249ad"),
    guid("e8e72666-48cc-593f-ba85-2663496956e3"),
    guid("0385688e-e3c7-5c5e-a389-5524ede349f1"),
    guid("9cd7a84f-0c80-59c5-b44e-977841bb43d9"), // IInspectable
    guid("eecf9838-c1c2-5b4a-976f-cec261ae1d55"),
    guid("1b8e9594-588e-5a07-9e65-0731a4c9a2db"), // DateTime
    guid("ad73197d-2cfa-57a6-8993-9fac40feb791"),
    guid("39313214-5c7d-599d-ae5a-17d9d6492258"),
    guid("3b40e9d4-e0c3-56f6-b88b-e505eb73757b"),
    guid("8a444256-d661-5e9a-a72b-d8f1d7962d0c"),
];

unsafe fn call(obj: *mut c_void, index: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(obj, index, args).unwrap_or(E_POINTER as u32 as u64) as HRESULT
}

unsafe fn owner(p: *mut c_void) -> *mut c_void {
    if p.is_null() {
        p
    } else {
        p.byte_sub(8)
    }
}

// Slots 0..5 of each secondary vtable share the controlling IUnknown.
unsafe extern "win64" fn owner_qi(
    p: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    call(owner(p), 0, &[iid as u64, out as u64])
}
unsafe extern "win64" fn owner_add(p: *mut c_void) -> u32 {
    com_call_add_ref(owner(p))
}
unsafe extern "win64" fn owner_drop(p: *mut c_void) -> u32 {
    com_call_release(owner(p))
}
unsafe extern "win64" fn owner_iids(p: *mut c_void, n: *mut u32, ids: *mut *mut Guid) -> HRESULT {
    call(owner(p), 3, &[n as u64, ids as u64])
}
unsafe extern "win64" fn owner_name(p: *mut c_void, name: *mut usize) -> HRESULT {
    call(owner(p), 4, &[name as u64])
}
unsafe extern "win64" fn owner_trust(p: *mut c_void, trust: *mut i32) -> HRESULT {
    call(owner(p), 5, &[trust as u64])
}

unsafe extern "win64" fn kind<const VALUE: i32>(_: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(VALUE);
    S_OK
}
unsafe extern "win64" fn non_numeric(_: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    S_OK
}

// This is the documented OtherType box contract on VC14. In particular,
// scalar accessors do not overwrite their result on a type mismatch.
unsafe extern "win64" fn other_scalar(_: *mut c_void, _: *mut c_void) -> HRESULT {
    RoOriginateError(E_NOTIMPL, 0);
    E_NOTIMPL
}
unsafe extern "win64" fn other_array(
    p: *mut c_void,
    _: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    other_scalar(p, null_mut())
}

unsafe fn reference_array(p: *mut c_void) -> Result<(usize, *mut c_void), HRESULT> {
    let mut count = 0u32;
    let mut ids: *mut Guid = null_mut();
    let hr = owner_iids(p, &mut count, &mut ids);
    if hr < 0 {
        return Err(hr);
    }
    if ids.is_null() {
        return Err(E_NOINTERFACE);
    }
    let index = (0..count as usize).find_map(|i| {
        let id = ids.add(i).read_unaligned();
        ARRAYS.iter().position(|iid| *iid == id)
    });
    CoTaskMemFree(ids.cast());
    let index = index.ok_or(E_NOINTERFACE)?;
    let mut value = null_mut();
    let hr = owner_qi(p, &ARRAYS[index], &mut value);
    if hr < 0 || value.is_null() {
        return Err(if hr < 0 { hr } else { E_NOINTERFACE });
    }
    Ok((index, value))
}

unsafe extern "win64" fn array_type(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match reference_array(p) {
        Ok((index, reference)) => {
            com_call_release(reference);
            let property = match index {
                13 => 16, // Guid
                14 => 14, // DateTime
                15 => 15, // TimeSpan
                i => i as i32 + 1,
            };
            out.write_unaligned(1024 + property);
            S_OK
        }
        Err(E_NOINTERFACE) => kind::<1044>(p, out),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn array<const INDEX: usize>(
    p: *mut c_void,
    count: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if count.is_null() || out.is_null() {
        return E_POINTER;
    }
    match reference_array(p) {
        Ok((index, reference)) => {
            let hr = if index == INDEX {
                call(reference, 6, &[count as u64, out as u64])
            } else {
                count.write_unaligned(0);
                write_null_out(out);
                MISMATCH
            };
            com_call_release(reference);
            hr
        }
        Err(E_NOINTERFACE) => E_NOTIMPL,
        Err(hr) => hr,
    }
}

fn secondary() -> [usize; 45] {
    let mut methods = [other_scalar as *const () as usize; 45];
    methods[..8].copy_from_slice(&[
        owner_qi as *const () as usize,
        owner_add as *const () as usize,
        owner_drop as *const () as usize,
        owner_iids as *const () as usize,
        owner_name as *const () as usize,
        owner_trust as *const () as usize,
        kind::<20> as *const () as usize,
        non_numeric as *const () as usize,
    ]);
    methods[26..].fill(other_array as *const () as usize);
    methods
}

pub(super) unsafe extern "win64" fn box_vtable(_: *mut c_void) -> *const usize {
    static VT: OnceLock<[usize; 45]> = OnceLock::new();
    crate::com::register_vtable_once(&VT, secondary)
}

pub(super) unsafe extern "win64" fn array_vtable(_: *mut c_void) -> *const usize {
    static VT: OnceLock<[usize; 45]> = OnceLock::new();
    crate::com::register_vtable_once(&VT, || {
        let mut methods = secondary();
        methods[6] = array_type as *const () as usize;
        methods[26..].copy_from_slice(&[
            array::<0> as *const () as usize,
            array::<1> as *const () as usize,
            array::<2> as *const () as usize,
            array::<3> as *const () as usize,
            array::<4> as *const () as usize,
            array::<5> as *const () as usize,
            array::<6> as *const () as usize,
            array::<7> as *const () as usize,
            array::<8> as *const () as usize,
            array::<9> as *const () as usize,
            array::<10> as *const () as usize,
            array::<11> as *const () as usize,
            array::<12> as *const () as usize,
            array::<13> as *const () as usize,
            array::<14> as *const () as usize,
            array::<15> as *const () as usize,
            array::<16> as *const () as usize,
            array::<17> as *const () as usize,
            array::<18> as *const () as usize,
        ]);
        methods
    })
}

// IReference<String> and IPropertyValue share a single controlling unknown
// and a retained HSTRING. A reference HSTRING must be promoted before its
// source buffer or header can go out of scope.
#[repr(C)]
struct StringBox {
    reference: *const usize,
    property: *const usize,
    refs: AtomicI32,
    value: usize,
}

unsafe extern "win64" fn string_qi(
    p: *mut StringBox,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    if [IID_IUnknown, IID_IInspectable, IID_IAgileObject, STRING_REF].contains(&iid) {
        out.write_unaligned(p.cast());
    } else if iid == IID_IPropertyValue {
        out.write_unaligned(addr_of_mut!((*p).property).cast());
    } else {
        return E_NOINTERFACE;
    }
    string_add(p);
    S_OK
}

unsafe extern "win64" fn string_add(p: *mut StringBox) -> u32 {
    (*p).refs.fetch_add(1, Ordering::Relaxed).wrapping_add(1) as u32
}

unsafe extern "win64" fn string_release(p: *mut StringBox) -> u32 {
    let count = (*p).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if count == 0 {
        let data = Box::from_raw(p);
        WindowsDeleteString(data.value);
    }
    count as u32
}

unsafe extern "win64" fn string_iids(
    _: *mut StringBox,
    count: *mut u32,
    ids: *mut *mut Guid,
) -> HRESULT {
    get_iids_fn(2, count, [STRING_REF, IID_IPropertyValue].as_ptr(), ids)
}
unsafe extern "win64" fn string_class(_: *mut StringBox, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match hstring_from_str("Windows.Foundation.IReference`1<String>") {
        Ok(h) => {
            out.write_unaligned(h);
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn get_string(p: *mut StringBox, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    WindowsDuplicateString((*p).value, out)
}
unsafe extern "win64" fn string_value(p: *mut c_void, out: *mut usize) -> HRESULT {
    get_string(owner(p).cast(), out)
}

unsafe extern "win64" fn wrong_value(_: *mut c_void, out: *mut c_void) -> HRESULT {
    if out.is_null() {
        E_POINTER
    } else {
        MISMATCH
    }
}
unsafe extern "win64" fn wrong_array(
    _: *mut c_void,
    count: *mut u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || count.is_null() {
        return E_POINTER;
    }
    count.write_unaligned(0);
    write_null_out(out);
    MISMATCH
}

pub(super) unsafe extern "win64" fn to_object(h: usize) -> *mut c_void {
    if h == 0 {
        return null_mut();
    }
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    static PROP: OnceLock<[usize; 45]> = OnceLock::new();
    let mut value = 0;
    let hr = WindowsDuplicateString(h, &mut value);
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    let reference = crate::com::register_vtable_once(&VT, || {
        [
            string_qi as *const () as usize,
            string_add as *const () as usize,
            string_release as *const () as usize,
            string_iids as *const () as usize,
            string_class as *const () as usize,
            platform_type_get_trust as *const () as usize,
            get_string as *const () as usize,
        ]
    });
    let property = crate::com::register_vtable_once(&PROP, || {
        let mut v = secondary();
        v[6] = kind::<12> as *const () as usize;
        v[8..26].fill(wrong_value as *const () as usize);
        v[19] = string_value as *const () as usize;
        v[26..].fill(wrong_array as *const () as usize);
        v
    });
    Box::into_raw(Box::new(StringBox {
        reference,
        property,
        refs: AtomicI32::new(1),
        value,
    }))
    .cast()
}

pub(super) unsafe extern "win64" fn to_string(dynamic: u8, obj: *mut c_void) -> usize {
    if obj.is_null() {
        return 0;
    }
    let mut reference = null_mut();
    let hr = com_call_qi(obj, &STRING_REF, &mut reference);
    if hr < 0 || reference.is_null() {
        if dynamic != 0 {
            return 0;
        }
        winrt_raise_com_exception(if hr < 0 { hr } else { E_NOINTERFACE });
    }
    let mut value = 0usize;
    let hr = call(reference, 6, &[addr_of_mut!(value) as u64]);
    com_call_release(reference);
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::hstring_to_rust;

    #[test]
    fn cast_owns_a_string_and_preserves_controlling_unknown_identity() {
        unsafe {
            let input = hstring_from_str("text\0tail").unwrap();
            let obj = to_object(input);
            WindowsDeleteString(input);
            assert!(!obj.is_null());
            let copy = to_string(0, obj);
            assert_eq!(hstring_to_rust(copy), "text\0tail");
            WindowsDeleteString(copy);
            let mut property = null_mut();
            assert_eq!(com_call_qi(obj, &IID_IPropertyValue, &mut property), S_OK);
            let mut unknown = null_mut();
            assert_eq!(com_call_qi(property, &IID_IUnknown, &mut unknown), S_OK);
            assert_eq!(obj, unknown);
            assert_eq!(com_call_release(unknown), 2);
            assert_eq!(com_call_release(obj), 1);
            let mut kind = 0i32;
            assert_eq!(call(property, 6, &[addr_of_mut!(kind) as u64]), S_OK);
            assert_eq!(kind, 12);
            assert_eq!(call(property, 11, &[addr_of_mut!(kind) as u64]), MISMATCH);
            assert_eq!(kind, 12);
            let mut value = 0usize;
            assert_eq!(call(property, 19, &[addr_of_mut!(value) as u64]), S_OK);
            assert_eq!(com_call_release(property), 0);
            assert_eq!(hstring_to_rust(value), "text\0tail");
            WindowsDeleteString(value);
            assert!(to_object(0).is_null());
            assert_eq!(to_string(0, null_mut()), 0);
            let ty = values::get_type::<0>(std::ptr::null());
            assert_eq!(to_string(1, ty), 0);
            com_call_release(ty);
        }
    }

    unsafe extern "win64" fn array_qi(
        p: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if read_guid(iid) != Some(ARRAYS[3]) {
            return E_NOINTERFACE;
        }
        out.write_unaligned(p);
        S_OK
    }
    unsafe extern "win64" fn unref(_: *mut c_void) -> u32 {
        1
    }
    unsafe extern "win64" fn array_ids(
        _: *mut c_void,
        n: *mut u32,
        out: *mut *mut Guid,
    ) -> HRESULT {
        get_iids_fn(2, n, [IID_IWeakReferenceSource, ARRAYS[3]].as_ptr(), out)
    }
    unsafe extern "win64" fn array_value(
        _: *mut c_void,
        n: *mut u32,
        out: *mut *mut i32,
    ) -> HRESULT {
        let buf = CoTaskMemAlloc(8).cast::<i32>();
        if buf.is_null() {
            return E_OUTOFMEMORY;
        }
        buf.write_unaligned(-19);
        buf.add(1).write_unaligned(32);
        out.write_unaligned(buf);
        n.write_unaligned(2);
        S_OK
    }

    #[test]
    fn secondary_interface_forwards_typed_reference_array_and_rejects_wrong_kind() {
        unsafe {
            static VT: OnceLock<[usize; 7]> = OnceLock::new();
            let owner = crate::com::register_vtable_once(&VT, || {
                [
                    array_qi as *const () as usize,
                    unref as *const () as usize,
                    unref as *const () as usize,
                    array_ids as *const () as usize,
                    0,
                    0,
                    array_value as *const () as usize,
                ]
            });
            let mut obj = [owner, array_vtable(null_mut())];
            let secondary = obj.as_mut_ptr().add(1).cast();
            let mut ty = 0i32;
            assert_eq!(call(secondary, 6, &[addr_of_mut!(ty) as u64]), S_OK);
            assert_eq!(ty, 1028);
            let mut n = 0u32;
            let mut data: *mut i32 = null_mut();
            let args = [addr_of_mut!(n) as u64, addr_of_mut!(data) as u64];
            assert_eq!(call(secondary, 29, &args), S_OK);
            assert_eq!(n, 2);
            assert_eq!(
                (data.read_unaligned(), data.add(1).read_unaligned()),
                (-19, 32)
            );
            CoTaskMemFree(data.cast());
            assert_eq!(call(secondary, 27, &args), MISMATCH);
            assert_eq!(n, 0);
            assert!(data.is_null());
            let mut scalar = [owner, box_vtable(null_mut())];
            let prop = scalar.as_mut_ptr().add(1).cast();
            assert_eq!(call(prop, 6, &[addr_of_mut!(ty) as u64]), S_OK);
            assert_eq!(ty, 20);
            assert_eq!(call(prop, 11, &[addr_of_mut!(ty) as u64]), E_NOTIMPL);
            assert_eq!(ty, 20);
        }
    }
}
