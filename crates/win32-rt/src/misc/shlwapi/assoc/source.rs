//! SHLWAPI #544. Adapted from ReactOS dll/win32/shlwapi/querysrc.cpp
//! (Copyright 2026 Katayama Hirofumi MZ, LGPL-2.0-or-later). Interface
//! versions, method order and access rights also follow Geoff Chappell's
//! QuerySourceCreateFromKey, IQuerySource and IObjectWithRegistryKey notes.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    accessible, checked_units, guid, null, null_mut, reg, win32, ComObj, Guid, IID_IUnknown, Key,
    E_UNEXPECTED, FILE_NOT_FOUND, KEY_READ, STRING_LIMIT,
};
use crate::com;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::types::*;
use std::sync::{Arc, OnceLock};

mod names;

const QUERY_XP: Guid = guid("c7478486-7583-49e7-a6c2-faf8f02bc30e");
const QUERY_VISTA: Guid = guid("7bc28ac2-0d9c-4941-bb9a-72becb184fac");
const REGISTRY_XP: Guid = guid("5747c63f-1de8-423f-980f-00cb07f4c45b");
const REGISTRY_VISTA: Guid = guid("d960050c-f4e1-4294-ac4b-598913605923");
const MISMATCH: HRESULT = 0x8007_065du32 as HRESULT; // ERROR_DATATYPE_MISMATCH
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;

#[repr(C)]
struct Source {
    // A second interface on the same reference-counted allocation. QI for
    // IUnknown from either interface always returns the primary pointer.
    registry: *const usize,
    key: Arc<Key>,
    old: bool,
}

type Object = *mut ComObj<Source>;
type Registry = *mut *const usize;

fn primary(this: Registry) -> Object {
    this.cast::<u8>()
        .wrapping_sub(std::mem::offset_of!(ComObj<Source>, inner))
        .cast()
}

unsafe extern "win64" fn query(this: Object, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if this.is_null() || !accessible(iid, 1, false) {
        return E_POINTER;
    }
    let (query, registry) = if ComObj::inner(this).old {
        (QUERY_XP, REGISTRY_XP)
    } else {
        (QUERY_VISTA, REGISTRY_VISTA)
    };
    let requested = iid.read_unaligned();
    let ptr = if requested == query || requested == IID_IUnknown {
        this.cast()
    } else if requested == registry {
        (&raw mut (*this).inner.registry).cast()
    } else {
        return E_NOINTERFACE;
    };
    ComObj::add_ref(this);
    out.write_unaligned(ptr);
    S_OK
}

unsafe extern "win64" fn registry_query(
    this: Registry,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    query(primary(this), iid, out)
}
unsafe extern "win64" fn registry_add_ref(this: Registry) -> u32 {
    ComObj::add_ref(primary(this))
}
unsafe extern "win64" fn registry_release(this: Registry) -> u32 {
    ComObj::release(primary(this))
}

// QuerySourceCreateFromKey creates an initialized object. SetKey can only
// supply the initial handle to an uninitialized registry source.
unsafe extern "win64" fn set_key(_: Registry, _: HANDLE) -> HRESULT {
    E_UNEXPECTED
}

unsafe extern "win64" fn get_key(this: Registry, access: u32, out: *mut HANDLE) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    let source = ComObj::inner(primary(this));
    out.write_unaligned(null_mut());
    win32(reg::RegOpenKeyExW(source.key.raw(), null(), 0, access, out))
}

unsafe extern "win64" fn get_key_xp(this: Registry, out: *mut HANDLE) -> HRESULT {
    get_key(this, MAXIMUM_ALLOWED, out)
}

unsafe fn valid_name(name: LPCWSTR) -> bool {
    name.is_null() || checked_units(name, STRING_LIMIT).is_ok_and(|s| s.len() < STRING_LIMIT)
}

