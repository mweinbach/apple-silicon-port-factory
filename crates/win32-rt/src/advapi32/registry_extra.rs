//! Additional operations on the guest registry.
//!
//! Adapted from Wine 12.0-rc2 dlls/advapi32/registry.c and
//! dlls/kernelbase/{registry,string}.c and server/registry.c.
//! Copyright 1996 Marcus Meissner, 1998 Matthew
//! Becker, 1999 Sylvain St-Germain and Alexandre Julliard, 2017 Dmitry
//! Timoshkov, 2019 Nikolay Sivov for CodeWeavers. Resource lookup follows
//! dlls/ntdll/{resource,locale}.c, Copyright 1993 Robert J. Amstadt, 1995
//! Thomas Sandford, 1996 Martin von Loewis, 1997 Marcus Meissner, 1995,
//! 2003, 2004, 2019 Alexandre Julliard. Tests informed by
//! dlls/advapi32/tests/registry.c, Copyright 2002 Alexandre Julliard and
//! 2010 André Hentschel.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::strings::from_wide_opt;
use std::io::{Read, Seek, SeekFrom};
use std::ptr::null_mut;
use std::sync::RwLock;

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const ROOT_COUNT: usize = HKEY_CURRENT_CONFIG - HKEY_CLASSES_ROOT + 1;

// A remap keeps an independent reference with the original access mask,
// just like DUPLICATE_SAME_ACCESS. The shared path tracks renames and
// deletion even after the caller has closed its copy of the handle.
static OVERRIDES: RwLock<[Option<Arc<RegKey>>; ROOT_COUNT]> =
    RwLock::new([const { None }; ROOT_COUNT]);

fn root_index(key: HANDLE) -> Option<usize> {
    predefined_name(key).map(|_| key as u32 as usize - HKEY_CLASSES_ROOT)
}

pub(super) fn overridden_key(key: HANDLE) -> Option<Arc<RegKey>> {
    let index = root_index(key)?;
    OVERRIDES.read().unwrap()[index].clone()
}

