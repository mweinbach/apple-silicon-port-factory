//! Read-only access to the guest registry. ABI and result conventions
//! adapted from Wine 12.0-rc2 dlls/ntdll/{reg,unix/registry}.c,
//! server/registry.c, dlls/ntdll/tests/reg.c and include/winternl.h.
//! Copyright 1999 Juergen Schmied, 1999, 2000 Alexandre Julliard,
//! 2005 Ivan Leo Puoti and Laurent Pinchart.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Native handles are real, access-checked guest keys. Predefined Win32
//! handles are accepted only as internal hive identifiers after translating
//! an absolute native name. Nothing here opens or changes host settings.

use super::{
    user_security::ntstatus, RtlConvertSidToUnicodeString, OBJ_INHERIT, STATUS_ACCESS_DENIED,
    STATUS_ACCESS_VIOLATION, STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MORE_ENTRIES,
    STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND,
    STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS, UNICODE_STRING,
};
use crate::advapi32::{self, RegistryKeyInfo};
use crate::handles;
use crate::kernel32::memory;
use crate::types::{HANDLE, NTSTATUS};
use std::ffi::c_void;

pub(super) const STATUS_INSUFFICIENT_RESOURCES: NTSTATUS = 0xc000_009au32 as i32;
const STATUS_KEY_DELETED: NTSTATUS = 0xc000_017cu32 as i32;
const STATUS_OBJECT_PATH_SYNTAX_BAD: NTSTATUS = 0xc000_003bu32 as i32;
pub(super) const STATUS_NAME_TOO_LONG: NTSTATUS = 0xc000_0106u32 as i32;

const KEY_QUERY_VALUE: u32 = 1;
const KEY_ENUMERATE_SUB_KEYS: u32 = 8;
const KEY_READ_MASK: u32 = 0xa002_0119;
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const HKU: HANDLE = 0x8000_0003usize as HANDLE;
const BASE_MACHINE: &str = r"\Registry\Machine";
const BASE_USER: &str = r"\Registry\User";

pub(super) fn registry_error(key: HANDLE, code: u32) -> NTSTATUS {
    match code {
        3 => STATUS_OBJECT_PATH_NOT_FOUND,
        6 if handles::get(key).is_some()
            || key == handles::CURRENT_PROCESS
            || key == handles::CURRENT_THREAD =>
        {
            STATUS_OBJECT_TYPE_MISMATCH
        }
        259 => STATUS_NO_MORE_ENTRIES,
        1018 => STATUS_KEY_DELETED,
        1021 => 0xc000_0181u32 as i32, // STATUS_CHILD_MUST_BE_VOLATILE
        _ => ntstatus(code),
    }
}

pub(super) unsafe fn read<const N: usize>(address: *const u8) -> Result<[u8; N], NTSTATUS> {
    let mut bytes = [0; N];
    if !memory::guest_io_accessible(address as usize, N, false)
        || memory::read_guest_io_bytes(address, &mut bytes).is_err()
    {
        Err(STATUS_ACCESS_VIOLATION)
    } else {
        Ok(bytes)
    }
}

pub(super) fn writable(address: *mut u8, len: usize) -> Result<(), NTSTATUS> {
    if memory::guest_io_accessible(address as usize, len, true) {
        Ok(())
    } else {
        Err(STATUS_ACCESS_VIOLATION)
    }
}

pub(super) unsafe fn write(address: *mut u8, bytes: &[u8]) -> Result<(), NTSTATUS> {
    writable(address, bytes.len())?;
    memory::write_guest_io_bytes(address, bytes).map_err(|_| STATUS_ACCESS_VIOLATION)
}

pub(super) fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

pub(super) fn decode(bytes: &[u8]) -> Result<String, NTSTATUS> {
    let words = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]));
    char::decode_utf16(words)
        .collect::<Result<_, _>>()
        .map_err(|_| STATUS_OBJECT_NAME_INVALID)
}