unsafe fn read_value(
    this: Object,
    sub: LPCWSTR,
    name: LPCWSTR,
    direct: bool,
) -> Result<(u32, Vec<u8>), HRESULT> {
    if !valid_name(sub) || !valid_name(name) {
        return Err(E_INVALIDARG);
    }
    let source = ComObj::inner(this);
    let root = source.key.raw();
    // RegQueryValueEx returns REG_EXPAND_SZ unchanged for QueryValueDirect.
    let child;
    let key = if direct && !sub.is_null() && sub.read_unaligned() != 0 {
        let mut raw = null_mut();
        if reg::RegOpenKeyExW(root, sub, 0, KEY_READ, &mut raw) != 0 {
            return Err(E_FAIL);
        }
        child = Key(raw as usize);
        child.raw()
    } else {
        root
    };
    let mut kind = 0;
    let mut read = |dest: *mut u8, len: *mut u32| {
        if direct {
            reg::RegQueryValueExW(key, name, null_mut(), &mut kind, dest, len)
        } else {
            reg::RegGetValueW(key, sub, name, 0, &mut kind, dest.cast(), len)
        }
    };
    let mut size = 0;
    let status = read(null_mut(), &mut size);
    if status != 0 {
        return Err(win32(status));
    }
    let mut data = Vec::new();
    data.try_reserve_exact(size as usize)
        .map_err(|_| E_OUTOFMEMORY)?;
    data.resize(size as usize, 0);
    let status = read(data.as_mut_ptr(), &mut size);
    if status != 0 {
        return Err(win32(status));
    }
    data.truncate(size as usize);
    Ok((kind, data))
}

unsafe extern "win64" fn string(
    this: Object,
    sub: LPCWSTR,
    name: LPCWSTR,
    out: *mut LPWSTR,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let bytes = match read_value(this, sub, name, false) {
        Ok((1, data)) if data.len() % 2 == 0 => data,
        Ok(_) => return MISMATCH,
        Err(hr) => return hr,
    };
    let count = bytes.chunks_exact(2).take_while(|u| *u != [0, 0]).count();
    if count == 0 && (name.is_null() || name.read_unaligned() == 0) {
        return FILE_NOT_FOUND;
    }
    let result = CoTaskMemAlloc((count + 1) * 2).cast::<u16>();
    if result.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), result.cast(), count * 2);
    result.add(count).write_unaligned(0);
    out.write_unaligned(result);
    S_OK
}

unsafe extern "win64" fn dword(
    this: Object,
    sub: LPCWSTR,
    name: LPCWSTR,
    out: *mut u32,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    match read_value(this, sub, name, false) {
        Ok((4, bytes)) if bytes.len() == 4 => {
            out.write_unaligned(u32::from_le_bytes(bytes.try_into().unwrap()));
            S_OK
        }
        Ok(_) => MISMATCH,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn identifier(
    this: Object,
    sub: LPCWSTR,
    name: LPCWSTR,
    out: *mut Guid,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_INVALIDARG;
    }
    let mut str = null_mut();
    let hr = string(this, sub, name, &mut str);
    if hr < 0 {
        return hr;
    }
    let success = crate::misc::shlwapi::GUIDFromStringW(str, out.cast());
    CoTaskMemFree(str.cast());
    if success != FALSE {
        S_OK
    } else {
        MISMATCH
    }
}

unsafe extern "win64" fn exists(this: Object, sub: LPCWSTR, name: LPCWSTR) -> HRESULT {
    if !valid_name(sub) || !valid_name(name) {
        return E_INVALIDARG;
    }
    let key = ComObj::inner(this).key.raw();
    win32(reg::RegGetValueW(
        key,
        sub,
        name,
        0,
        null_mut(),
        null_mut(),
        null_mut(),
    ))
}

unsafe extern "win64" fn direct(
    this: Object,
    sub: LPCWSTR,
    name: LPCWSTR,
    out: *mut LPVOID,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let (kind, data) = match read_value(this, sub, name, true) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };
    // FLAGGED_BYTE_BLOB in wtypes.idl starts with two ULONGs. Allocate
    // at least sizeof(FLAGGED_BYTE_BLOB), including its one-byte trailer.
    let blob = CoTaskMemAlloc((data.len() + 8).max(12)).cast::<u32>();
    if blob.is_null() {
        return E_OUTOFMEMORY;
    }
    blob.write_unaligned(kind);
    blob.add(1).write_unaligned(data.len() as u32);
    std::ptr::copy_nonoverlapping(data.as_ptr(), blob.add(2).cast(), data.len());
    out.write_unaligned(blob.cast());
    S_OK
}