pub unsafe extern "win64" fn RegOverridePredefKey(root: HANDLE, replacement: HANDLE) -> u32 {
    let Some(index) = root_index(root) else {
        return ERROR_INVALID_HANDLE;
    };
    // Serialize the swap and retirement of watches with registration,
    // renames and deletion. No event is signaled while holding a lock.
    let mut reg = registry().lock().unwrap();
    let replacement = if replacement.is_null() {
        None
    } else {
        let Some(key) = handles::get_as::<RegKey>(replacement) else {
            return ERROR_INVALID_HANDLE;
        };
        if key.path.read().unwrap().is_none() {
            return ERROR_KEY_DELETED;
        }
        Some(key)
    };
    OVERRIDES.write().unwrap()[index] = replacement;
    crate::misc::kernelbase::note_tz_registry_override(root);
    crate::misc::msi::note_msi_registry_override(root);
    // RemapPredefinedHandleInternal closes the previous duplicate, completing
    // pending notifications on that handle. The guest can use either form
    // of the same predefined HKEY without affecting explicit open handles.
    let raw = HKEY_CLASSES_ROOT + index;
    let mut fired = reg.take_key_closed(raw);
    fired.extend(reg.take_key_closed(raw as i32 as usize));
    drop(reg);
    signal_reg_events(fired);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegDisablePredefinedCache() -> u32 {
    // As in DisablePredefinedHandleTableInternal, discard the current
    // HKCU reference, including an explicit override. Regular root lookups
    // in this registry already resolve afresh and never cache a handle.
    RegOverridePredefKey(HKCU, null_mut())
}

pub unsafe extern "win64" fn RegOpenUserClassesRoot(
    token: HANDLE,
    options: u32,
    access: u32,
    out: *mut HANDLE,
) -> u32 {
    if out.is_null() || options != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(error) = TokenObj::resolve(token, 8 /* TOKEN_QUERY */) {
        return error;
    }
    // This runtime has one user SID and one separate HKCR hive. Open the
    // user's underlying classes root independently of any process remap.
    registry_helpers::open_user_root("hkcr", access, out)
}

const REG_MUI_STRING_TRUNCATE: u32 = 1;
const MISSING_DATA: u32 = err::ERROR_RESOURCE_DATA_NOT_FOUND;
const DIRECTORY: u32 = 0x8000_0000;

// Read only the PE headers, integer directory entries and requested string.
// MUI references may point to large executables. Never allocate based on the
// file, image or resource directory size supplied by the guest.
fn read_mui_image<R: Read + Seek>(mut file: R, id: u16, locales: &[u16]) -> Result<Vec<u8>, u32> {
    fn read_at<R: Read + Seek>(
        file: &mut R,
        offset: usize,
        len: usize,
        missing: u32,
    ) -> Result<Vec<u8>, u32> {
        let mut data = vec![0; len];
        file.seek(SeekFrom::Start(offset as u64))
            .and_then(|_| file.read_exact(&mut data))
            .map_err(|error| error.raw_os_error().map(errno_to_win32).unwrap_or(missing))?;
        Ok(data)
    }

    let bad_image = err::ERROR_BAD_EXE_FORMAT;
    let dos = read_at(&mut file, 0, 64, bad_image)?;
    let nt = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as usize;
    // Match the DOS header range accepted by pe_image::probe_pe_arch_file.
    if &dos[..2] != b"MZ" || !(64..=16 * 1024 * 1024).contains(&nt) {
        return Err(bad_image);
    }
    let coff = read_at(&mut file, nt, 24, bad_image)?;
    let section_count = u16::from_le_bytes([coff[6], coff[7]]) as usize;
    let optional = u16::from_le_bytes([coff[20], coff[21]]) as usize;
    let headers = read_at(
        &mut file,
        0,
        nt + 24 + optional + 40 * section_count,
        bad_image,
    )?;
    let pe = pe_image::Pe::parse(&headers).map_err(|_| bad_image)?;
    let file_offset = |rva: u32, size: u32| {
        let end = rva.checked_add(size).ok_or(MISSING_DATA)?;
        let section = pe.section_for_rva(rva).ok_or(MISSING_DATA)?;
        if end > pe.headers.size_of_image || end - section.rva > section.raw_size {
            return Err(MISSING_DATA);
        }
        pe.rva_to_offset(rva).ok_or(MISSING_DATA)
    };

    // Directory offsets are relative to the root. A data entry instead
    // contains a PE RVA which may refer to a different image section.
    let resources = pe
        .headers
        .dir(pe_image::consts::IMAGE_DIRECTORY_ENTRY_RESOURCE);
    let root = file_offset(resources.rva, resources.size)?;
    let mut directory = |offset: usize, len: usize| {
        if offset + len > resources.size as usize {
            return Err(MISSING_DATA);
        }
        read_at(&mut file, root + offset, len, MISSING_DATA)
    };
    let mut find = |offset: usize, wanted: &[u16], missing: u32, child: bool| {
        let header = directory(offset, 16)?;
        let named = u16::from_le_bytes([header[12], header[13]]) as usize;
        let ids = u16::from_le_bytes([header[14], header[15]]) as usize;
        let entries = directory(offset + 16 + named * 8, ids * 8)?;
        let target = wanted
            .iter()
            .find_map(|&id| {
                entries.chunks_exact(8).find_map(|entry| {
                    let name = u32::from_le_bytes(entry[..4].try_into().unwrap());
                    (name == u32::from(id))
                        .then(|| u32::from_le_bytes(entry[4..].try_into().unwrap()))
                })
            })
            .or_else(|| {
                // Language-neutral resource lookup may use the first available
                // language if all configured fallbacks missed.
                if child {
                    return None;
                }
                entries
                    .get(4..8)
                    .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            })
            .ok_or(missing)?;
        if (target & DIRECTORY != 0) != child {
            return Err(MISSING_DATA);
        }
        Ok((target & !DIRECTORY) as usize)
    };
    let names = find(
        0,
        &[6 /* RT_STRING */],
        err::ERROR_RESOURCE_TYPE_NOT_FOUND,
        true,
    )?;
    let languages = find(
        names,
        &[(id >> 4) + 1],
        err::ERROR_RESOURCE_NAME_NOT_FOUND,
        true,
    )?;
    let offset = find(
        languages,
        locales,
        err::ERROR_RESOURCE_LANG_NOT_FOUND,
        false,
    )?;
    let data = directory(offset, 16)?;
    let rva = u32::from_le_bytes(data[..4].try_into().unwrap());
    let size = u32::from_le_bytes(data[4..8].try_into().unwrap());
    let mut pos = file_offset(rva, size)?;
    let end = pos + size as usize;
    let slot = id & 15;
    for index in 0..=slot {
        if pos + 2 > end {
            return Err(MISSING_DATA);
        }
        let count = read_at(&mut file, pos, 2, MISSING_DATA)?;
        let len = usize::from(u16::from_le_bytes([count[0], count[1]])) * 2;
        pos += 2;
        if pos + len > end {
            return Err(MISSING_DATA);
        }
        if index == slot {
            if len == 0 {
                return Err(ERROR_NOT_FOUND);
            }
            return read_at(&mut file, pos, len, MISSING_DATA);
        }
        pos += len;
    }
    Err(MISSING_DATA)
}

fn mui_location(key: HANDLE, name: &str, directory: &str) -> Result<(String, u16), u32> {
    let raw = {
        let reg = registry().lock().unwrap();
        let path = resolve_key_with_access(key, 1 /* KEY_QUERY_VALUE */)?;
        let values = reg.keys.get(&path).ok_or(ERROR_KEY_DELETED)?;
        let value = values
            .get(&name.to_ascii_lowercase())
            .ok_or(ERROR_FILE_NOT_FOUND)?;
        if !matches!(value.ty, REG_SZ | REG_EXPAND_SZ) || value.data.is_empty() {
            return Err(ERROR_FILE_NOT_FOUND);
        }
        if value.data.len() % 2 != 0 {
            return Err(err::ERROR_INVALID_DATA);
        }
        value
            .data
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .take_while(|&unit| unit != 0)
            .collect::<Vec<_>>()
    };
    // Wine checks the @ prefix before expanding either REG_SZ or REG_EXPAND_SZ.
    let value = String::from_utf16(&raw).map_err(|_| err::ERROR_INVALID_DATA)?;
    let reference = value.strip_prefix('@').ok_or(err::ERROR_INVALID_DATA)?;
    let expanded = crate::kernel32::process::expand_env(reference);
    let (file, suffix) = expanded.rsplit_once(',').ok_or(err::ERROR_INVALID_DATA)?;
    let digits = suffix.strip_prefix('-').ok_or(err::ERROR_INVALID_DATA)?;
    let id = digits.parse::<u32>().map_err(|_| err::ERROR_INVALID_DATA)?;
    if file.is_empty() {
        return Err(err::ERROR_INVALID_DATA);
    }
    let mut path = directory.to_owned();
    if !path.is_empty() && !path.ends_with('\\') {
        path.push('\\');
    }
    path.push_str(file);
    // LoadStringW identifies the block and slot using LOWORD(resource_id).
    Ok((path, id as u16))
}

// Native resource lookup checks the neutral entry first, then preferred
// thread, process, user and system languages before falling back to en-US.
fn mui_languages() -> Vec<u16> {
    let mut result = vec![0];
    // Up to 128 hexadecimal LANGIDs with separators and one trailing NUL.
    let mut names = [0u16; 5 * 128 + 1];
    let mut len = names.len() as u32;
    let status = unsafe {
        crate::ntdll::RtlGetThreadPreferredUILanguages(
            0x34, // MUI_LANGUAGE_ID | MUI_UI_FALLBACK
            null_mut(),
            names.as_mut_ptr(),
            &mut len,
        )
    };
    if status == 0 {
        for name in names.split(|&unit| unit == 0).take_while(|s| !s.is_empty()) {
            if let Ok(lang) = u16::from_str_radix(&String::from_utf16_lossy(name), 16) {
                result.push(lang);
            }
        }
    }
    result.push(0x0409);
    result
}

fn load_mui_text(file: &str, id: u16) -> Result<Vec<u8>, u32> {
    // Use only the exact guest path. A missing relative file must not be
    // found via PATH, even when a builtin DLL has the same basename.
    let absolute = crate::path::absolute(file);
    if absolute.rsplit_once('\\').is_some_and(|(parent, name)| {
        parent.eq_ignore_ascii_case(crate::kernel32::sysinfo::SYSTEM_DIR)
            && name.eq_ignore_ascii_case("tzres.dll")
    }) {
        let text = crate::misc::tzres::load_resource_string(id).ok_or_else(|| {
            // An empty slot in an existing RT_STRING block and an absent
            // block are distinct errors in RegLoadMUIStringW.
            if crate::misc::tzres::STRING_TABLE
                .iter()
                .any(|&(n, _)| n >> 4 == id >> 4)
            {
                ERROR_NOT_FOUND
            } else {
                err::ERROR_RESOURCE_NAME_NOT_FOUND
            }
        })?;
        return Ok(text.encode_utf16().flat_map(u16::to_le_bytes).collect());
    }
    let host = crate::path::to_host(&absolute)
        .filter(|path| path.is_file())
        .ok_or(ERROR_FILE_NOT_FOUND)?;
    let image = std::fs::File::open(host)
        .map_err(|error| errno_to_win32(error.raw_os_error().unwrap_or(0)))?;
    read_mui_image(image, id, &mui_languages())
}

pub unsafe extern "win64" fn RegLoadMUIStringW(
    key: HANDLE,
    value: LPCWSTR,
    output: LPWSTR,
    bytes: u32,
    required: *mut u32,
    flags: u32,
    base_directory: LPCWSTR,
) -> u32 {
    if key.is_null()
        || (output.is_null() && bytes != 0)
        || bytes % 2 != 0
        || (flags & REG_MUI_STRING_TRUNCATE != 0 && !required.is_null())
        || flags & !REG_MUI_STRING_TRUNCATE != 0
    {
        return ERROR_INVALID_PARAMETER;
    }
    let name = from_wide_opt(value).unwrap_or_default();
    let base = from_wide_opt(base_directory).unwrap_or_default();
    let (file, id) = match mui_location(key, &name, &base) {
        Ok(location) => location,
        Err(status) => return status,
    };
    let text = match load_mui_text(&file, id) {
        Ok(text) => text,
        Err(status) => return status,
    };
    // Every RT_STRING entry is prefixed by a 16-bit count of WCHARs.
    let needed = text.len() as u32 + 2;
    if !required.is_null() {
        required.write_unaligned(needed);
    }
    if output.is_null() || (bytes < needed && flags & REG_MUI_STRING_TRUNCATE == 0) {
        return ERROR_MORE_DATA;
    }
    if bytes >= 2 {
        let copy = text.len().min(bytes as usize - 2);
        std::ptr::copy_nonoverlapping(text.as_ptr(), output.cast::<u8>(), copy);
        output.add(copy / 2).write_unaligned(0);
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    #[test]
    fn registry_exports_match_their_win64_signatures() {
        let current_user: unsafe extern "win64" fn(u32, *mut HANDLE) -> u32 = RegOpenCurrentUser;
        let overlay: unsafe extern "win64" fn(HANDLE, HANDLE) -> u32 = RegOverridePredefKey;
        let disable: unsafe extern "win64" fn() -> u32 = RegDisablePredefinedCache;
        let classes: unsafe extern "win64" fn(HANDLE, u32, u32, *mut HANDLE) -> u32 =
            RegOpenUserClassesRoot;
        let mui: unsafe extern "win64" fn(
            HANDLE,
            LPCWSTR,
            LPWSTR,
            u32,
            *mut u32,
            u32,
            LPCWSTR,
        ) -> u32 = RegLoadMUIStringW;
        for (name, function) in [
            ("RegOpenCurrentUser", current_user as *const ()),
            ("RegOverridePredefKey", overlay as *const ()),
            ("RegDisablePredefinedCache", disable as *const ()),
            ("RegOpenUserClassesRoot", classes as *const ()),
            ("RegLoadMUIStringW", mui as *const ()),
        ] {
            assert_eq!(
                crate::lookup("advapi32.dll", name),
                Some(function),
                "{name}"
            );
        }
    }

    struct ResetRoot(HANDLE);

    impl Drop for ResetRoot {
        fn drop(&mut self) {
            unsafe { RegOverridePredefKey(self.0, null_mut()) };
        }
    }

    #[test]
    fn multi_string_snapshot_observes_override_access_and_raw_units() {
        unsafe {
            let root = configured_hive(true);
            let _reset = ResetRoot(root);
            let child = to_wide_z("TestRegistryMultiStringSnapshot");
            let value = to_wide_z("Names");
            let mut key = null_mut();
            let mut write_only = null_mut();
            assert_eq!(RegCreateKeyW(HKCU, child.as_ptr(), &mut key), ERROR_SUCCESS);
            assert_eq!(
                RegOpenKeyExW(HKCU, child.as_ptr(), 0, 2, &mut write_only),
                ERROR_SUCCESS
            );
            assert_eq!(RegOverridePredefKey(root, write_only), ERROR_SUCCESS);
            assert_eq!(registry_dword(true, "", "names"), Err(ERROR_ACCESS_DENIED));
            assert_eq!(
                registry_multi_string(true, "", "names"),
                Err(ERROR_ACCESS_DENIED)
            );
            assert_eq!(
                system_certificate_store_names(true),
                Err(ERROR_ACCESS_DENIED)
            );
            assert_eq!(RegOverridePredefKey(root, key), ERROR_SUCCESS);
            assert_eq!(registry_multi_string(true, "", "names"), Ok(None));
            assert_eq!(registry_dword(true, "", "names"), Ok(None));
            let data = 0x8765_4321u32.to_le_bytes();
            for (kind, size) in [(REG_DWORD, 3), (REG_BINARY, 4), (REG_DWORD, 4)] {
                assert_eq!(
                    RegSetValueExW(key, value.as_ptr(), 0, kind, data.as_ptr(), size),
                    ERROR_SUCCESS
                );
                let result = registry_dword(true, "", "names");
                if kind == REG_DWORD && size == 4 {
                    assert_eq!(result, Ok(Some(0x8765_4321)));
                } else {
                    assert_eq!(result, Err(crate::types::err::ERROR_INVALID_DATA));
                }
            }
            let units = [0x41u16, 0, 0x42, 0, 0];
            for (ty, size) in [(REG_BINARY, 10), (REG_MULTI_SZ, 9), (REG_MULTI_SZ, 10)] {
                assert_eq!(
                    RegSetValueExW(key, value.as_ptr(), 0, ty, units.as_ptr().cast(), size),
                    ERROR_SUCCESS
                );
                let result = registry_multi_string(true, "", "names");
                if ty == REG_MULTI_SZ && size == 10 {
                    assert_eq!(result, Ok(Some(units.to_vec())));
                } else {
                    assert_eq!(result, Err(crate::types::err::ERROR_INVALID_DATA));
                }
            }
            assert_eq!(RegOverridePredefKey(root, null_mut()), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(write_only), ERROR_SUCCESS);
            assert_eq!(RegDeleteKeyW(HKCU, child.as_ptr()), ERROR_SUCCESS);
        }
    }

    #[test]
    fn remaps_keep_access_and_identity_after_close_rename_and_delete() {
        unsafe {
            let root = HKEY_CURRENT_CONFIG as HANDLE;
            let signed = HKEY_CURRENT_CONFIG as i32 as isize as HANDLE;
            let _reset = ResetRoot(root);
            let original = to_wide_z("TestRegOverrideConfig");
            let renamed = to_wide_z("TestRegOverrideConfigRenamed");
            let mut key = null_mut();
            let mut reader = null_mut();
            assert_eq!(
                RegCreateKeyW(HKCU, original.as_ptr(), &mut key),
                ERROR_SUCCESS
            );
            let value = 0xf19b_u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(key, null(), 0, REG_DWORD, value.as_ptr(), 4),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegOpenKeyExW(HKCU, original.as_ptr(), 0, 1, &mut reader),
                ERROR_SUCCESS
            );
            assert_eq!(RegOverridePredefKey(signed, reader), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(reader), ERROR_SUCCESS);
            assert_eq!(RegOverridePredefKey(root, reader), ERROR_INVALID_HANDLE);
            assert_eq!(RegOverridePredefKey(key, null_mut()), ERROR_INVALID_HANDLE);
            assert_eq!(
                RegSetValueExW(root, null(), 0, REG_DWORD, value.as_ptr(), 4),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(RegRenameKey(key, null(), renamed.as_ptr()), ERROR_SUCCESS);
            let mut result = [0u8; 4];
            let mut len = 4;
            assert_eq!(
                RegQueryValueExW(
                    root,
                    null(),
                    null_mut(),
                    null_mut(),
                    result.as_mut_ptr(),
                    &mut len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(result, value);
            assert_eq!(RegDeleteKeyW(HKCU, renamed.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegOverridePredefKey(root, key), ERROR_KEY_DELETED);
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            assert_eq!(
                RegCreateKeyW(HKCU, renamed.as_ptr(), &mut key),
                ERROR_SUCCESS
            );
            assert_eq!(RegFlushKey(signed), ERROR_KEY_DELETED);
            assert_eq!(RegOverridePredefKey(root, null_mut()), ERROR_SUCCESS);
            assert_eq!(resolve_key_path(signed).unwrap(), "hkcc");
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            assert_eq!(RegDeleteKeyW(HKCU, renamed.as_ptr()), ERROR_SUCCESS);
        }
    }

    #[test]
    fn replacing_a_root_releases_only_its_pending_notifications() {
        unsafe {
            let root = HKEY_CURRENT_CONFIG as HANDLE;
            let _reset = ResetRoot(root);
            let name = to_wide_z("TestRegOverrideNotify");
            let mut key = null_mut();
            assert_eq!(RegCreateKeyW(HKCU, name.as_ptr(), &mut key), ERROR_SUCCESS);
            assert_eq!(RegOverridePredefKey(root, key), ERROR_SUCCESS);
            let poll =
                |event: &handles::Event| event.wait_single_fast(Some(std::time::Duration::ZERO));
            let mut watches = Vec::new();
            for handle in [root, HKEY_CURRENT_CONFIG as i32 as isize as HANDLE, key] {
                let event = Arc::new(handles::Event::new(true, false, None));
                let event_handle = handles::insert(event.clone());
                assert_eq!(
                    RegNotifyChangeKeyValue(
                        handle,
                        FALSE,
                        REG_NOTIFY_CHANGE_NAME,
                        event_handle,
                        TRUE
                    ),
                    ERROR_SUCCESS
                );
                watches.push((event, event_handle));
            }
            assert_eq!(
                RegOverridePredefKey(root, INVALID_HANDLE_VALUE),
                ERROR_INVALID_HANDLE
            );
            for (event, _) in &watches {
                assert!(matches!(poll(event), handles::WaitResult::Timeout));
            }
            assert_eq!(RegOverridePredefKey(root, null_mut()), ERROR_SUCCESS);
            for (event, _) in &watches[..2] {
                assert!(matches!(poll(event), handles::WaitResult::Object(0)));
            }
            assert!(matches!(poll(&watches[2].0), handles::WaitResult::Timeout));
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            assert!(matches!(
                poll(&watches[2].0),
                handles::WaitResult::Object(0)
            ));
            for (_, event_handle) in watches {
                assert!(handles::close(event_handle));
            }
            assert_eq!(RegDeleteKeyW(HKCU, name.as_ptr()), ERROR_SUCCESS);
        }
    }

    #[test]
    fn disabling_current_user_cache_releases_only_that_reference() {
        unsafe {
            let other = HKEY_CURRENT_CONFIG as HANDLE;
            let _reset_other = ResetRoot(other);
            let _reset_user = ResetRoot(HKCU);
            let name = to_wide_z("TestRegistryCurrentUserReference");
            let mut key = null_mut();
            assert_eq!(RegCreateKeyW(HKCU, name.as_ptr(), &mut key), ERROR_SUCCESS);
            let path = resolve_key_path(key).unwrap();
            assert_eq!(RegOverridePredefKey(HKCU, key), ERROR_SUCCESS);
            assert_eq!(RegOverridePredefKey(other, key), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            assert_eq!(resolve_key_path(HKCU).unwrap(), path);
            assert_eq!(RegDisablePredefinedCache(), ERROR_SUCCESS);
            assert_eq!(resolve_key_path(HKCU).unwrap(), "hkcu");
            assert_eq!(resolve_key_path(other).unwrap(), path);
            assert_eq!(RegOverridePredefKey(other, null_mut()), ERROR_SUCCESS);
            assert_eq!(RegDeleteKeyW(HKCU, name.as_ptr()), ERROR_SUCCESS);
        }
    }

    #[test]
    fn user_specific_roots_open_the_actual_hives_during_overrides() {
        unsafe {
            let hkcr = HKEY_CLASSES_ROOT as HANDLE;
            let _reset_user = ResetRoot(HKCU);
            let _reset_classes = ResetRoot(hkcr);
            let mut storage = [u64::MAX; 2];
            let out = storage.as_mut_ptr().cast::<u8>().add(1).cast::<HANDLE>();
            let name = to_wide_z("TestRegistryBypassOverride");
            let mut key = null_mut();
            assert_eq!(RegCreateKeyW(HKCU, name.as_ptr(), &mut key), ERROR_SUCCESS);
            assert_eq!(RegOverridePredefKey(HKCU, key), ERROR_SUCCESS);
            assert_eq!(RegOverridePredefKey(hkcr, key), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            assert_eq!(RegOpenCurrentUser(1, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(RegOpenCurrentUser(1, out), ERROR_SUCCESS);
            let user = out.read_unaligned();
            assert_ne!(user, HKCU);
            assert_eq!(resolve_key_with_access(user, 1).unwrap(), "hkcu");
            assert_eq!(resolve_key_with_access(user, 2), Err(ERROR_ACCESS_DENIED));
            assert_eq!(
                RegOpenUserClassesRoot(-4isize as HANDLE, 0, 1, out),
                ERROR_SUCCESS
            );
            let classes = out.read_unaligned();
            assert_eq!(resolve_key_path(classes).unwrap(), "hkcr");
            assert_eq!(
                resolve_key_path(hkcr).unwrap(),
                "hkcu\\testregistrybypassoverride"
            );
            assert_eq!(
                resolve_key_path(HKCU).unwrap(),
                "hkcu\\testregistrybypassoverride"
            );
            assert_eq!(RegOverridePredefKey(HKCU, null_mut()), ERROR_SUCCESS);
            assert_eq!(RegOverridePredefKey(hkcr, null_mut()), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(classes), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(user), ERROR_SUCCESS);
            assert_eq!(RegDeleteKeyW(HKCU, name.as_ptr()), ERROR_SUCCESS);
        }
    }

    #[test]
    fn classes_root_checks_token_and_writes_an_independent_unaligned_handle() {
        unsafe {
            let mut storage = [u64::MAX; 2];
            let out = storage.as_mut_ptr().cast::<u8>().add(1).cast::<HANDLE>();
            let token = -4isize as HANDLE;
            assert_eq!(
                RegOpenUserClassesRoot(token, 1, 1, out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                RegOpenUserClassesRoot(token, 0, 1, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                RegOpenUserClassesRoot(HKCU, 0, 1, out),
                ERROR_INVALID_HANDLE
            );
            let denied = handles::insert(new_process_token_handle(0));
            assert_eq!(
                RegOpenUserClassesRoot(denied, 0, 1, out),
                ERROR_ACCESS_DENIED
            );
            assert!(handles::close(denied));
            assert_eq!(storage, [u64::MAX; 2]);
            assert_eq!(RegOpenUserClassesRoot(token, 0, 1, out), ERROR_SUCCESS);
            let key = out.read_unaligned();
            assert_ne!(key, HKEY_CLASSES_ROOT as HANDLE);
            assert_eq!(resolve_key_with_access(key, 1).unwrap(), "hkcr");
            assert_eq!(resolve_key_with_access(key, 2), Err(ERROR_ACCESS_DENIED));
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(key), ERROR_INVALID_HANDLE);
            assert_eq!(storage[0] as u8, 0xff);
            assert_eq!(storage[1] >> 8, u64::MAX >> 8);
        }
    }

    // A one-section AMD64 PE file, built as bytes, with no code or imports.
    // String ID 19 is slot 3 of block 2. Raw file offsets differ from RVAs.
    fn string_image() -> Vec<u8> {
        let mut pe = vec![0u8; 0x400];
        let mut put = |offset: usize, word: u32| {
            pe[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        };
        put(0, 0x5a4d);
        put(0x3c, 0x80);
        put(0x80, 0x4550);
        put(0x84, 0x0001_8664);
        put(0x94, 0x2002_00f0);
        put(0x98, 0x20b);
        put(0x98 + 32, 0x1000);
        put(0x98 + 36, 0x200);
        put(0x98 + 56, 0x2000);
        put(0x98 + 60, 0x200);
        put(0x98 + 108, 16);
        put(0x98 + 128, 0x1000);
        put(0x98 + 132, 0x200);
        put(0x188 + 8, 0x200);
        put(0x188 + 12, 0x1000);
        put(0x188 + 16, 0x200);
        put(0x188 + 20, 0x200);
        put(0x188 + 36, 0x4000_0040);
        for (offset, name, target) in [
            (0x200, 6, DIRECTORY | 0x18),
            (0x218, 2, DIRECTORY | 0x30),
            (0x230, 0x409, 0x50),
        ] {
            put(offset + 12, 1 << 16);
            put(offset + 16, name);
            put(offset + 20, target);
        }
        put(0x250, 0x1080);
        put(0x254, 38);
        pe[0x188..0x18d].copy_from_slice(b".rsrc");
        pe[0x286..0x28e].copy_from_slice(&[3, 0, b'A', 0, 0xa9, 3, b'Z', 0]);
        pe
    }

    #[test]
    fn mui_checks_resource_levels_and_counted_strings() {
        let mui_string_bytes = |data: &[u8], id, locales: &[u16]| {
            read_mui_image(std::io::Cursor::new(data), id, locales)
        };
        let mut pe = string_image();
        assert_eq!(
            mui_string_bytes(&pe, 19, &[0, 0x409]).unwrap(),
            &[b'A', 0, 0xa9, 3, b'Z', 0]
        );
        assert_eq!(mui_string_bytes(&pe, 18, &[0, 0x409]), Err(ERROR_NOT_FOUND));
        assert_eq!(
            mui_string_bytes(&pe, 39, &[0, 0x409]),
            Err(err::ERROR_RESOURCE_NAME_NOT_FOUND)
        );
        assert_eq!(
            mui_string_bytes(&pe[..32], 19, &[0, 0x409]),
            Err(err::ERROR_BAD_EXE_FORMAT)
        );
        pe[0x286] = 0xff;
        assert_eq!(mui_string_bytes(&pe, 19, &[0, 0x409]), Err(MISSING_DATA));
        pe[0x214..0x218].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(mui_string_bytes(&pe, 19, &[0, 0x409]), Err(MISSING_DATA));
    }

    #[test]
    fn mui_respects_language_priority_and_neutral_fallback() {
        let mut pe = string_image();
        pe[0x23e..0x240].copy_from_slice(&2u16.to_le_bytes());
        pe[0x248..0x24c].copy_from_slice(&0x040cu32.to_le_bytes());
        pe[0x24c..0x250].copy_from_slice(&0x60u32.to_le_bytes());
        pe[0x260..0x264].copy_from_slice(&0x1100u32.to_le_bytes());
        pe[0x264..0x268].copy_from_slice(&36u32.to_le_bytes());
        pe[0x306..0x30c].copy_from_slice(&[2, 0, b'F', 0, b'R', 0]);
        let get = |data: &[u8], locales: &[u16]| {
            read_mui_image(std::io::Cursor::new(data), 19, locales).unwrap()
        };
        assert_eq!(get(&pe, &[0, 0x040c, 0x0409]), b"F\0R\0");
        assert_eq!(get(&pe, &[0, 0x0411]), &[b'A', 0, 0xa9, 3, b'Z', 0]);
        pe[0x248..0x24c].fill(0);
        assert_eq!(get(&pe, &[0, 0x0409]), b"F\0R\0");
    }

    #[test]
    fn mui_reads_builtin_time_zone_strings_from_the_guest_system_directory() {
        unsafe {
            let zone = to_wide_z(
                r"Software\Microsoft\Windows NT\CurrentVersion\Time Zones\Pacific Standard Time",
            );
            let mut key = null_mut();
            assert_eq!(
                RegOpenKeyExW(0x8000_0002usize as HANDLE, zone.as_ptr(), 0, 1, &mut key),
                ERROR_SUCCESS
            );
            let unaligned = |s: &str| -> Vec<u8> {
                std::iter::once(0xff)
                    .chain(to_wide_z(s).into_iter().flat_map(u16::to_le_bytes))
                    .collect()
            };
            let base = unaligned(crate::kernel32::sysinfo::SYSTEM_DIR);
            let mut buf = [0u16; 64];
            for (name, expected) in [
                ("MUI_Std", "Pacific Standard Time"),
                ("MUI_Dlt", "Pacific Daylight Time"),
                ("MUI_Display", "(UTC-08:00) Pacific Time (US & Canada)"),
            ] {
                let name = unaligned(name);
                let mut bytes = 0;
                assert_eq!(
                    RegLoadMUIStringW(
                        key,
                        name.as_ptr().add(1).cast(),
                        buf.as_mut_ptr(),
                        (2 * buf.len()) as u32,
                        &mut bytes,
                        0,
                        base.as_ptr().add(1).cast(),
                    ),
                    ERROR_SUCCESS
                );
                assert_eq!(bytes as usize, to_wide_z(expected).len() * 2);
                assert_eq!(crate::strings::from_wide(buf.as_ptr()), expected);
            }
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            assert_eq!(
                load_mui_text(r"C:\Windows\System32\tzres.dll", 11235),
                Err(ERROR_NOT_FOUND)
            );
            assert_eq!(
                load_mui_text(r"C:\Windows\System32\tzres.dll", 65535),
                Err(err::ERROR_RESOURCE_NAME_NOT_FOUND)
            );
        }
    }

    #[test]
    fn mui_returns_byte_lengths_truncates_and_preserves_buffers_on_errors() {
        const VAR: &str = "PF_TEST_MUI_REF";
        struct Fixture(std::path::PathBuf, Option<String>);
        impl Drop for Fixture {
            fn drop(&mut self) {
                crate::process::set_env(VAR, self.1.as_deref());
                let _ = std::fs::remove_file(self.0.join("test.mui"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let name = to_wide_z("TestRegistryMUIValue");
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("reg-mui-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let _fixture = Fixture(directory.clone(), crate::process::get_env(VAR));
        std::fs::write(directory.join("test.mui"), string_image()).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\TestRegistryMUI", &directory);
        crate::process::set_env(VAR, Some("test.mui,-19"));
        unsafe {
            let mut key = null_mut();
            assert_eq!(RegCreateKeyW(HKCU, name.as_ptr(), &mut key), ERROR_SUCCESS);
            let base = to_wide_z(r"Q:\TestRegistryMUI");
            let mut data = [u64::MAX; 2];
            let output = data.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            let mut storage = u64::MAX;
            let required = (&mut storage as *mut u64).cast::<u8>().add(1).cast::<u32>();
            let set = |ty, value: &str| {
                let raw = to_wide_z(value);
                assert_eq!(
                    RegSetValueExW(
                        key,
                        null(),
                        0,
                        ty,
                        raw.as_ptr().cast(),
                        (2 * raw.len()) as u32
                    ),
                    ERROR_SUCCESS
                );
            };
            let load = |buf, cap, len, flags| {
                RegLoadMUIStringW(key, null(), buf, cap, len, flags, base.as_ptr())
            };
            assert_eq!(
                RegLoadMUIStringW(null_mut(), null(), output, 8, required, 0, null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(load(output, 8, required, 0), ERROR_FILE_NOT_FOUND);
            set(REG_BINARY, "@test.mui,-19");
            assert_eq!(load(output, 8, required, 0), ERROR_FILE_NOT_FOUND);
            set(REG_SZ, "Not an indirect string");
            assert_eq!(load(output, 8, required, 0), err::ERROR_INVALID_DATA);
            set(REG_SZ, "@test.mui,19");
            assert_eq!(load(output, 8, required, 0), err::ERROR_INVALID_DATA);
            set(REG_SZ, "@missing.mui,-19");
            assert_eq!(load(output, 8, required, 0), ERROR_FILE_NOT_FOUND);
            set(REG_EXPAND_SZ, "%PF_TEST_MUI_REF%");
            assert_eq!(load(output, 8, required, 0), err::ERROR_INVALID_DATA);
            set(REG_SZ, "@%PF_TEST_MUI_REF%");
            assert_eq!(load(output, 3, required, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(load(null_mut(), 2, required, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                load(output, 2, required, REG_MUI_STRING_TRUNCATE),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(load(output, 2, null_mut(), 4), ERROR_INVALID_PARAMETER);
            assert_eq!(storage, u64::MAX);
            assert_eq!(load(null_mut(), 0, required, 0), ERROR_MORE_DATA);
            assert_eq!(required.read_unaligned(), 8);
            assert_eq!(load(output, 6, required, 0), ERROR_MORE_DATA);
            assert_eq!(required.read_unaligned(), 8);
            assert_eq!(
                load(output, 0, null_mut(), REG_MUI_STRING_TRUNCATE),
                ERROR_SUCCESS
            );
            assert_eq!(data, [u64::MAX; 2]);
            assert_eq!(
                load(output, 4, null_mut(), REG_MUI_STRING_TRUNCATE),
                ERROR_SUCCESS
            );
            assert_eq!(output.read_unaligned(), b'A' as u16);
            assert_eq!(output.add(1).read_unaligned(), 0);
            assert_eq!(output.add(2).read_unaligned(), u16::MAX);
            set(REG_EXPAND_SZ, "@%PF_TEST_MUI_REF%");
            assert_eq!(load(output, 8, required, 0), ERROR_SUCCESS);
            assert_eq!(required.read_unaligned(), 8);
            assert_eq!(crate::strings::from_wide(output), "AΩZ");
            assert_eq!(data[0] as u8, 0xff);
            assert_eq!(data[1] >> 8, u64::MAX >> 8);
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            assert_eq!(RegDeleteKeyW(HKCU, name.as_ptr()), ERROR_SUCCESS);
        }
    }
}
