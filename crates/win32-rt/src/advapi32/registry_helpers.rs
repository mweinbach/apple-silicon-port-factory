//! Registry convenience functions on the process-local registry.
//!
//! Adapted from Wine 12.0-rc2, dlls/advapi32/registry.c and
//! dlls/kernelbase/registry.c and server/registry.c. Copyright 1996 Marcus Meissner,
//! 1998 Matthew Becker, 1999 Sylvain St-Germain and Alexandre Julliard,
//! 2017 Dmitry Timoshkov, 2019 Nikolay Sivov for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::strings::{from_ansi_opt, from_wide_opt, strlen, to_wide_z, wcslen};
use std::ptr::{null, null_mut};

const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const KEY_QUERY_VALUE: u32 = 1;
const KEY_SET_VALUE: u32 = 2;
const ERROR_BAD_NETPATH: u32 = 53;
const ERROR_NOACCESS: u32 = 998;

pub unsafe extern "win64" fn RegCreateKeyW(key: HANDLE, sub: LPCWSTR, out: *mut HANDLE) -> u32 {
    registry_create_inheriting(key, sub, MAXIMUM_ALLOWED, out)
}

pub unsafe extern "win64" fn RegCreateKeyA(key: HANDLE, sub: LPCSTR, out: *mut HANDLE) -> u32 {
    let wide = from_ansi_opt(sub).map(|v| to_wide_z(&v));
    RegCreateKeyW(key, wide.as_ref().map_or(null(), |v| v.as_ptr()), out)
}

pub unsafe extern "win64" fn RegEnumKeyW(
    key: HANDLE,
    index: u32,
    name: LPWSTR,
    mut chars: u32,
) -> u32 {
    RegEnumKeyExW(
        key,
        index,
        name,
        &mut chars,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    )
}

pub unsafe extern "win64" fn RegEnumKeyA(
    key: HANDLE,
    index: u32,
    name: LPSTR,
    mut chars: u32,
) -> u32 {
    RegEnumKeyExA(
        key,
        index,
        name,
        &mut chars,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    )
}

// Wine kernelbase/registry.c opens the current user's SID under HKEY_USERS.
// All guest tokens here use one SID, with the actual user hive stored under
// "hkcu". Opening by identity must bypass any RegOverridePredefKey mapping.
pub(super) unsafe fn open_user_root(root: &str, access: u32, out: *mut HANDLE) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut reg = registry().lock().unwrap();
    if !reg.keys.contains_key(root) {
        out.write_unaligned(null_mut());
        return ERROR_FILE_NOT_FOUND;
    }
    let key = reg.open_key(root, access);
    drop(reg);
    out.write_unaligned(handles::insert(key));
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegOpenCurrentUser(access: u32, out: *mut HANDLE) -> u32 {
    open_user_root("hkcu", access, out)
}

pub unsafe extern "win64" fn RegConnectRegistryW(
    machine: LPCWSTR,
    key: HANDLE,
    out: *mut HANDLE,
) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let machine = from_wide_opt(machine).unwrap_or_default();
    if !machine.is_empty() {
        let name = machine.strip_prefix(r"\\").unwrap_or(&machine);
        // Use the guest identity from GetComputerNameW. Remote hosts never
        // share the local registry, and no network traffic is necessary.
        if !name.eq_ignore_ascii_case(&crate::config::app_config().computer_name) {
            return ERROR_BAD_NETPATH;
        }
    }
    RegOpenKeyW(key, null(), out)
}

pub unsafe extern "win64" fn RegConnectRegistryA(
    machine: LPCSTR,
    key: HANDLE,
    out: *mut HANDLE,
) -> u32 {
    let wide = from_ansi_opt(machine).map(|s| to_wide_z(&s));
    RegConnectRegistryW(wide.as_ref().map_or(null(), |s| s.as_ptr()), key, out)
}

enum SubkeyOp {
    Write,
    Read,
    Delete,
}