unsafe extern "win64" fn set_value(
    this: Object,
    sub: LPCWSTR,
    name: LPCWSTR,
    kind: u32,
    count: u32,
    data: LPCVOID,
) -> HRESULT {
    if !valid_name(sub) || !valid_name(name) {
        return E_INVALIDARG;
    }
    if count != 0 && !accessible(data.cast::<u8>(), count as usize, false) {
        return E_POINTER;
    }
    win32(reg::RegSetKeyValueW(
        ComObj::inner(this).key.raw(),
        sub,
        name,
        kind,
        data,
        count,
    ))
}

unsafe extern "win64" fn open(this: Object, sub: LPCWSTR, out: *mut LPVOID) -> HRESULT {
    create(
        ComObj::inner(this).key.raw(),
        sub,
        TRUE,
        &QUERY_VISTA,
        out,
        false,
    )
}

unsafe extern "win64" fn open_xp(
    this: Object,
    sub: LPCWSTR,
    create_sub: BOOL,
    out: *mut LPVOID,
) -> HRESULT {
    create(
        ComObj::inner(this).key.raw(),
        sub,
        create_sub,
        &QUERY_XP,
        out,
        true,
    )
}

fn source_table(old: bool) -> *const usize {
    static XP: OnceLock<[usize; 11]> = OnceLock::new();
    static VISTA: OnceLock<[usize; 11]> = OnceLock::new();
    com::register_vtable_once(if old { &XP } else { &VISTA }, || {
        let mut table = [
            query as *const () as usize,
            com::com_add_ref::<Source> as *const () as usize,
            com::com_release::<Source> as *const () as usize,
            names::values as *const () as usize,
            string as *const () as usize,
            dword as *const () as usize,
            identifier as *const () as usize,
            exists as *const () as usize,
            direct as *const () as usize,
            names::sources as *const () as usize,
            open as *const () as usize,
        ];
        if old {
            table[4] = names::sources as *const () as usize;
            table[5] = string as *const () as usize;
            table[6] = dword as *const () as usize;
            table[9] = open_xp as *const () as usize;
            table[10] = set_value as *const () as usize;
        }
        table
    })
}

fn registry_table(old: bool) -> *const usize {
    static XP: OnceLock<[usize; 5]> = OnceLock::new();
    static VISTA: OnceLock<[usize; 5]> = OnceLock::new();
    com::register_vtable_once(if old { &XP } else { &VISTA }, || {
        [
            registry_query as *const () as usize,
            registry_add_ref as *const () as usize,
            registry_release as *const () as usize,
            set_key as *const () as usize,
            if old {
                get_key_xp as *const () as usize
            } else {
                get_key as *const () as usize
            },
        ]
    })
}

