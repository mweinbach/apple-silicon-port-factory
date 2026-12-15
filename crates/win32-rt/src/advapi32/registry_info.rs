//! Registry metadata shared by the Win32 and NT query paths.
//!
//! ABI references: Microsoft Learn, RegQueryInfoKey and RegEnumKeyEx,
//! and Wine 12.0-rc2 dlls/kernelbase/registry.c and include/winternl.h.
//! Copyright 1996 Marcus Meissner, 1998 Matthew Becker, 1999 Sylvain
//! St-Germain and Alexandre Julliard, 2017 Dmitry Timoshkov, 2019
//! Nikolay Sivov for CodeWeavers and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    direct_subkeys, join_reg_path, predefined_name, registry, resolve_key_with_access, Registry,
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_KEY_DELETED,
    ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS,
};
use crate::types::{err::ERROR_NOT_ENOUGH_MEMORY, now_filetime, HANDLE};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Metadata {
    // Private ownership follows the key's lifetime, never just its name.
    pub(super) registration: Option<Arc<super::registration::Owner>>,
    pub(super) security: Option<super::object_security::Security>,
    pub(super) class: String,
    pub(super) modified: u64,
    pub(super) volatile: bool,
}

impl Registry {
    pub(super) fn record_write(&mut self, path: &str) {
        self.metadata.entry(path.to_owned()).or_default().modified = now_filetime();
        crate::misc::kernelbase::note_tz_registry_write(path);
        crate::misc::msi::note_msi_registry_write();
    }

    fn attributes(&self, path: &str) -> (&str, u64) {
        // Built-in and TSV records have no source timestamp. A guest
        // mutation supplies their first observable last-write time.
        self.metadata
            .get(path)
            .map_or(("", 0), |m| (&m.class, m.modified))
    }

    fn display_path(&self, path: &str) -> String {
        let (root, _) = path.split_once('\\').unwrap_or((path, ""));
        let mut display = root.to_ascii_uppercase();
        let mut start = root.len() + 1;
        while start < path.len() {
            let end = path[start..].find('\\').map_or(path.len(), |i| i + start);
            let leaf = self
                .key_names
                .get(&path[..end])
                .map_or(&path[start..end], String::as_str);
            display.push('\\');
            display.push_str(leaf);
            start = end + 1;
        }
        display
    }

    fn selected_path(&self, key: HANDLE, index: Option<u32>, required: u32) -> Result<String, u32> {
        // The registry lock covers the open path, rename/deletion state and
        // value data so a single call never mixes two different records.
        let path = resolve_key_with_access(key, required)?;
        if !self.keys.contains_key(&path) {
            return Err(ERROR_KEY_DELETED);
        }
        match index {
            None => Ok(path),
            Some(i) => {
                let children = direct_subkeys(self, &path);
                let child = children.get(i as usize).ok_or(ERROR_NO_MORE_ITEMS)?;
                Ok(join_reg_path(&path, child))
            }
        }
    }

    fn describe(&self, path: &str) -> Result<RegistryKeyInfo, u32> {
        let values = self.keys.get(path).ok_or(ERROR_KEY_DELETED)?;
        let children = direct_subkeys(self, path);
        let (class, modified) = self.attributes(path);
        let mut max_name = 0;
        let mut max_class = 0;
        for name in &children {
            max_name = max_name.max(wide_bytes(name));
            let (cls, _) = self.attributes(&join_reg_path(path, name));
            max_class = max_class.max(wide_bytes(cls));
        }
        Ok(RegistryKeyInfo {
            path: self.display_path(path),
            class: class.to_owned(),
            modified,
            subkeys: children.len() as u32,
            max_name,
            max_class,
            values: values.len() as u32,
            max_value_name: values
                .values()
                .map(|v| wide_bytes(&v.name))
                .max()
                .unwrap_or(0),
            max_value_data: values
                .values()
                .map(|v| v.data.len() as u32)
                .max()
                .unwrap_or(0),
        })
    }
}

fn wide_bytes(text: &str) -> u32 {
    (text.encode_utf16().count() * 2) as u32
}