/// A NULL or empty path targets the supplied handle itself. Only the set
/// operations create missing subkeys. Never close the caller's handle.
unsafe fn with_subkey(
    key: HANDLE,
    sub: LPCWSTR,
    op: SubkeyOp,
    f: impl FnOnce(HANDLE) -> u32,
) -> u32 {
    if sub.is_null() || sub.read_unaligned() == 0 {
        return f(key);
    }
    let mut child = null_mut();
    let status = match op {
        SubkeyOp::Write => registry_create_inheriting(key, sub, KEY_SET_VALUE, &mut child),
        SubkeyOp::Read => RegOpenKeyExW(key, sub, 0, KEY_QUERY_VALUE, &mut child),
        SubkeyOp::Delete => RegOpenKeyExW(key, sub, 0, KEY_SET_VALUE, &mut child),
    };
    if status != ERROR_SUCCESS {
        return status;
    }
    let result = f(child);
    RegCloseKey(child);
    result
}

pub unsafe extern "win64" fn RegSetKeyValueW(
    key: HANDLE,
    sub: LPCWSTR,
    name: LPCWSTR,
    ty: u32,
    data: *const c_void,
    bytes: u32,
) -> u32 {
    with_subkey(key, sub, SubkeyOp::Write, |h| {
        if invalid_data_ptr(data, bytes) {
            return ERROR_NOACCESS;
        }
        RegSetValueExW(h, name, 0, ty, data.cast(), bytes)
    })
}

pub unsafe extern "win64" fn RegSetKeyValueA(
    key: HANDLE,
    sub: LPCSTR,
    name: LPCSTR,
    ty: u32,
    data: *const c_void,
    bytes: u32,
) -> u32 {
    let wide = from_ansi_opt(sub).map(|s| to_wide_z(&s));
    with_subkey(
        key,
        wide.as_ref().map_or(null(), |s| s.as_ptr()),
        SubkeyOp::Write,
        |h| {
            if invalid_data_ptr(data, bytes) {
                return ERROR_NOACCESS;
            }
            RegSetValueExA(h, name, 0, ty, data.cast(), bytes)
        },
    )
}

fn invalid_data_ptr(data: *const c_void, bytes: u32) -> bool {
    (data.is_null() && bytes != 0) || (!data.is_null() && (data as usize) < 0x1_0000)
}

pub unsafe extern "win64" fn RegDeleteKeyValueW(key: HANDLE, sub: LPCWSTR, name: LPCWSTR) -> u32 {
    with_subkey(key, sub, SubkeyOp::Delete, |h| RegDeleteValueW(h, name))
}

pub unsafe extern "win64" fn RegDeleteKeyValueA(key: HANDLE, sub: LPCSTR, name: LPCSTR) -> u32 {
    let wide = from_ansi_opt(sub).map(|s| to_wide_z(&s));
    with_subkey(
        key,
        wide.as_ref().map_or(null(), |s| s.as_ptr()),
        SubkeyOp::Delete,
        |h| RegDeleteValueA(h, name),
    )
}

// RegSetValue always stores a complete, NUL-terminated default REG_SZ.
// Unlike RegSetValueEx, the caller-supplied count is ignored.
pub unsafe extern "win64" fn RegSetValueW(
    key: HANDLE,
    sub: LPCWSTR,
    ty: u32,
    data: LPCWSTR,
    _count: u32,
) -> u32 {
    if ty != REG_SZ || data.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(bytes) = u32::try_from((wcslen(data) + 1) * 2) else {
        return ERROR_INVALID_PARAMETER;
    };
    RegSetKeyValueW(key, sub, null(), ty, data.cast(), bytes)
}

pub unsafe extern "win64" fn RegSetValueA(
    key: HANDLE,
    sub: LPCSTR,
    ty: u32,
    data: LPCSTR,
    _count: u32,
) -> u32 {
    if ty != REG_SZ || data.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(bytes) = u32::try_from(strlen(data) + 1) else {
        return ERROR_INVALID_PARAMETER;
    };
    RegSetKeyValueA(key, sub, null(), ty, data.cast(), bytes)
}