pub(super) unsafe fn counted(
    input: *const UNICODE_STRING,
    value: bool,
) -> Result<String, NTSTATUS> {
    let desc = read::<16>(input.cast())?;
    let len = u16::from_le_bytes(desc[..2].try_into().unwrap()) as usize;
    if len & 1 != 0 {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    if value && len > 16383 * 2 {
        return Err(STATUS_OBJECT_NAME_NOT_FOUND);
    }
    if len == 0 {
        return Ok(String::new());
    }
    let source = usize::from_le_bytes(desc[8..].try_into().unwrap());
    let mut bytes = vec![0; len];
    if !memory::guest_io_accessible(source, len, false)
        || memory::read_guest_io_bytes(source as *const u8, &mut bytes).is_err()
    {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut text = decode(&bytes)?;
    // Registry value descriptors may include their trailing terminator.
    // Never resolve embedded NULs to a different, shorter key or value.
    if value {
        text.truncate(text.trim_end_matches('\0').len());
    }
    if text.contains('\0') {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    Ok(text)
}

/// Write a prefix of a record with an exact byte-count result. Keep the
/// outputs untouched on failed probes, and never allocate from guest len.
pub(super) unsafe fn publish(
    out: *mut u8,
    len: u32,
    result: *mut u32,
    minimum: usize,
    parts: &[&[u8]],
) -> Result<NTSTATUS, NTSTATUS> {
    let needed = parts
        .iter()
        .try_fold(0usize, |n, p| n.checked_add(p.len()))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
    let (status, mut amount) = if (len as usize) < minimum {
        (STATUS_BUFFER_TOO_SMALL, 0)
    } else if len < needed {
        (STATUS_BUFFER_OVERFLOW, len as usize)
    } else {
        (STATUS_SUCCESS, needed as usize)
    };
    writable(result.cast(), 4)?;
    writable(out, amount)?;
    let mut offset = 0;
    for part in parts {
        if amount == 0 {
            break;
        }
        let n = amount.min(part.len());
        write(out.add(offset), &part[..n])?;
        offset += n;
        amount -= n;
    }
    write(result.cast(), &needed.to_le_bytes())?;
    Ok(status)
}

fn current_user() -> Result<String, NTSTATUS> {
    let sid = advapi32::token_user_sid();
    let mut data = [0u16; 192];
    let mut text = UNICODE_STRING {
        len: 0,
        max: 384,
        buf: data.as_mut_ptr(),
    };
    let status = unsafe { RtlConvertSidToUnicodeString(&mut text, sid.as_ptr(), 0) };
    if status != STATUS_SUCCESS {
        return Err(status);
    }
    String::from_utf16(&data[..text.len as usize / 2]).map_err(|_| STATUS_OBJECT_NAME_INVALID)
}

fn native_path(path: &str) -> Result<String, NTSTATUS> {
    let (hive, suffix) = path.split_at(path.find('\\').unwrap_or(path.len()));
    let base = match hive {
        "HKLM" => BASE_MACHINE.to_owned(),
        "HKU" => BASE_USER.to_owned(),
        "HKCU" => format!(r"{BASE_USER}\{}", current_user()?),
        "HKCR" => format!(r"{BASE_MACHINE}\Software\Classes"),
        "HKCC" => format!(r"{BASE_MACHINE}\System\CurrentControlSet\Hardware Profiles\Current"),
        _ => return Err(STATUS_NOT_SUPPORTED),
    };
    Ok(base + suffix)
}

pub(super) fn split_path(path: &str) -> Result<(HANDLE, &str), NTSTATUS> {
    let Some(path) = path.strip_prefix('\\') else {
        return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
    };
    let Some((registry, path)) = path.split_once('\\') else {
        return Err(STATUS_OBJECT_PATH_NOT_FOUND);
    };
    if !registry.eq_ignore_ascii_case("Registry") {
        return Err(STATUS_OBJECT_PATH_NOT_FOUND);
    }
    let (hive, tail) = path.split_once('\\').unwrap_or((path, ""));
    if hive.eq_ignore_ascii_case("Machine") {
        return Ok((HKLM, tail));
    }
    if !hive.eq_ignore_ascii_case("User") {
        return Err(STATUS_OBJECT_PATH_NOT_FOUND);
    }
    let (user, sub) = tail.split_once('\\').unwrap_or((tail, ""));
    // A foreign or unknown SID must never resolve to the current user.
    if !user.is_empty() && user.eq_ignore_ascii_case(&current_user()?) {
        Ok((HKCU, sub))
    } else {
        Ok((HKU, tail))
    }
}

fn open(root: HANDLE, sub: &str, access: u32, inherit: bool) -> Result<HANDLE, NTSTATUS> {
    if access & 0x300 == 0x300 || access & !0x300 == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if access & 0x200 != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    if access & !KEY_READ_MASK != 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    if sub.contains('/') || sub.starts_with('\\') || sub.contains(r"\\") {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    let sub = sub.strip_suffix('\\').unwrap_or(sub);
    if sub
        .split('\\')
        .any(|part| part.encode_utf16().count() > 255)
    {
        return Err(STATUS_NAME_TOO_LONG);
    }
    advapi32::registry_native_open(root, sub, access, inherit).map_err(|e| registry_error(root, e))
}

unsafe fn open_key(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
    options: u32,
    rtl: bool,
) -> Result<(), NTSTATUS> {
    writable(output.cast(), 8)?;
    if attributes.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let bytes = read::<48>(attributes.cast())?;
    let root = usize::from_le_bytes(bytes[8..16].try_into().unwrap()) as HANDLE;
    let name = usize::from_le_bytes(bytes[16..24].try_into().unwrap()) as *const UNICODE_STRING;
    let mut flags = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    if rtl {
        flags &= !(0x10 | 0x20); // OBJ_PERMANENT | OBJ_EXCLUSIVE
        write(
            attributes.cast_mut().cast::<u8>().add(24),
            &flags.to_le_bytes(),
        )?;
    }
    write(output.cast(), &0usize.to_le_bytes())?;
    if u32::from_le_bytes(bytes[0..4].try_into().unwrap()) != 48 || name.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // The guest hive has no symbolic links or backup/restore privileges.
    if options != 0 || flags & !(OBJ_INHERIT | 0x40) != 0 || bytes[32..].iter().any(|v| *v != 0) {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let path = counted(name, false)?;
    let (base, sub) = if root.is_null() {
        split_path(&path)?
    } else {
        if handles::get(root).is_none() {
            return Err(STATUS_INVALID_HANDLE);
        }
        (root, path.as_str())
    };
    let h = open(base, sub, access, flags & OBJ_INHERIT != 0)?;
    if let Err(status) = write(output.cast(), &(h as usize).to_le_bytes()) {
        handles::close(h);
        return Err(status);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtOpenKeyEx(
    output: *mut HANDLE,
    access: u32,
    attributes: *const c_void,
    options: u32,
) -> NTSTATUS {
    open_key(output, access, attributes, options, false)
        .err()
        .unwrap_or(STATUS_SUCCESS)
}

pub unsafe extern "win64" fn RtlpNtOpenKey(
    output: *mut HANDLE,
    access: u32,
    attributes: *mut c_void,
) -> NTSTATUS {
    open_key(output, access, attributes, 0, true)
        .err()
        .unwrap_or(STATUS_SUCCESS)
}

// Query-table traversal can change subkeys repeatedly and invoke guest code.
// Close only our private query handles on every return path. An input handle
// remains owned by the caller, including after a failed callback.
pub(super) struct QueryKey {
    pub(super) handle: HANDLE,
    owned: bool,
}

impl Drop for QueryKey {
    fn drop(&mut self) {
        if self.owned {
            handles::close(self.handle);
        }
    }
}

pub(super) fn query_subkey(root: HANDLE, sub: &str) -> Result<QueryKey, NTSTATUS> {
    Ok(QueryKey {
        handle: open(root, sub, KEY_QUERY_VALUE, false)?,
        owned: true,
    })
}

pub(super) fn query_root(relative: u32, path: *const u16) -> Result<QueryKey, NTSTATUS> {
    const RTL_REGISTRY_HANDLE: u32 = 0x4000_0000;
    if relative & RTL_REGISTRY_HANDLE != 0 {
        let h = path as HANDLE;
        advapi32::registry_key_info(h, None, 0).map_err(|e| registry_error(h, e))?;
        return Ok(QueryKey {
            handle: h,
            owned: false,
        });
    }
    let target = relative_target(relative, path)?;
    let (base, sub) = split_path(&target)?;
    query_subkey(base, sub)
}

// Use the same guest SID and predefined roots for reads and writes.
pub(super) fn relative_target(relative: u32, path: *const u16) -> Result<String, NTSTATUS> {
    let text = if path.is_null() {
        String::new()
    } else {
        let bytes = memory::read_terminated_bytes::<2>(path as usize, 32768).map_err(|e| {
            if e == 122 {
                STATUS_NAME_TOO_LONG
            } else {
                ntstatus(e)
            }
        })?;
        decode(&bytes)?
    };
    let location = relative & !0x8000_0000; // RTL_REGISTRY_OPTIONAL
    let target = match location {
        0 => text,
        1 => format!(r"{BASE_MACHINE}\System\CurrentControlSet\Services\{text}"),
        2 => format!(r"{BASE_MACHINE}\System\CurrentControlSet\Control\{text}"),
        3 => format!(r"{BASE_MACHINE}\Software\Microsoft\Windows NT\CurrentVersion\{text}"),
        4 => format!(r"{BASE_MACHINE}\Hardware\DeviceMap\{text}"),
        5 => format!(r"{BASE_USER}\{}\{text}", current_user()?),
        _ => return Err(STATUS_INVALID_PARAMETER),
    };
    Ok(target)
}

pub unsafe extern "win64" fn RtlCheckRegistryKey(relative: u32, path: *const u16) -> NTSTATUS {
    query_root(relative, path).err().unwrap_or(STATUS_SUCCESS)
}

fn describe(key: HANDLE, index: Option<u32>, class: u32) -> Result<RegistryKeyInfo, NTSTATUS> {
    let required = if index.is_some() {
        KEY_ENUMERATE_SUB_KEYS
    } else if class == 3 {
        0 // KeyNameInformation is available on any open key.
    } else {
        KEY_QUERY_VALUE
    };
    advapi32::registry_key_info(key, index, required).map_err(|e| registry_error(key, e))
}

pub(super) fn dwords(fields: &[u32]) -> Vec<u8> {
    fields.iter().flat_map(|v| v.to_le_bytes()).collect()
}

unsafe fn key_info(
    key: HANDLE,
    index: Option<u32>,
    class: u32,
    out: *mut u8,
    len: u32,
    result: *mut u32,
) -> Result<NTSTATUS, NTSTATUS> {
    if index == Some(u32::MAX) {
        return Err(STATUS_NO_MORE_ENTRIES);
    }
    if class > 4 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let record = describe(key, index, class)?;
    let path = native_path(&record.path)?;
    let name = wide(path.rsplit('\\').next().unwrap_or_default());
    let n = name.len() as u32;
    let c = wide(&record.class);
    let cls = u32::try_from(c.len()).map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    let mut header = record.modified.to_le_bytes().to_vec();
    let mut tail = Vec::new();
    match class {
        0 => {
            header.extend(dwords(&[0, n]));
            tail = name;
        }
        1 => {
            let offset = if cls == 0 { u32::MAX } else { 24 + n };
            header.extend(dwords(&[0, offset, cls, n]));
            tail = name;
            tail.extend_from_slice(&c);
        }
        2 => {
            let offset = if cls == 0 { u32::MAX } else { 44 };
            header.extend(dwords(&[
                0,
                offset,
                cls,
                record.subkeys,
                record.max_name,
                record.max_class,
                record.values,
                record.max_value_name,
                record.max_value_data,
            ]));
            tail = c;
        }
        3 => {
            tail = wide(&path);
            header = dwords(&[tail.len() as u32]);
        }
        4 => {
            // The x64 KEY_CACHED_INFORMATION record includes four bytes
            // of tail padding after NameLength.
            header.extend(dwords(&[
                0,
                record.subkeys,
                record.max_name,
                record.values,
                record.max_value_name,
                record.max_value_data,
                n,
                0,
            ]));
        }
        _ => return Err(STATUS_INVALID_PARAMETER),
    }
    publish(out, len, result, header.len(), &[&header, &tail])
}

pub unsafe extern "win64" fn NtQueryKey(
    key: HANDLE,
    class: u32,
    info: *mut u8,
    len: u32,
    result: *mut u32,
) -> NTSTATUS {
    key_info(key, None, class, info, len, result).unwrap_or_else(|s| s)
}

pub unsafe extern "win64" fn NtEnumerateKey(
    key: HANDLE,
    index: u32,
    class: u32,
    info: *mut u8,
    len: u32,
    result: *mut u32,
) -> NTSTATUS {
    key_info(key, Some(index), class, info, len, result).unwrap_or_else(|s| s)
}

unsafe fn subkey(handle: HANDLE, output: *mut UNICODE_STRING, index: u32) -> Result<(), NTSTATUS> {
    let desc = read::<16>(output.cast())?;
    let max = u16::from_le_bytes(desc[2..4].try_into().unwrap()) as usize;
    let buffer = usize::from_le_bytes(desc[8..].try_into().unwrap()) as *mut u8;
    let record = describe(handle, Some(index), 0)?;
    let name = wide(record.path.rsplit('\\').next().unwrap_or_default());
    let required = u16::try_from(name.len()).map_err(|_| STATUS_NAME_TOO_LONG)?;
    if max == 0 {
        return Err(STATUS_BUFFER_TOO_SMALL);
    }
    writable(output.cast(), 2)?;
    if max >= name.len() {
        write(buffer, &name)?;
    }
    write(output.cast(), &required.to_le_bytes())?;
    if max < name.len() {
        return Err(STATUS_BUFFER_OVERFLOW);
    }
    Ok(())
}

pub unsafe extern "win64" fn RtlpNtEnumerateSubKey(
    handle: HANDLE,
    output: *mut UNICODE_STRING,
    index: u32,
) -> NTSTATUS {
    subkey(handle, output, index)
        .err()
        .unwrap_or(STATUS_SUCCESS)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};
    use crate::ntdll::{
        NtEnumerateValueKey, NtQueryMultipleValueKey, NtQueryValueKey, RtlpNtQueryValueKey,
    };
    use std::ptr::{null, null_mut};

    pub(in crate::ntdll) fn z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn u32_at(bytes: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap())
    }

    fn string(units: &mut [u16]) -> UNICODE_STRING {
        UNICODE_STRING {
            len: (units.len() * 2) as u16,
            max: (units.len() * 2) as u16,
            buf: units.as_mut_ptr(),
        }
    }

    // Each test owns a fresh, temporary guest-only leaf and closes it even
    // when an assertion fails. Never reuse an existing registry entry.
    pub(in crate::ntdll) struct Fixture {
        pub(in crate::ntdll) key: HANDLE,
        pub(in crate::ntdll) name: String,
        deleted: bool,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.key);
                if !self.deleted {
                    RegDeleteTreeW(HKCU, z(&self.name).as_ptr());
                }
            }
        }
    }

    pub(in crate::ntdll) unsafe fn fixture(test: &str) -> Fixture {
        let name = format!("NtKeyRead{test}{}", std::process::id());
        let mut key = null_mut();
        let mut disposition = 0;
        assert_eq!(
            RegCreateKeyExW(
                HKCU,
                z(&name).as_ptr(),
                0,
                z("Nλ").as_mut_ptr(),
                0,
                0xf003f,
                null_mut(),
                &mut key,
                &mut disposition
            ),
            0
        );
        assert_eq!(disposition, 1);
        let fixture = Fixture {
            key,
            name,
            deleted: false,
        };
        let mut child = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                key,
                z("Child").as_ptr(),
                0,
                z("Tree").as_mut_ptr(),
                0,
                0xf003f,
                null_mut(),
                &mut child,
                null_mut()
            ),
            0
        );
        assert_eq!(RegCloseKey(child), 0);
        assert_eq!(
            RegSetValueExW(key, z("Mix").as_ptr(), 0, 3, [1u8, 2, 3].as_ptr(), 3),
            0
        );
        assert_eq!(RegSetValueExW(key, null(), 0, 3, [7u8, 8].as_ptr(), 2), 0);
        fixture
    }

    fn attributes(root: HANDLE, path: &str, flags: u32, run: impl FnOnce(*mut c_void)) {
        let mut fields = [0u8; 49];
        let mut desc = [0u8; 17];
        let mut name = vec![0xa5u8];
        name.extend(wide(path));
        let bytes = ((name.len() - 1) as u16).to_le_bytes();
        desc[1..3].copy_from_slice(&bytes);
        desc[3..5].copy_from_slice(&bytes);
        desc[9..17].copy_from_slice(&(name[1..].as_ptr() as usize).to_le_bytes());
        fields[1..5].copy_from_slice(&48u32.to_le_bytes());
        fields[9..17].copy_from_slice(&(root as usize).to_le_bytes());
        fields[17..25].copy_from_slice(&(desc[1..].as_ptr() as usize).to_le_bytes());
        fields[25..29].copy_from_slice(&flags.to_le_bytes());
        run(fields[1..].as_mut_ptr().cast());
    }

    #[test]
    fn typed_read_handles_preserve_paths_rights_and_deletion_identity() {
        unsafe {
            let mut f = fixture("Handles");
            let full = format!(r"{}\{}\{}", BASE_USER, current_user().unwrap(), f.name);
            let mut bytes = [0xa5u8; 10];
            let slot = bytes.as_mut_ptr().add(1).cast::<HANDLE>();
            attributes(null_mut(), &full, 0x42, |attrs| {
                assert_eq!(NtOpenKeyEx(slot, 2, attrs, 0), STATUS_ACCESS_DENIED);
                assert_eq!(NtOpenKeyEx(slot, 0x301, attrs, 0), STATUS_INVALID_PARAMETER);
                assert_eq!(NtOpenKeyEx(slot, 0x201, attrs, 0), STATUS_NOT_SUPPORTED);
                assert_eq!(NtOpenKeyEx(slot, 1, attrs, 8), STATUS_NOT_SUPPORTED);
                assert!(slot.read_unaligned().is_null());
                assert_eq!(NtOpenKeyEx(slot, 1, attrs, 0), 0);
            });
            let opened = slot.read_unaligned();
            assert_eq!([bytes[0], bytes[9]], [0xa5; 2]);
            assert_eq!(
                handles::get_flags(opened),
                Some(handles::HANDLE_FLAG_INHERIT)
            );
            let mut out = [0xabu8; 256];
            let mut n = 0u32;
            assert_eq!(
                NtEnumerateKey(opened, 0, 0, out.as_mut_ptr(), 128, &mut n),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtQueryKey(opened, 3, out.as_mut_ptr(), 3, &mut n),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(out, [0xab; 256]);
            let size = 4 + wide(&full).len();
            assert_eq!(n as usize, size);
            assert_eq!(
                NtQueryKey(opened, 3, out.as_mut_ptr(), 5, &mut n),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(u32_at(&out, 0) as usize, size - 4);
            assert_eq!(out[5], 0xab);
            assert_eq!(NtQueryKey(opened, 3, out.as_mut_ptr(), 256, &mut n), 0);
            assert_eq!(&out[4..size], wide(&full));
            assert_eq!(RtlCheckRegistryKey(0, z(&full).as_ptr()), 0);
            assert_eq!(RtlCheckRegistryKey(5, z(&f.name).as_ptr()), 0);
            assert_eq!(RtlCheckRegistryKey(0x4000_0000, opened.cast()), 0);
            assert_eq!(
                RtlCheckRegistryKey(0, z("bad-relative").as_ptr()),
                STATUS_OBJECT_PATH_SYNTAX_BAD
            );
            assert_eq!(
                RtlCheckRegistryKey(0, z(&format!(r"{}\S-1-0-0\{}", BASE_USER, f.name)).as_ptr()),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            attributes(f.key, "chILD", 0x70, |attrs| {
                assert_eq!(RtlpNtOpenKey(slot, 8, attrs), 0);
                assert_eq!(
                    attrs.cast::<u8>().add(24).cast::<u32>().read_unaligned(),
                    0x40
                );
            });
            let child = slot.read_unaligned();
            assert_eq!(
                NtQueryKey(child, 1, out.as_mut_ptr(), 256, &mut n),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(NtQueryKey(child, 3, out.as_mut_ptr(), 256, &mut n), 0);
            assert!(out[..n as usize].ends_with(&wide("\\Child")));
            assert_eq!(
                NtQueryValueKey(child, &string(&mut []), 2, null_mut(), 0, &mut n),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(RegCloseKey(child), 0);
            assert_eq!(RegDeleteTreeW(HKCU, z(&f.name).as_ptr()), 0);
            f.deleted = true;
            assert_eq!(
                NtQueryKey(opened, 3, null_mut(), 0, &mut n),
                STATUS_KEY_DELETED
            );
            assert_eq!(RegCloseKey(opened), 0);
            assert_eq!(
                NtQueryKey(opened, 3, null_mut(), 0, &mut n),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtQueryKey(HKCU, 3, null_mut(), 0, &mut n),
                STATUS_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn key_records_count_raw_bytes_and_retain_class_metadata() {
        unsafe {
            let f = fixture("Key");
            let name = wide(&f.name);
            let mut out = [0xa5u8; 130];
            let ptr = out.as_mut_ptr().add(1);
            let mut n = 0;
            assert_eq!(NtQueryKey(f.key, 0, ptr, 128, &mut n), 0);
            assert_eq!(n as usize, 16 + name.len());
            assert_eq!(&out[17..1 + n as usize], name);
            assert_ne!(u64::from_le_bytes(out[1..9].try_into().unwrap()), 0);
            assert_eq!(NtQueryKey(f.key, 1, ptr, 128, &mut n), 0);
            assert_eq!(u32_at(&out, 13), 24 + name.len() as u32);
            assert_eq!(u32_at(&out, 17), 4);
            assert_eq!(&out[25 + name.len()..1 + n as usize], wide("Nλ"));
            assert_eq!(NtQueryKey(f.key, 2, ptr, 128, &mut n), 0);
            assert_eq!(n, 48);
            assert_eq!(&out[9..45], dwords(&[0, 44, 4, 1, 10, 8, 2, 6, 3]));
            assert_eq!(&out[45..49], wide("Nλ"));
            assert_eq!(NtQueryKey(f.key, 4, ptr, 128, &mut n), 0);
            assert_eq!(n, 40);
            assert_eq!(&out[9..37], dwords(&[0, 1, 10, 2, 6, 3, name.len() as u32]));
            assert_eq!(NtEnumerateKey(f.key, 0, 1, ptr, 128, &mut n), 0);
            assert_eq!(n, 42);
            assert_eq!(&out[9..25], dwords(&[0, 34, 8, 10]));
            assert_eq!(&out[25..43], wide("ChildTree"));
            assert_eq!(
                NtEnumerateKey(f.key, 1, 0, ptr, 128, &mut n),
                STATUS_NO_MORE_ENTRIES
            );
            assert_eq!(
                NtEnumerateKey(f.key, u32::MAX, 0, ptr, 128, &mut n),
                STATUS_NO_MORE_ENTRIES
            );
            assert_eq!(
                NtQueryKey(f.key, 9, ptr, 128, &mut n),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!([out[0], out[129]], [0xa5; 2]);
            let mut raw = [0x55u8; 12];
            let mut text = UNICODE_STRING {
                len: 4,
                max: 0,
                buf: raw.as_mut_ptr().add(1).cast(),
            };
            assert_eq!(
                RtlpNtEnumerateSubKey(f.key, &mut text, 0),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(text.len, 4);
            text.max = 9;
            assert_eq!(
                RtlpNtEnumerateSubKey(f.key, &mut text, 0),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(text.len, 10);
            assert_eq!(raw, [0x55; 12]);
            text.max = 10;
            assert_eq!(RtlpNtEnumerateSubKey(f.key, &mut text, 0), 0);
            assert_eq!(&raw[1..11], wide("Child"));
            assert_eq!([raw[0], raw[11]], [0x55; 2]);
        }
    }

    #[test]
    fn queried_values_keep_spelling_and_report_partial_record_sizes() {
        unsafe {
            let f = fixture("Values");
            let mut out = [0x55u8; 70];
            let p = out.as_mut_ptr().add(1);
            let r = p.add(64).cast::<u32>();
            let mut units = z("mIX");
            let mut desc = string(&mut units);
            let query = |class, cap| NtQueryValueKey(f.key, &desc, class, p, cap, r);
            assert_eq!(query(2, 11), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(r.read_unaligned(), 15);
            assert_eq!(&out[1..65], &[0x55; 64]);
            assert_eq!(query(2, 14), STATUS_BUFFER_OVERFLOW);
            assert_eq!(&out[1..13], dwords(&[0, 3, 3]));
            assert_eq!(&out[13..16], &[1, 2, 0x55]);
            assert_eq!(query(2, 15), 0);
            assert_eq!(&out[13..16], &[1, 2, 3]);
            assert_eq!(query(0, 18), 0);
            assert_eq!(&out[1..13], dwords(&[0, 3, 6]));
            assert_eq!(&out[13..19], wide("mIX"));
            assert_eq!(query(1, 29), 0);
            assert_eq!(&out[1..21], dwords(&[0, 3, 26, 3, 6]));
            assert_eq!(&out[21..27], wide("mIX"));
            assert_eq!(&out[27..30], &[1, 2, 3]);
            assert_eq!(query(4, 11), 0);
            assert_eq!(&out[1..9], dwords(&[3, 3]));
            assert_eq!(&out[9..12], &[1, 2, 3]);
            let mut aligned = [0u64; 6];
            assert_eq!(
                NtQueryValueKey(f.key, &desc, 3, aligned.as_mut_ptr().cast(), 35, r),
                0
            );
            assert_eq!(r.read_unaligned(), 35);
            assert_eq!(aligned[1] as u32, 32);
            assert_eq!(aligned[4], 0x030201);
            assert_eq!(
                NtEnumerateValueKey(f.key, 1, 0, p, 0, r),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(r.read_unaligned(), 18);
            assert_eq!(NtEnumerateValueKey(f.key, 1, 0, p, 18, r), 0);
            assert_eq!(&out[13..19], wide("Mix"));
            assert_eq!(
                NtEnumerateValueKey(f.key, 2, 0, p, 18, r),
                STATUS_NO_MORE_ENTRIES
            );
            assert_eq!(NtEnumerateValueKey(f.key, 0, 2, p, 14, r), 0);
            assert_eq!(&out[13..15], &[7, 8]);
            out[1..5].fill(0x55);
            r.write_unaligned(1);
            let mut ty = 99;
            assert_eq!(
                RtlpNtQueryValueKey(f.key, &mut ty, p, r, null_mut()),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(ty, 3);
            assert_eq!(r.read_unaligned(), 2);
            assert_eq!(&out[1..5], &[0x55; 4]);
            assert_eq!(RtlpNtQueryValueKey(f.key, &mut ty, p, r, null_mut()), 0);
            assert_eq!(&out[1..5], &[7, 8, 0x55, 0x55]);
            assert_eq!([out[0], out[69]], [0x55; 2]);
            desc.len = 1;
            assert_eq!(
                NtQueryValueKey(f.key, &desc, 0, p, 18, r),
                STATUS_OBJECT_NAME_INVALID
            );
            desc.len = 2;
            desc.buf = 1usize as _;
            assert_eq!(
                NtQueryValueKey(f.key, &desc, 0, p, 18, r),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQueryValueKey(f.key, null(), 0, p, 18, r),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQueryKey(f.key, 0, p, 18, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtQueryKey(f.key, 0, 1usize as _, 18, r),
                STATUS_ACCESS_VIOLATION
            );
        }
    }

    #[test]
    fn batch_aligns_each_value_and_leaves_later_outputs_empty_on_overflow() {
        unsafe {
            let f = fixture("Batch");
            let mut words = z("Mix");
            let mut missing = z("Missing");
            let a = string(&mut words);
            let b = string(&mut []);
            let c = string(&mut missing);
            let mut entries = [[u64::MAX; 3]; 3];
            for (i, desc) in [&a, &b, &a].into_iter().enumerate() {
                entries[i][0] = desc as *const _ as u64;
            }
            let names = entries.map(|e| e[0]);
            let mut output = [0x55555555u32; 4];
            let mut capacity = 6;
            let mut required = 0;
            let table = entries.as_mut_ptr().cast();
            let p = output.as_mut_ptr().cast();
            assert_eq!(
                NtQueryMultipleValueKey(f.key, table, 3, p, &mut capacity, &mut required),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!((capacity, required), (6, 11));
            assert_eq!(entries[0], [names[0], 3, 0xffff_ffff_0000_0003]);
            assert_eq!(entries[1], [names[1], 0x4_0000_0002, 0xffff_ffff_0000_0003]);
            assert_eq!(entries[2], [names[2], 0, 0xffff_ffff_0000_0000]);
            assert_eq!(output, [0x55030201, 0x55550807, 0x55555555, 0x55555555]);
            capacity = 16;
            assert_eq!(
                NtQueryMultipleValueKey(f.key, table, 3, p, &mut capacity, &mut required),
                0
            );
            assert_eq!((capacity, required), (11, 11));
            assert_eq!(entries[2], [names[2], 0x8_0000_0003, 0xffff_ffff_0000_0003]);
            assert_eq!(output, [0x55030201, 0x55550807, 0x55030201, 0x55555555]);
            entries[2][0] = &c as *const _ as u64;
            let before = entries;
            capacity = 0;
            required = 99;
            assert_eq!(
                NtQueryMultipleValueKey(f.key, table, 3, null_mut(), &mut capacity, &mut required),
                STATUS_OBJECT_NAME_NOT_FOUND
            );
            assert_eq!(entries, before);
            assert_eq!(required, 99);
            assert_eq!(
                NtQueryMultipleValueKey(f.key, table, 65537, p, &mut capacity, &mut required),
                STATUS_INSUFFICIENT_RESOURCES
            );
            capacity = 12;
            assert_eq!(
                NtQueryMultipleValueKey(
                    f.key,
                    null_mut(),
                    0,
                    null_mut(),
                    &mut capacity,
                    &mut required
                ),
                0
            );
            assert_eq!((capacity, required), (12, 0));
            assert_eq!(
                NtQueryMultipleValueKey(
                    null_mut(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut capacity,
                    null_mut()
                ),
                STATUS_INVALID_HANDLE
            );
        }
    }
}