/// Native limits are in bytes, excluding any terminating UTF-16 NUL.
#[derive(Debug)]
pub(crate) struct RegistryKeyInfo {
    pub path: String,
    pub class: String,
    pub modified: u64,
    pub subkeys: u32,
    pub max_name: u32,
    pub max_class: u32,
    pub values: u32,
    pub max_value_name: u32,
    pub max_value_data: u32,
}

/// Open a typed, read-only query handle from an already validated NT
/// object name. Predefined constants here identify native hives, independent
/// of Win32 process-local RegOverridePredefKey mappings.
pub(crate) fn registry_native_open(
    root: HANDLE,
    sub: &str,
    access: u32,
    inherit: bool,
) -> Result<HANDLE, u32> {
    // Allow only KEY_READ, its generic mappings and the native 64-bit view.
    if access == 0 || access & 0x300 == 0x300 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if access & 0x200 != 0 {
        return Err(crate::types::err::ERROR_NOT_SUPPORTED);
    }
    if access & !0xa002_0119 != 0 {
        return Err(super::ERROR_ACCESS_DENIED);
    }
    if sub.contains(['/', '\0'])
        || (!sub.is_empty()
            && sub
                .split('\\')
                .any(|s| s.is_empty() || s.encode_utf16().count() > 255))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut reg = registry().lock().unwrap();
    let base = match predefined_name(root) {
        Some("HKPD") => return Err(ERROR_INVALID_HANDLE),
        Some(name) => name.to_ascii_lowercase(),
        None => resolve_key_with_access(root, 0)?,
    };
    let path = join_reg_path(&base, sub);
    if !reg.keys.contains_key(&path) {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    let key = reg.open_key(&path, access);
    drop(reg);
    let flags = if inherit {
        crate::handles::HANDLE_FLAG_INHERIT
    } else {
        0
    };
    Ok(crate::handles::insert_with_flags(key, flags))
}

pub(crate) fn registry_key_info(
    key: HANDLE,
    index: Option<u32>,
    require: u32,
) -> Result<RegistryKeyInfo, u32> {
    if predefined_name(key).is_some() {
        return Err(ERROR_INVALID_HANDLE);
    }
    let reg = registry().lock().unwrap();
    let path = reg.selected_path(key, index, require)?;
    reg.describe(&path)
}

pub(crate) fn registry_value_info(
    key: HANDLE,
    name: Option<&str>,
    index: u32,
) -> Result<(String, u32, Vec<u8>), u32> {
    if predefined_name(key).is_some() {
        return Err(ERROR_INVALID_HANDLE);
    }
    let reg = registry().lock().unwrap();
    let path = resolve_key_with_access(key, 1 /* KEY_QUERY_VALUE */)?;
    let entries = reg.keys.get(&path).ok_or(ERROR_KEY_DELETED)?;
    let value = match name {
        Some(name) => entries
            .get(&name.to_ascii_lowercase())
            .ok_or(ERROR_FILE_NOT_FOUND)?,
        None => entries
            .values()
            .nth(index as usize)
            .ok_or(ERROR_NO_MORE_ITEMS)?,
    };
    Ok((value.name.clone(), value.ty, owned_data(&value.data)?))
}

fn owned_data(bytes: &[u8]) -> Result<Vec<u8>, u32> {
    let mut data = Vec::new();
    data.try_reserve_exact(bytes.len())
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    data.extend_from_slice(bytes);
    Ok(data)
}

// OpenNT srvini.c, BaseSrvSaveMappingTarget. Only '#' mappings participate
// in initial import. USR: selects the user hive; absolute paths are system.
fn ini_import_scope(value: &super::RegValue) -> u32 {
    if value.ty != super::REG_SZ || value.data.len() % 2 != 0 || value.data.len() > 65536 {
        return 0;
    }
    let units = value.data.chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|&c| c != 0);
    let Ok(target) = char::decode_utf16(units).collect::<Result<String, _>>() else { return 0 };
    let path = target.trim_start_matches(['!', '@', '#']);
    if !target[..target.len() - path.len()].contains('#') {
        return 0;
    }
    if path.is_empty() || path.starts_with('\\') {
        return 1;
    }
    match path.get(..4) {
        Some(prefix) if !path[4..].starts_with('\\') && prefix.eq_ignore_ascii_case("USR:") => 2,
        Some(prefix) if !path[4..].starts_with('\\') && prefix.eq_ignore_ascii_case("SYS:") => 1,
        _ => 0,
    }
}