unsafe fn query_default(
    key: HANDLE,
    sub: LPCWSTR,
    data: *mut u8,
    bytes: *mut i32,
    ansi: bool,
) -> u32 {
    with_subkey(key, sub, SubkeyOp::Read, |h| {
        let status = if ansi {
            RegQueryValueExA(h, null(), null_mut(), null_mut(), data, bytes.cast())
        } else {
            RegQueryValueExW(h, null(), null_mut(), null_mut(), data, bytes.cast())
        };
        if status != ERROR_FILE_NOT_FOUND {
            return status;
        }
        // Only a missing *value* produces an empty string. Failure to open
        // the requested key propagates from with_subkey unchanged.
        let required = if ansi { 1 } else { 2 };
        if !bytes.is_null() {
            let short = !data.is_null() && bytes.read_unaligned() < required;
            bytes.write_unaligned(required);
            if short {
                return ERROR_MORE_DATA;
            }
        }
        if !data.is_null() {
            std::ptr::write_bytes(data, 0, required as usize);
        }
        ERROR_SUCCESS
    })
}

pub unsafe extern "win64" fn RegQueryValueW(
    key: HANDLE,
    sub: LPCWSTR,
    data: LPWSTR,
    bytes: *mut i32,
) -> u32 {
    query_default(key, sub, data.cast(), bytes, false)
}

pub unsafe extern "win64" fn RegQueryValueA(
    key: HANDLE,
    sub: LPCSTR,
    data: LPSTR,
    bytes: *mut i32,
) -> u32 {
    let wide = from_ansi_opt(sub).map(|s| to_wide_z(&s));
    query_default(
        key,
        wide.as_ref().map_or(null(), |s| s.as_ptr()),
        data,
        bytes,
        true,
    )
}

pub unsafe extern "win64" fn RegCopyTreeA(src: HANDLE, sub: LPCSTR, dst: HANDLE) -> u32 {
    let wide = from_ansi_opt(sub).map(|s| to_wide_z(&s));
    RegCopyTreeW(src, wide.as_ref().map_or(null(), |s| s.as_ptr()), dst)
}

pub unsafe extern "win64" fn RegCopyTreeW(src: HANDLE, sub: LPCWSTR, dst: HANDLE) -> u32 {
    let mut reg = registry().lock().unwrap();
    let base =
        match resolve_key_with_access(src, KEY_QUERY_VALUE | 8 /* KEY_ENUMERATE_SUB_KEYS */) {
            Ok(path) => path,
            Err(error) => return error,
        };
    let src = join_reg_path(&base, &from_wide_opt(sub).unwrap_or_default());
    let dst = match resolve_key_with_access(dst, KEY_SET_VALUE | 4 /* KEY_CREATE_SUB_KEY */) {
        Ok(path) => path,
        Err(error) => return error,
    };
    if !reg.keys.contains_key(&src) || !reg.keys.contains_key(&dst) {
        return ERROR_FILE_NOT_FOUND;
    }

    // Snapshot the source before inserting anything, including when the
    // destination is itself a descendant. Match only complete components.
    // A selected subkey contributes its contents, not an extra path level.
    let prefix = format!("{src}\\");
    let entries: Vec<_> = reg
        .keys
        .range(src.clone()..)
        .take_while(|(path, _)| *path == &src || path.starts_with(&src))
        .filter(|(path, _)| *path == &src || path.starts_with(&prefix))
        .map(|(path, values)| {
            let target = format!("{dst}{}", &path[src.len()..]);
            let display = reg.key_names.get(path).cloned();
            (target, display, values.clone())
        })
        .collect();

    let mut created_in = Vec::new();
    let mut written = Vec::new();
    for (target, display, values) in entries {
        if !reg.keys.contains_key(&target) {
            if let Some(parent) = parent_reg_path(&target) {
                let volatile = reg.metadata.get(parent).is_some_and(|m| m.volatile);
                reg.metadata.entry(target.clone()).or_default().volatile = volatile;
                reg.record_write(parent);
                created_in.push(parent.to_owned());
            }
            reg.record_write(&target);
            if let Some(name) = display {
                reg.key_names.insert(target.clone(), name);
            }
        }
        let dest_values = reg.keys.entry(target.clone()).or_default();
        if !values.is_empty() {
            dest_values.extend(values);
            reg.record_write(&target);
            written.push(target);
        }
    }
    let names: Vec<_> = created_in.iter().map(String::as_str).collect();
    let sets: Vec<_> = written.iter().map(String::as_str).collect();
    let mut fired = reg.take_triggered(&names, REG_NOTIFY_CHANGE_NAME);
    fired.extend(reg.take_triggered(&sets, REG_NOTIFY_CHANGE_LAST_SET));
    drop(reg);
    signal_reg_events(fired);
    ERROR_SUCCESS
}