unsafe fn create_with_access(
    root: HANDLE,
    sub: LPCWSTR,
    create_sub: BOOL,
    desired_access: u32,
    iid: *const Guid,
    out: *mut LPVOID,
    old: bool,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !accessible(iid, 1, false) {
        return E_POINTER;
    }
    if !valid_name(sub) || (create_sub != FALSE && sub.is_null()) {
        return E_INVALIDARG;
    }
    let mut key = null_mut();
    let access = if desired_access != 0 {
        desired_access
    } else if old {
        MAXIMUM_ALLOWED
    } else {
        KEY_READ
    };
    let status = if create_sub != FALSE {
        reg::registry_create_inheriting(root, sub, access, &mut key)
    } else {
        reg::RegOpenKeyExW(root, sub, 0, access, &mut key)
    };
    if status != 0 {
        return win32(status);
    }
    let this = ComObj::new(
        source_table(old),
        Source {
            registry: registry_table(old),
            key: Arc::new(Key(key as usize)),
            old,
        },
    );
    let hr = query(this, iid, out);
    ComObj::release(this);
    hr
}

unsafe fn create(
    root: HANDLE,
    sub: LPCWSTR,
    create_sub: BOOL,
    iid: *const Guid,
    out: *mut LPVOID,
    old: bool,
) -> HRESULT {
    create_with_access(root, sub, create_sub, 0, iid, out, old)
}

/// SHCORE #127 (`QuerySourceCreateFromKeyEx`, SHLWAPI 6.1+ #576).
/// Extends `QuerySourceCreateFromKey` with an explicit registry `ACCESS_MASK`
/// (`0` selects the default `KEY_READ` / pre-Vista `MAXIMUM_ALLOWED` access).
pub(in crate::misc) unsafe extern "win64" fn QuerySourceCreateFromKeyEx(
    root: HANDLE,
    sub: LPCWSTR,
    create_sub: BOOL,
    desired_access: u32,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    let version = crate::kernel32::sysinfo::GetVersion();
    create_with_access(root, sub, create_sub, desired_access, iid, out, version & 255 < 6)
}

pub(in crate::misc::shlwapi) unsafe extern "win64" fn QuerySourceCreateFromKey(
    root: HANDLE,
    sub: LPCWSTR,
    create_sub: BOOL,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    QuerySourceCreateFromKeyEx(root, sub, create_sub, 0, iid, out)
}

#[cfg(test)]
mod tests {
    use super::super::{
        tests::{put, Keys},
        HKCU,
    };
    use super::*;
    use crate::com::{com_call_slot_raw, ComPtr};
    use crate::strings::{from_wide, to_wide_z};

    unsafe fn source(root: &Key, old: bool) -> ComPtr {
        let mut out = null_mut();
        let iid = if old { QUERY_XP } else { QUERY_VISTA };
        assert_eq!(create(root.raw(), null(), FALSE, &iid, &mut out, old), S_OK);
        ComPtr::from_raw(out).unwrap()
    }

    unsafe fn call(obj: &ComPtr, slot: usize, args: &[u64]) -> HRESULT {
        com_call_slot_raw(obj.as_ptr(), slot, args).unwrap() as HRESULT
    }

    #[test]
    fn source_interfaces_share_identity_and_return_an_independent_key() {
        unsafe {
            let mut keys = Keys::default();
            let root = keys.create(HKCU, r"Software\PortSource-a19e");
            put(&root, "Value", "One");
            let object = source(&root, false);
            drop(root);
            assert_eq!(
                object.query_interface(&QUERY_XP).unwrap_err(),
                E_NOINTERFACE
            );
            let registry = object.query_interface(&REGISTRY_VISTA).unwrap();
            let same = registry.query_interface(&IID_IUnknown).unwrap();
            assert_eq!(same.as_ptr(), object.as_ptr());
            drop(same);
            assert_eq!(call(&registry, 3, &[0]), E_UNEXPECTED);
            let mut key: HANDLE = null_mut();
            assert_eq!(
                call(&registry, 4, &[KEY_READ as u64, (&raw mut key) as u64]),
                S_OK
            );
            drop(registry);
            drop(object);
            let key = Key(key as usize);
            assert_eq!(key.text("", Some("Value")).as_deref(), Some("One"));
            let mut result = key.raw();
            let sub = to_wide_z("Missing");
            assert_eq!(
                QuerySourceCreateFromKey(key.raw(), sub.as_ptr(), FALSE, &QUERY_VISTA, &mut result),
                FILE_NOT_FOUND
            );
            assert!(result.is_null());
            assert_eq!(
                QuerySourceCreateFromKey(key.raw(), sub.as_ptr(), TRUE, &QUERY_VISTA, &mut result),
                S_OK
            );
            drop(ComPtr::from_raw(result).unwrap());
            assert!(key.child("Missing").is_ok());
        }
    }