/// Capture whole file / application / variable triples in one registry view.
/// No guest pointer is accessed while taking this snapshot.
pub(crate) fn win31_ini_mappings(flags: u32, capacity: usize) -> Vec<u16> {
    const ROOT: &str = r"hklm\software\microsoft\windows nt\currentversion\inifilemapping";
    let reg = registry().lock().unwrap();
    let mut out = Vec::new();
    for (path, values) in reg.keys.range(ROOT.to_owned()..) {
        let Some(rest) = path.strip_prefix(ROOT) else { break };
        let (file, section) = if rest.is_empty() {
            ("", None)
        } else if let Some(tail) = rest.strip_prefix('\\') {
            if let Some((file, section)) = tail.split_once('\\') {
                if section.contains('\\') { continue }
                let parent = &path[..path.len() - section.len() - 1];
                (reg.key_names.get(parent).map_or(file, String::as_str),
                 Some(reg.key_names.get(path).map_or(section, String::as_str)))
            } else {
                (reg.key_names.get(path).map_or(tail, String::as_str), None)
            }
        } else {
            continue;
        };
        for value in values.values() {
            if (rest.is_empty() && !value.name.is_empty()) || flags & ini_import_scope(value) == 0 {
                continue;
            }
            let fields = match section {
                Some(section) => [file, section, value.name.as_str()],
                None => [file, value.name.as_str(), ""],
            };
            let len: usize = fields.iter().map(|s| s.encode_utf16().count() + 1).sum();
            // BaseDllCheckInitFromIniFile uses a strict inequality even
            // after allowing for the list terminator. Skip non-fitting rows.
            if out.len() + len + 1 < capacity {
                for field in fields {
                    out.extend(field.encode_utf16().chain([0]));
                }
            }
        }
    }
    out
}

/// RtlQueryRegistryValues callbacks may reenter the registry. Capture all
/// selected names and data under one lock before any callback runs.
pub(crate) fn registry_values_snapshot(
    key: HANDLE,
    name: Option<&str>,
    count_limit: usize,
    bytes_limit: usize,
) -> Result<Vec<(String, u32, Vec<u8>)>, u32> {
    if predefined_name(key).is_some() {
        return Err(ERROR_INVALID_HANDLE);
    }
    let reg = registry().lock().unwrap();
    let path = resolve_key_with_access(key, 1 /* KEY_QUERY_VALUE */)?;
    let entries = reg.keys.get(&path).ok_or(ERROR_KEY_DELETED)?;
    let one = match name {
        Some(name) => Some(
            entries
                .get(&name.to_ascii_lowercase())
                .ok_or(ERROR_FILE_NOT_FOUND)?,
        ),
        None => None,
    };
    let count = if one.is_some() { 1 } else { entries.len() };
    if count > count_limit {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut budget = bytes_limit;
    let mut snapshots = Vec::new();
    snapshots
        .try_reserve_exact(count)
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    let mut append = |v: &super::RegValue| -> Result<(), u32> {
        budget = budget
            .checked_sub(wide_bytes(&v.name) as usize)
            .and_then(|rest| rest.checked_sub(v.data.len()))
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        snapshots.push((v.name.clone(), v.ty, owned_data(&v.data)?));
        Ok(())
    };
    if let Some(value) = one {
        append(value)?;
    } else {
        for value in entries.values() {
            append(value)?;
        }
    }
    Ok(snapshots)
}

/// Snapshot a complete NtQueryMultipleValueKey request in one read. Repeated
/// names retain request order while sharing the same immutable byte buffer.
pub(crate) fn registry_value_batch(
    key: HANDLE,
    names: &[String],
) -> Result<Vec<(u32, Arc<Vec<u8>>)>, u32> {
    if predefined_name(key).is_some() {
        return Err(ERROR_INVALID_HANDLE);
    }
    let reg = registry().lock().unwrap();
    let path = resolve_key_with_access(key, 1 /* KEY_QUERY_VALUE */)?;
    let entries = reg.keys.get(&path).ok_or(ERROR_KEY_DELETED)?;
    let mut values = Vec::new();
    values
        .try_reserve_exact(names.len())
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    let mut seen = std::collections::BTreeMap::new();
    for name in names {
        let value = entries
            .get(&name.to_ascii_lowercase())
            .ok_or(ERROR_FILE_NOT_FOUND)?;
        let bytes = match seen.entry(value.name.as_str()) {
            std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(Arc::new(owned_data(&value.data)?))
            }
        };
        values.push((value.ty, Arc::clone(bytes)));
    }
    Ok(values)
}