// The new name is one component. The key, all descendants, existing handles
// and remaining one-shot notifications move together under the registry lock.
pub unsafe extern "win64" fn RegRenameKey(key: HANDLE, sub: LPCWSTR, new_name: LPCWSTR) -> u32 {
    const KEY_WRITE: u32 = 0x20006;
    let sub_name = from_wide_opt(sub);
    let new_name = from_wide_opt(new_name).unwrap_or_default();
    if sub_name.is_none() && new_name.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut reg = registry().lock().unwrap();
    let base = match resolve_key_path(key) {
        Ok(path) => path,
        Err(e) => return e,
    };
    let old = join_reg_path(&base, sub_name.as_deref().unwrap_or_default());
    if !reg.keys.contains_key(&old) {
        return ERROR_FILE_NOT_FOUND;
    }
    if new_name.is_empty()
        || new_name.contains(['\\', '/'])
        || new_name.encode_utf16().count() > 255
    {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(parent) = parent_reg_path(&old) else {
        return ERROR_ACCESS_DENIED;
    };
    if old == base {
        if let Err(error) = resolve_key_with_access(key, KEY_WRITE) {
            return error;
        }
    }
    if new_name.eq_ignore_ascii_case("wow6432node") || old.ends_with("\\wow6432node") {
        return ERROR_INVALID_PARAMETER;
    }
    let new = join_reg_path(parent, &new_name);
    if reg.keys.contains_key(&new) {
        return ERROR_ACCESS_DENIED;
    }
    let moved: Vec<_> = reg
        .keys
        .keys()
        .filter(|name| path_matches_watch(&old, true, name))
        .cloned()
        .collect();
    for name in moved {
        let renamed = format!("{new}{}", &name[old.len()..]);
        if let Some(values) = reg.keys.remove(&name) {
            reg.keys.insert(renamed.clone(), values);
        }
        if let Some(display) = reg.key_names.remove(&name) {
            reg.key_names.insert(renamed.clone(), display);
        }
        if let Some(metadata) = reg.metadata.remove(&name) {
            reg.metadata.insert(renamed.clone(), metadata);
        }
        if let Some(weak) = reg.open_paths.remove(&name) {
            if let Some(path) = weak.upgrade() {
                *path.write().unwrap() = Some(renamed.clone());
                reg.open_paths.insert(renamed, weak);
            }
        }
    }
    reg.key_names.insert(new.clone(), new_name);
    reg.record_write(&new);
    reg.record_write(parent);
    let fired = reg.take_triggered(&[&old, parent], REG_NOTIFY_CHANGE_NAME);
    for watch in &mut reg.watchers {
        if path_matches_watch(&old, true, &watch.path) {
            watch.path.replace_range(..old.len(), &new);
        }
        if let Some(other) = watch.secondary.as_mut() {
            if path_matches_watch(&old, true, other) {
                other.replace_range(..old.len(), &new);
            }
        }
    }
    drop(reg);
    signal_reg_events(fired);
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volatile_key_implicit_children_inherit_and_explicit_creations_remain_checked() {
        unsafe {
            let mut user = null_mut();
            assert_eq!(RegOpenCurrentUser(0xf003f, &mut user), ERROR_SUCCESS);
            let base = to_wide_z("PortTestVolatileSubkeyLifetime");
            let mut root = null_mut();
            let mut disposition = 0;
            assert_eq!(
                RegCreateKeyExW(
                    user,
                    base.as_ptr(),
                    0,
                    null_mut(),
                    1,
                    0xf003f,
                    null_mut(),
                    &mut root,
                    &mut disposition
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disposition, REG_CREATED_NEW_KEY);
            let sub = to_wide_z("Implicit\\DefaultIcon");
            let data = to_wide_z("example");
            let mut other = root;
            assert_eq!(
                RegCreateKeyExW(
                    root,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    1,
                    null_mut(),
                    &mut other,
                    &mut disposition
                ),
                ERROR_CHILD_MUST_BE_VOLATILE
            );
            assert!(other.is_null());
            assert_eq!(
                RegOpenKeyW(root, to_wide_z("Implicit").as_ptr(), &mut other),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                RegSetValueW(root, sub.as_ptr(), REG_SZ, data.as_ptr(), 0),
                ERROR_SUCCESS
            );
            let mut actual = [0u16; 16];
            let mut size = 32;
            assert_eq!(
                RegQueryValueW(root, sub.as_ptr(), actual.as_mut_ptr(), &mut size),
                ERROR_SUCCESS
            );
            assert_eq!(&actual[..size as usize / 2], data.as_slice());
            assert_eq!(
                RegCreateKeyExW(
                    root,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xf003f,
                    null_mut(),
                    &mut other,
                    &mut disposition
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disposition, REG_OPENED_EXISTING_KEY);
            let mut nested = null_mut();
            let source = to_wide_z(r"SourceList\Net");
            for expected in [REG_CREATED_NEW_KEY, REG_OPENED_EXISTING_KEY] {
                assert_eq!(
                    registry_create_inheriting_with_disposition(
                        other, source.as_ptr(), 0x2001f, &mut nested, &mut disposition,
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!(disposition, expected);
                assert_eq!(RegCloseKey(nested), ERROR_SUCCESS);
            }
            let leaf = b"Leaf\0".as_ptr();
            assert_eq!(
                RegCreateKeyExA(
                    other,
                    leaf,
                    0,
                    null_mut(),
                    0,
                    1,
                    null_mut(),
                    &mut nested,
                    null_mut()
                ),
                ERROR_CHILD_MUST_BE_VOLATILE
            );
            assert_eq!(
                RegCreateKeyExA(
                    other,
                    leaf,
                    0,
                    null_mut(),
                    1,
                    1,
                    null_mut(),
                    &mut nested,
                    null_mut()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(nested), ERROR_SUCCESS);
            assert_eq!(
                RegCreateKeyA(other, b"Legacy\0".as_ptr(), &mut nested),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(nested), ERROR_SUCCESS);
            assert_eq!(
                RegSetKeyValueA(
                    other,
                    b"Other\0".as_ptr(),
                    null(),
                    REG_BINARY,
                    [42u8].as_ptr().cast(),
                    1
                ),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(other), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(root), ERROR_SUCCESS);
            assert_eq!(RegDeleteTreeW(user, base.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(user), ERROR_SUCCESS);
        }
    }

    #[test]
    fn legacy_registry_default_values_and_local_handles() {
        unsafe {
            let mut user = null_mut();
            assert_eq!(RegOpenCurrentUser(0x20019, &mut user), ERROR_SUCCESS);
            let mut h = null_mut();
            let key = b"PortTestDefaultValue\0".as_ptr();
            assert_eq!(RegCreateKeyA(user, key, &mut h), ERROR_SUCCESS);
            let mut reserved = 0;
            assert_eq!(
                RegQueryValueExA(h, null(), &mut reserved, null_mut(), null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                RegQueryValueExW(h, null(), &mut reserved, null_mut(), null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            let mut bytes = 0;
            assert_eq!(
                RegQueryValueA(h, null(), null_mut(), &mut bytes),
                ERROR_SUCCESS
            );
            assert_eq!(bytes, 1);
            assert_eq!(
                RegSetValueA(h, null(), REG_DWORD, b"1\0".as_ptr(), 0),
                ERROR_INVALID_PARAMETER
            );
            let value = "café\0".as_bytes();
            assert_eq!(
                RegSetValueA(h, null(), REG_SZ, value.as_ptr(), 0),
                ERROR_SUCCESS
            );
            let mut raw = [0xcdu8; 12];
            let buf = raw.as_mut_ptr().add(1).cast::<u16>();
            bytes = 8;
            assert_eq!(
                RegQueryValueW(
                    user,
                    to_wide_z("PortTestDefaultValue").as_ptr(),
                    buf,
                    &mut bytes
                ),
                ERROR_MORE_DATA
            );
            assert_eq!(bytes, 10);
            assert_eq!(raw[1], 0xcd);
            assert_eq!(RegQueryValueW(h, null(), buf, &mut bytes), ERROR_SUCCESS);
            assert_eq!(crate::strings::from_wide(buf), "café");
            assert_eq!((raw[0], raw[11]), (0xcd, 0xcd));
            let mut conn = null_mut();
            assert_eq!(RegConnectRegistryW(null(), h, &mut conn), ERROR_SUCCESS);
            // Wine advapi32/registry.c uses legacy RegOpenKeyW(h, NULL), which
            // returns h itself. The local alias and h have one close obligation.
            assert_eq!(conn, h);
            conn = null_mut();
            assert_eq!(
                RegConnectRegistryA(b"remote-not-this-host\0".as_ptr(), h, &mut conn),
                ERROR_BAD_NETPATH
            );
            assert!(conn.is_null());
            assert_eq!(RegCloseKey(h), ERROR_SUCCESS);
            assert_eq!(RegDeleteTreeA(user, key), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(user), ERROR_SUCCESS);
        }
    }

    #[test]
    fn copy_tree_merges_selected_children_and_keeps_unrelated_values() {
        unsafe {
            let mut user = null_mut();
            assert_eq!(RegOpenCurrentUser(0x20019, &mut user), ERROR_SUCCESS);
            let source = to_wide_z("PortTestCopySource");
            let target = to_wide_z("PortTestCopyTarget");
            let mut src = null_mut();
            let mut dst = null_mut();
            assert_eq!(
                RegCreateKeyW(user, source.as_ptr(), &mut src),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegCreateKeyW(user, target.as_ptr(), &mut dst),
                ERROR_SUCCESS
            );
            let child = b"branch\\Child\0".as_ptr();
            let name = b"Value\0".as_ptr();
            let value = 0x1234_5678u32;
            assert_eq!(
                RegSetKeyValueA(
                    src,
                    child,
                    name,
                    REG_DWORD,
                    (&value as *const u32).cast(),
                    4
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueA(dst, null(), REG_SZ, b"keep\0".as_ptr(), 5),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegCopyTreeA(src, b"absent\0".as_ptr(), dst),
                ERROR_FILE_NOT_FOUND
            );
            let mut read_only = null_mut();
            assert_eq!(
                RegOpenKeyExW(user, target.as_ptr(), 0, 0x20019, &mut read_only),
                ERROR_SUCCESS
            );
            assert_eq!(RegCopyTreeW(src, null(), read_only), ERROR_ACCESS_DENIED);
            assert_eq!(
                RegSetKeyValueA(
                    read_only,
                    null(),
                    null(),
                    REG_DWORD,
                    (&value as *const u32).cast(),
                    4
                ),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                RegDeleteKeyValueW(read_only, null(), null()),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(RegCloseKey(read_only), ERROR_SUCCESS);
            assert_eq!(RegCopyTreeA(src, b"branch\0".as_ptr(), dst), ERROR_SUCCESS);
            let mut raw = [0xcdu8; 14];
            let buf = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(RegEnumKeyW(dst, 0, buf, 5), ERROR_MORE_DATA);
            assert_eq!(RegEnumKeyW(dst, 0, buf, 6), ERROR_SUCCESS);
            assert_eq!(crate::strings::from_wide(buf), "Child");
            assert_eq!((raw[0], raw[13]), (0xcd, 0xcd));
            let mut size = 4;
            let mut found = 0u32;
            let sub = b"Child\0".as_ptr();
            assert_eq!(
                RegGetValueA(
                    dst,
                    sub,
                    name,
                    0,
                    null_mut(),
                    (&mut found as *mut u32).cast(),
                    &mut size
                ),
                ERROR_SUCCESS
            );
            assert_eq!(found, value);
            assert_eq!(RegDeleteKeyValueA(dst, sub, name), ERROR_SUCCESS);
            assert_eq!(RegDeleteKeyValueA(dst, sub, name), ERROR_FILE_NOT_FOUND);
            let mut keep = [0u8; 5];
            let mut bytes = 5;
            assert_eq!(
                RegQueryValueA(dst, null(), keep.as_mut_ptr(), &mut bytes),
                ERROR_SUCCESS
            );
            assert_eq!(&keep, b"keep\0");
            assert_eq!(RegCloseKey(src), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(dst), ERROR_SUCCESS);
            assert_eq!(RegDeleteTreeW(user, source.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegDeleteTreeW(user, target.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(user), ERROR_SUCCESS);
        }
    }

    #[test]
    fn query_info_and_enumeration_accept_unaligned_guest_fields() {
        unsafe {
            let mut user = null_mut();
            assert_eq!(RegOpenCurrentUser(0x20019, &mut user), ERROR_SUCCESS);
            let mut h = null_mut();
            let key = to_wide_z("PortTestUnalignedInfo");
            assert_eq!(RegCreateKeyW(user, key.as_ptr(), &mut h), ERROR_SUCCESS);
            let value_name = to_wide_z("é");
            assert_eq!(
                RegSetKeyValueW(
                    h,
                    null(),
                    value_name.as_ptr(),
                    REG_BINARY,
                    b"abc".as_ptr().cast(),
                    3
                ),
                ERROR_SUCCESS
            );
            let mut fields = [0xcdu8; 54];
            let start = fields.as_mut_ptr().add(1);
            let name = start.cast::<u16>();
            let field = |i: usize| start.add(8 + i * 4).cast::<u32>();
            let ft = start.add(44).cast::<u64>();
            field(0).write_unaligned(2);
            assert_eq!(
                RegQueryInfoKeyW(
                    h,
                    name,
                    field(0),
                    null_mut(),
                    field(1),
                    field(2),
                    field(3),
                    field(4),
                    field(5),
                    field(6),
                    field(7),
                    ft
                ),
                ERROR_SUCCESS
            );
            assert_eq!(name.read_unaligned(), 0);
            assert_eq!(
                (0..8)
                    .map(|i| field(i).read_unaligned())
                    .collect::<Vec<_>>(),
                [0, 0, 0, 0, 1, 1, 3, 0]
            );
            let last_write = ft.read_unaligned();
            assert_ne!(last_write, 0);
            assert_eq!(
                last_write,
                super::super::registry_key_info(h, None, 1)
                    .unwrap()
                    .modified
            );
            field(0).write_unaligned(2);
            assert_eq!(
                RegEnumValueW(
                    h,
                    0,
                    name,
                    field(0),
                    null_mut(),
                    field(1),
                    null_mut(),
                    field(2)
                ),
                ERROR_SUCCESS
            );
            assert_eq!(name.read_unaligned(), 0xe9);
            assert_eq!(name.add(1).read_unaligned(), 0);
            assert_eq!(
                (
                    field(0).read_unaligned(),
                    field(1).read_unaligned(),
                    field(2).read_unaligned()
                ),
                (1, REG_BINARY, 3)
            );
            assert_eq!(
                RegQueryInfoKeyA(
                    h,
                    name.cast(),
                    field(0),
                    null_mut(),
                    field(1),
                    field(2),
                    field(3),
                    field(4),
                    field(5),
                    field(6),
                    field(7),
                    ft
                ),
                ERROR_SUCCESS
            );
            assert_eq!(start.read(), 0);
            assert_eq!(field(0).read_unaligned(), 0);
            assert_eq!((fields[0], fields[53]), (0xcd, 0xcd));
            assert_eq!(RegCloseKey(h), ERROR_SUCCESS);
            assert_eq!(RegDeleteTreeW(user, key.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(user), ERROR_SUCCESS);
        }
    }

    #[test]
    fn rename_moves_descendants_and_delete_recreate_never_revives_open_handles() {
        unsafe {
            let mut user = null_mut();
            let mut key = null_mut();
            let mut child = null_mut();
            let mut reader = null_mut();
            let mut reopened = null_mut();
            let old = to_wide_z("PortTestRegRenameOld");
            let new = to_wide_z("PortTestRegRenameNew");
            let leaf = to_wide_z("Child");
            let destination = to_wide_z("PortTestRegRenameNew\\Child");
            assert_eq!(RegOpenCurrentUser(0x2001f, &mut user), ERROR_SUCCESS);
            assert_eq!(RegCreateKeyW(user, old.as_ptr(), &mut key), ERROR_SUCCESS);
            assert_eq!(RegCreateKeyW(key, leaf.as_ptr(), &mut child), ERROR_SUCCESS);
            assert_eq!(
                RegOpenKeyExW(user, old.as_ptr(), 0, 0x20019, &mut reader),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegRenameKey(reader, null(), new.as_ptr()),
                ERROR_ACCESS_DENIED
            );
            let separators = to_wide_z(r"\/");
            assert_eq!(
                RegRenameKey(reader, separators.as_ptr(), new.as_ptr()),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(RegDeleteTreeW(reader, null()), ERROR_ACCESS_DENIED);
            assert_eq!(
                RegDeleteTreeW(reader, separators.as_ptr()),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                RegDeleteKeyExW(reader, separators.as_ptr(), 0, 0),
                ERROR_ACCESS_DENIED
            );
            // The leaf has no children and a full-access handle. A separators-only
            // name must still not alias the legitimate empty-string deletion.
            assert_eq!(
                RegDeleteKeyExW(child, separators.as_ptr(), 0, 0),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(RegFlushKey(child), ERROR_SUCCESS);
            assert_eq!(RegRenameKey(key, null(), null()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                RegRenameKey(key, to_wide_z("Missing").as_ptr(), null()),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                RegRenameKey(key, null(), destination.as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(RegRenameKey(key, null(), new.as_ptr()), ERROR_SUCCESS);
            assert_eq!(
                RegOpenKeyW(user, old.as_ptr(), &mut reopened),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                RegOpenKeyW(user, destination.as_ptr(), &mut reopened),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueA(child, null(), REG_SZ, b"ok\0".as_ptr(), 3),
                ERROR_SUCCESS
            );
            let mut buf = [0u8; 3];
            let mut len = 3;
            assert_eq!(
                RegQueryValueA(reopened, null(), buf.as_mut_ptr(), &mut len),
                ERROR_SUCCESS
            );
            assert_eq!(&buf, b"ok\0");
            assert_eq!(RegDeleteTreeW(user, new.as_ptr()), ERROR_SUCCESS);
            assert_eq!(
                RegSetValueA(child, null(), REG_SZ, b"no\0".as_ptr(), 3),
                ERROR_KEY_DELETED
            );
            assert_eq!(RegFlushKey(reader), ERROR_KEY_DELETED);
            let mut replacement = null_mut();
            assert_eq!(
                RegCreateKeyW(user, destination.as_ptr(), &mut replacement),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueA(child, null(), REG_SZ, b"no\0".as_ptr(), 3),
                ERROR_KEY_DELETED
            );
            assert_eq!(
                RegQueryValueExW(
                    replacement,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(RegDeleteTreeW(user, new.as_ptr()), ERROR_SUCCESS);
            for h in [child, key, reader, reopened, replacement, user] {
                assert_eq!(RegCloseKey(h), ERROR_SUCCESS);
            }
        }
    }
}