    #[test]
    fn query_slots_keep_direct_payloads_typed_and_return_owned_results() {
        unsafe {
            let mut keys = Keys::default();
            let root = keys.create(HKCU, r"Software\PortSource-b29e");
            let item = to_wide_z("Number");
            let id = to_wide_z("Identifier");
            put(
                &root,
                "Identifier",
                "{7BC28AC2-0D9C-4941-BB9A-72BECB184FAC}",
            );
            put(&root, "", "");
            let old = source(&root, true);
            assert_eq!(
                old.query_interface(&REGISTRY_VISTA).unwrap_err(),
                E_NOINTERFACE
            );
            let bytes = 0xacbf_011fu32.to_le_bytes();
            assert_eq!(
                call(
                    &old,
                    10,
                    &[0, item.as_ptr() as u64, 4, 4, bytes.as_ptr() as u64]
                ),
                S_OK
            );
            let object = source(&root, false);
            let mut data = [0xccu8; 18];
            let raw = data.as_mut_ptr().add(1);
            let get = |slot, name: LPCWSTR| call(&object, slot, &[0, name as u64, raw as u64]);
            assert_eq!(get(5, item.as_ptr()), S_OK);
            assert_eq!(&data[1..5], &bytes);
            assert_eq!(get(6, id.as_ptr()), S_OK);
            assert_eq!(raw.cast::<Guid>().read_unaligned(), QUERY_VISTA);
            assert_eq!((data[0], data[17]), (0xcc, 0xcc));
            assert_eq!(get(7, id.as_ptr()), S_OK);
            assert_eq!(get(4, item.as_ptr()), MISMATCH);
            assert!(raw.cast::<LPWSTR>().read_unaligned().is_null());
            assert_eq!(get(4, null()), FILE_NOT_FOUND);
            assert_eq!(get(4, id.as_ptr()), S_OK);
            let text = raw.cast::<LPWSTR>().read_unaligned();
            assert!(from_wide(text).starts_with("{7BC28AC2"));
            CoTaskMemFree(text.cast());
            assert_eq!(get(8, item.as_ptr()), S_OK);
            let blob = raw.cast::<*mut u8>().read_unaligned();
            assert_eq!(
                blob.cast::<[u32; 3]>().read_unaligned(),
                [4, 4, 0xacbf_011f]
            );
            CoTaskMemFree(blob.cast());
        }
    }

    #[test]
    fn enumerator_clones_have_independent_cursors_and_hold_the_live_key() {
        unsafe {
            let mut keys = Keys::default();
            let root = keys.create(HKCU, r"Software\PortSource-c39e");
            put(&root, "Alpha", "A");
            put(&root, "Beta", "B");
            let object = source(&root, false);
            let mut raw: LPVOID = null_mut();
            let out = (&raw mut raw) as u64;
            assert_eq!(call(&object, 3, &[out]), S_OK);
            let names = ComPtr::from_raw(raw).unwrap();
            drop(object);
            drop(root);
            assert_eq!(call(&names, 4, &[1]), S_OK);
            assert_eq!(call(&names, 6, &[out]), S_OK);
            let clone = ComPtr::from_raw(raw).unwrap();
            assert_eq!(call(&names, 5, &[]), S_OK);
            let mut data = [null_mut::<u16>(); 2];
            let mut n = 0u32;
            let args = [2, data.as_mut_ptr() as u64, (&raw mut n) as u64];
            assert_eq!(call(&clone, 3, &args), S_FALSE);
            assert_eq!(n, 1);
            assert_eq!(from_wide(data[0]), "Beta");
            CoTaskMemFree(data[0].cast());
            assert_eq!(call(&names, 3, &args), S_OK);
            assert_eq!(n, 2);
            assert_eq!(from_wide(data[0]), "Alpha");
            assert_eq!(from_wide(data[1]), "Beta");
            CoTaskMemFree(data[0].cast());
            CoTaskMemFree(data[1].cast());
            assert_eq!(call(&names, 3, &args), S_FALSE);
            assert_eq!(n, 0);
        }
    }