fn units(text: &str, wide: bool) -> u32 {
    if wide {
        wide_bytes(text) / 2
    } else {
        text.len() as u32
    }
}

unsafe fn send_text(text: &str, dest: *mut u8, wide: bool) {
    if wide {
        for (i, ch) in text.encode_utf16().chain([0]).enumerate() {
            dest.cast::<u16>().add(i).write_unaligned(ch);
        }
    } else {
        std::ptr::copy_nonoverlapping(text.as_ptr(), dest, text.len());
        dest.add(text.len()).write(0);
    }
}

pub(super) unsafe fn enumerate(
    key: HANDLE,
    index: u32,
    wide: bool,
    name: *mut u8,
    cch: *mut u32,
    class: *mut u8,
    ccls: *mut u32,
    modified: *mut u64,
) -> u32 {
    if cch.is_null() || name.is_null() || (!class.is_null() && ccls.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let reg = registry().lock().unwrap();
    let path = match reg.selected_path(key, Some(index), 8 /* KEY_ENUMERATE_SUB_KEYS */) {
        Ok(path) => path,
        Err(e) => return e,
    };
    let leaf = reg
        .key_names
        .get(&path)
        .map_or_else(|| path.rsplit('\\').next().unwrap_or(""), String::as_str);
    let (cls, time) = reg.attributes(&path);
    let n = units(leaf, wide);
    let c = units(cls, wide);
    if !modified.is_null() {
        modified.write_unaligned(time);
    }
    if cch.read_unaligned() <= n || (!class.is_null() && ccls.read_unaligned() <= c) {
        return ERROR_MORE_DATA;
    }
    send_text(leaf, name, wide);
    cch.write_unaligned(n);
    if !class.is_null() {
        send_text(cls, class, wide);
    }
    if !ccls.is_null() {
        ccls.write_unaligned(c);
    }
    ERROR_SUCCESS
}

pub(super) unsafe fn query(
    key: HANDLE,
    wide: bool,
    class: *mut u8,
    ccls: *mut u32,
    subkeys: *mut u32,
    max_subkey: *mut u32,
    max_class: *mut u32,
    values: *mut u32,
    max_value_name: *mut u32,
    max_value_len: *mut u32,
    sec_desc: *mut u32,
    modified: *mut u64,
) -> u32 {
    if !class.is_null() && ccls.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let info = {
        let reg = registry().lock().unwrap();
        match reg
            .selected_path(key, None, 1 /* KEY_QUERY_VALUE */)
            .and_then(|path| reg.describe(&path))
        {
            Ok(info) => info,
            Err(e) => return e,
        }
    };
    let count = units(&info.class, wide);
    let short = !class.is_null() && ccls.read_unaligned() <= count;
    if !class.is_null() && !short {
        send_text(&info.class, class, wide);
    }
    for (dst, value) in [
        (ccls, count),
        (subkeys, info.subkeys),
        (max_subkey, info.max_name / 2),
        (max_class, info.max_class / 2),
        (values, info.values),
        (max_value_name, info.max_value_name / 2),
        (max_value_len, info.max_value_data),
        (sec_desc, 0), // Registry ACLs are not stored by this backend.
    ] {
        if !dst.is_null() {
            dst.write_unaligned(value);
        }
    }
    if !modified.is_null() {
        modified.write_unaligned(info.modified);
    }
    if short {
        ERROR_MORE_DATA
    } else {
        ERROR_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        RegCloseKey, RegCreateKeyExA, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW,
        RegEnumKeyExA, RegEnumKeyExW, RegOverridePredefKey, RegQueryInfoKeyA, RegQueryInfoKeyW,
        RegRenameKey, RegSetValueExW, ERROR_ACCESS_DENIED, REG_BINARY, REG_SZ,
    };
    use super::*;
    use crate::strings::{from_wide, to_wide_z};
    use std::ptr::{null, null_mut};

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;

    struct Tree {
        name: Vec<u16>,
        root: HANDLE,
        child: HANDLE,
    }

    impl Tree {
        unsafe fn create(top: &str) -> Self {
            let name = to_wide_z(top);
            let (mut root, mut child) = (null_mut(), null_mut());
            let mut disp = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    name.as_ptr(),
                    0,
                    null_mut(),
                    1,
                    0xf003f,
                    null_mut(),
                    &mut root,
                    &mut disp
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, 1);
            let mut cls = "Ångström\0".as_bytes().to_vec();
            assert_eq!(
                RegCreateKeyExA(
                    root,
                    c"Original".as_ptr().cast(),
                    0,
                    cls.as_mut_ptr(),
                    1,
                    0xf003f,
                    null_mut(),
                    &mut child,
                    &mut disp
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, 1);
            Self { name, root, child }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.child);
                RegCloseKey(self.root);
                RegDeleteTreeW(HKCU, self.name.as_ptr());
            }
        }
    }

    #[test]
    fn native_views_keep_original_case_class_data_and_tombstones() {
        unsafe {
            let tree = Tree::create("NativeKeySnapshotTest");
            let child = registry_native_open(tree.root, "original", 1, true).unwrap();
            let only_enum = registry_native_open(tree.root, "ORIGINAL", 8, false).unwrap();
            assert_eq!(
                crate::handles::get_flags(child),
                Some(crate::handles::HANDLE_FLAG_INHERIT)
            );
            assert_eq!(crate::handles::get_flags(only_enum), Some(0));
            assert_eq!(
                registry_key_info(child, None, 8).unwrap_err(),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(
                registry_value_info(only_enum, Some(""), 0),
                Err(ERROR_ACCESS_DENIED)
            );
            assert_eq!(
                registry_key_info(tree.root, Some(1), 8).unwrap_err(),
                ERROR_NO_MORE_ITEMS
            );
            let info = registry_key_info(tree.root, None, 1).unwrap();
            assert_eq!((info.subkeys, info.max_name, info.max_class), (1, 16, 16));
            let info = registry_key_info(tree.root, Some(0), 8).unwrap();
            assert_eq!(info.path, r"HKCU\NativeKeySnapshotTest\Original");
            assert_eq!(info.class, "Ångström");
            assert_ne!(info.modified, 0);
            let key = to_wide_z("Title");
            assert_eq!(
                RegSetValueExW(
                    tree.child,
                    key.as_ptr(),
                    0,
                    REG_BINARY,
                    [4u8, 5, 6].as_ptr(),
                    3
                ),
                0
            );
            assert_eq!(
                RegSetValueExW(tree.child, null(), 0, REG_SZ, [9u8, 0].as_ptr(), 2),
                0
            );
            assert_eq!(registry_value_batch(child, &[]).unwrap().len(), 0);
            assert_eq!(
                registry_value_batch(only_enum, &[]),
                Err(ERROR_ACCESS_DENIED)
            );
            assert_eq!(
                registry_value_batch(child, &["title".into(), "missing".into()]),
                Err(ERROR_FILE_NOT_FOUND)
            );
            let snapshot =
                registry_value_batch(child, &["TITLE".into(), "".into(), "Title".into()]).unwrap();
            assert_eq!(
                snapshot.iter().map(|v| v.0).collect::<Vec<_>>(),
                [REG_BINARY, REG_SZ, REG_BINARY]
            );
            assert!(Arc::ptr_eq(&snapshot[0].1, &snapshot[2].1));
            assert!(!Arc::ptr_eq(&snapshot[0].1, &snapshot[1].1));
            assert_eq!(
                registry_values_snapshot(only_enum, None, 2, 15),
                Err(ERROR_ACCESS_DENIED)
            );
            assert_eq!(
                registry_values_snapshot(child, None, 1, 15),
                Err(ERROR_NOT_ENOUGH_MEMORY)
            );
            assert_eq!(
                registry_values_snapshot(child, None, 2, 14),
                Err(ERROR_NOT_ENOUGH_MEMORY)
            );
            assert_eq!(
                registry_values_snapshot(child, Some("absent"), 1, 0),
                Err(ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(
                registry_values_snapshot(child, Some("TITLE"), 1, 12),
                Err(ERROR_NOT_ENOUGH_MEMORY)
            );
            let all = registry_values_snapshot(child, None, 2, 15).unwrap();
            assert_eq!(
                registry_values_snapshot(child, Some("tItLe"), 1, 13).unwrap(),
                all[1..]
            );
            let first = registry_value_info(child, None, 0).unwrap();
            assert_eq!(first, ("".to_owned(), REG_SZ, vec![9, 0]));
            let second = registry_value_info(child, Some("tItLe"), 99).unwrap();
            assert_eq!(second, ("Title".to_owned(), REG_BINARY, vec![4, 5, 6]));
            assert_eq!(registry_value_info(child, None, 1).unwrap(), second);
            assert_eq!(
                registry_value_info(child, None, 2),
                Err(ERROR_NO_MORE_ITEMS)
            );
            assert_eq!(
                registry_value_info(child, Some("absent"), 0),
                Err(ERROR_FILE_NOT_FOUND)
            );
            let info = registry_key_info(child, None, 1).unwrap();
            assert_eq!(
                (info.values, info.max_value_name, info.max_value_data),
                (2, 10, 3)
            );
            assert_eq!(RegDeleteValueW(tree.child, key.as_ptr()), ERROR_SUCCESS);
            assert_eq!(all, vec![first, second.clone()]);
            assert_eq!(second.2, vec![4, 5, 6]);
            assert_eq!(snapshot[0].1.as_slice(), &[4, 5, 6]);
            let renamed = to_wide_z("Moved");
            assert_eq!(
                RegRenameKey(tree.child, null(), renamed.as_ptr()),
                ERROR_SUCCESS
            );
            let info = registry_key_info(child, None, 1).unwrap();
            assert_eq!(info.path, r"HKCU\NativeKeySnapshotTest\Moved");
            assert_eq!(info.class, "Ångström");
            assert_eq!(RegDeleteTreeW(tree.root, renamed.as_ptr()), ERROR_SUCCESS);
            assert_eq!(
                registry_key_info(child, None, 1).unwrap_err(),
                ERROR_KEY_DELETED
            );
            assert_eq!(registry_value_info(child, None, 0), Err(ERROR_KEY_DELETED));
            assert_eq!(
                registry_native_open(child, "", 1, false),
                Err(ERROR_KEY_DELETED)
            );
            assert_eq!(RegCloseKey(child), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(only_enum), ERROR_SUCCESS);
            assert_eq!(
                registry_key_info(child, None, 1).unwrap_err(),
                ERROR_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn native_open_uses_real_hive_and_rejects_non_read_rights() {
        unsafe {
            let tree = Tree::create("NativeKeyRootTest");
            assert_eq!(
                registry_key_info(HKCU, None, 1).unwrap_err(),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                registry_value_info(HKCU, Some(""), 0),
                Err(ERROR_INVALID_HANDLE)
            );
            for (access, err) in [
                (0, ERROR_INVALID_PARAMETER),
                (2, ERROR_ACCESS_DENIED),
                (0x301, ERROR_INVALID_PARAMETER),
                (0x201, crate::types::err::ERROR_NOT_SUPPORTED),
            ] {
                assert_eq!(registry_native_open(HKCU, "", access, false), Err(err));
            }
            assert_eq!(
                registry_native_open(tree.root, r"Name\\Leaf", 1, false),
                Err(ERROR_INVALID_PARAMETER)
            );
            assert_eq!(
                registry_native_open(tree.root, "absent", 1, false),
                Err(ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(RegOverridePredefKey(HKCU, tree.child), ERROR_SUCCESS);
            let root = registry_native_open(HKCU, "", 0x8000_0100, false);
            let from_absolute = registry_native_open(HKCU, r"NativeKeyRootTest\Original", 1, false);
            assert_eq!(RegOverridePredefKey(HKCU, null_mut()), ERROR_SUCCESS);
            let (root, from_absolute) = (root.unwrap(), from_absolute.unwrap());
            assert_ne!(root, HKCU);
            assert_eq!(registry_key_info(root, None, 1).unwrap().path, "HKCU");
            assert_eq!(
                registry_key_info(from_absolute, None, 1).unwrap().class,
                "Ångström"
            );
            assert_eq!(RegCloseKey(root), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(from_absolute), ERROR_SUCCESS);
        }
    }

    #[test]
    fn win32_class_names_and_times_use_the_same_metadata_with_odd_buffers() {
        unsafe {
            let tree = Tree::create("NativeWin32MetadataTest");
            let mut bytes = [0xaau8; 90];
            let name = bytes.as_mut_ptr().add(1);
            let cls = name.add(32);
            let n = name.add(64).cast::<u32>();
            let c = n.add(1);
            let m = c.add(1);
            let ft = m.add(1).cast::<u64>();
            let current = registry_key_info(tree.child, None, 1).unwrap();
            let query = |key, out| {
                RegQueryInfoKeyW(
                    key,
                    out,
                    c,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    m,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    ft,
                )
            };
            c.write_unaligned(8);
            assert_eq!(query(tree.child, cls.cast()), ERROR_MORE_DATA);
            assert_eq!(c.read_unaligned(), 8);
            assert_eq!(ft.read_unaligned(), current.modified);
            assert_eq!(cls.read(), 0xaa);
            c.write_unaligned(9);
            assert_eq!(query(tree.child, cls.cast()), ERROR_SUCCESS);
            assert_eq!(from_wide(cls.cast()), "Ångström");
            assert_eq!(c.read_unaligned(), 8);
            assert_eq!(query(tree.root, null_mut()), ERROR_SUCCESS);
            assert_eq!(m.read_unaligned(), 8);
            c.write_unaligned(11);
            assert_eq!(
                RegQueryInfoKeyA(
                    tree.child,
                    cls,
                    c,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    ft
                ),
                ERROR_SUCCESS
            );
            assert_eq!(c.read_unaligned(), 10);
            assert_eq!(&bytes[33..44], "Ångström\0".as_bytes());
            c.write_unaligned(8);
            n.write_unaligned(9);
            assert_eq!(
                RegEnumKeyExW(tree.root, 0, name.cast(), n, null_mut(), cls.cast(), c, ft),
                ERROR_MORE_DATA
            );
            assert_eq!((n.read_unaligned(), c.read_unaligned()), (9, 8));
            assert_eq!(name.read(), 0xaa);
            c.write_unaligned(9);
            assert_eq!(
                RegEnumKeyExW(tree.root, 0, name.cast(), n, null_mut(), cls.cast(), c, ft),
                ERROR_SUCCESS
            );
            assert_eq!(ft.read_unaligned(), current.modified);
            assert_eq!(from_wide(name.cast()), "Original");
            assert_eq!(from_wide(cls.cast()), "Ångström");
            n.write_unaligned(9);
            c.write_unaligned(11);
            assert_eq!(
                RegEnumKeyExA(tree.root, 0, name, n, null_mut(), cls, c, ft),
                ERROR_SUCCESS
            );
            assert_eq!((n.read_unaligned(), c.read_unaligned()), (8, 10));
            assert_eq!(&bytes[1..10], b"Original\0");
            assert_eq!(&bytes[33..44], "Ångström\0".as_bytes());
            assert_eq!((bytes[0], bytes[89]), (0xaa, 0xaa));
        }
    }
}