    #[test]
    fn query_source_create_from_key_ex_handles_access_create_and_errors() {
        unsafe {
            let mut keys = Keys::default();
            let root = keys.create(HKCU, r"Software\PortSource-ex71");
            let sub = to_wide_z("Child");

            // Missing subkey when create_sub == FALSE returns FILE_NOT_FOUND.
            let mut raw: LPVOID = null_mut();
            assert_eq!(
                QuerySourceCreateFromKeyEx(
                    root.raw(),
                    sub.as_ptr(),
                    FALSE,
                    KEY_READ,
                    &QUERY_VISTA,
                    &mut raw
                ),
                FILE_NOT_FOUND
            );
            assert!(raw.is_null());

            // Create subkey with explicit KEY_READ | KEY_WRITE (0x2001f) and unaligned IID/out.
            let mut iid_buf = [0x5au8; 18];
            iid_buf[1..17].copy_from_slice(&QUERY_VISTA.to_bytes());
            let mut out_buf = [0xa5u8; 10];
            let unaligned_out = out_buf.as_mut_ptr().add(1).cast::<LPVOID>();
            assert_eq!(
                QuerySourceCreateFromKeyEx(
                    root.raw(),
                    sub.as_ptr(),
                    TRUE,
                    0x2001f,
                    iid_buf.as_ptr().add(1).cast::<Guid>(),
                    unaligned_out,
                ),
                S_OK
            );
            assert_eq!((out_buf[0], out_buf[9]), (0xa5, 0xa5));
            let created = ComPtr::from_raw(unaligned_out.read_unaligned()).unwrap();

            // Write a value through the opened key, then query it through a default-access (0) Ex open.
            let mut writable = null_mut();
            assert_eq!(reg::RegOpenKeyExW(root.raw(), sub.as_ptr(), 0, 0x2, &mut writable), 0);
            let child = Key(writable as usize);
            put(&child, "Greeting", "HelloEx");
            drop(child);
            drop(created);

            let mut reopened: LPVOID = null_mut();
            assert_eq!(
                QuerySourceCreateFromKeyEx(
                    root.raw(),
                    sub.as_ptr(),
                    FALSE,
                    0,
                    &QUERY_VISTA,
                    &mut reopened
                ),
                S_OK
            );
            let obj = ComPtr::from_raw(reopened).unwrap();
            let name = to_wide_z("Greeting");
            let mut val: LPWSTR = null_mut();
            assert_eq!(
                call(&obj, 4, &[0, name.as_ptr() as u64, (&raw mut val) as u64]),
                S_OK
            );
            assert_eq!(from_wide(val), "HelloEx");
            CoTaskMemFree(val.cast());

            // Negative checks: null out, null iid, create_sub with null subkey.
            assert_eq!(
                QuerySourceCreateFromKeyEx(root.raw(), null(), FALSE, 0, &QUERY_VISTA, null_mut()),
                E_POINTER
            );
            assert_eq!(
                QuerySourceCreateFromKeyEx(root.raw(), null(), FALSE, 0, null(), &mut raw),
                E_POINTER
            );
            assert_eq!(
                QuerySourceCreateFromKeyEx(root.raw(), null(), TRUE, 0, &QUERY_VISTA, &mut raw),
                E_INVALIDARG
            );
        }
    }
}
