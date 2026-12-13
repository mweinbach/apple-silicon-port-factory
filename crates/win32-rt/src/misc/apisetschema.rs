// Ported from Wine 11.23 dlls/apisetschema/ (LGPL-2.1-or-later)
//! `apisetschema.dll`: Windows 10/11 API Set Schema v6 (`API_SET_NAMESPACE`).
//!
//! Uses the 672-entry Wine 11.23 and 12.0-rc2 `api-ms-win-*` / `ext-ms-*`
//! contract mapping table, constructs a binary-exact Windows 10 `API_SET_NAMESPACE` v6
//! lookup image on demand ([`schema_v6_bytes`]), implements hash-indexed binary search
//! ([`query_namespace_v6`], [`resolve_apiset`]), and exports `DllCanUnloadNow`,
//! `DllGetClassObject`, `ApiSetQueryApiSetPresence`, and `ApiSetQueryApiSetPresenceEx`.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::com::{write_null_out, Guid};
use crate::ntdll::UNICODE_STRING;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (winternl.h, ApiSet Schema Version 6)
// ---------------------------------------------------------------------------

pub const API_SET_SCHEMA_VERSION_V6: ULONG = 6;
pub const API_SET_HASH_FACTOR: ULONG = 31;
pub const API_SET_SCHEMA_ENTRY_FLAG_SEALED: ULONG = 1;

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
const STATUS_APISET_NOT_PRESENT: NTSTATUS = 0xC000_0482u32 as NTSTATUS;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct API_SET_NAMESPACE {
    pub Version: ULONG,
    pub Size: ULONG,
    pub Flags: ULONG,
    pub Count: ULONG,
    pub EntryOffset: ULONG,
    pub HashOffset: ULONG,
    pub HashFactor: ULONG,
}
const _: () = assert!(std::mem::size_of::<API_SET_NAMESPACE>() == 28);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct API_SET_HASH_ENTRY {
    pub Hash: ULONG,
    pub Index: ULONG,
}
const _: () = assert!(std::mem::size_of::<API_SET_HASH_ENTRY>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct API_SET_NAMESPACE_ENTRY {
    pub Flags: ULONG,
    pub NameOffset: ULONG,
    pub NameLength: ULONG,
    pub HashedLength: ULONG,
    pub ValueOffset: ULONG,
    pub ValueCount: ULONG,
}
const _: () = assert!(std::mem::size_of::<API_SET_NAMESPACE_ENTRY>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct API_SET_VALUE_ENTRY {
    pub Flags: ULONG,
    pub NameOffset: ULONG,
    pub NameLength: ULONG,
    pub ValueOffset: ULONG,
    pub ValueLength: ULONG,
}
const _: () = assert!(std::mem::size_of::<API_SET_VALUE_ENTRY>() == 20);

// Shared with static import resolution so the guest namespace and the loader
// can use the same contract names, revisions and empty hosts.
pub use port_manifest::api_sets::APISET_ENTRIES;

// ---------------------------------------------------------------------------
// Windows 10 ApiSet Schema v6 Binary Builder & Resolver
// ---------------------------------------------------------------------------

fn apiset_hash_len_str(name: &str) -> usize {
    let base = name.split('.').next().unwrap_or(name);
    base.rfind('-').unwrap_or(0)
}

fn apiset_hash_u16(units: &[u16], hash_len: usize, factor: u32) -> u32 {
    let mut h: u32 = 0;
    for &ch in units.iter().take(hash_len) {
        let lower = if (b'A' as u16..=b'Z' as u16).contains(&ch) {
            ch + 32
        } else {
            ch
        };
        h = h.wrapping_mul(factor).wrapping_add(lower as u32);
    }
    h
}

fn apiset_hash_str(name: &str, factor: u32) -> (u32, usize) {
    let hl = apiset_hash_len_str(name);
    let mut h: u32 = 0;
    for b in name.bytes().take(hl) {
        let lower = b.to_ascii_lowercase();
        h = h.wrapping_mul(factor).wrapping_add(lower as u32);
    }
    (h, hl)
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

fn write_u32_le(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let s = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Construct a binary-exact Windows 10 `API_SET_NAMESPACE` v6 image from [`APISET_ENTRIES`].
pub fn build_namespace_v6(entries: &[(&str, &str)]) -> Vec<u8> {
    let count = entries.len();
    let header_size = std::mem::size_of::<API_SET_NAMESPACE>();
    let entry_size = std::mem::size_of::<API_SET_NAMESPACE_ENTRY>();
    let value_size = std::mem::size_of::<API_SET_VALUE_ENTRY>();
    let hash_size = std::mem::size_of::<API_SET_HASH_ENTRY>();

    let entry_offset = header_size;
    let value_offset_base = entry_offset + count * entry_size;
    let hash_offset = value_offset_base + count * value_size;
    let str_offset_base = hash_offset + count * hash_size;

    let mut str_pool: Vec<u8> = Vec::new();
    let mut append_utf16 = |s: &str| -> (u32, u32) {
        if s.is_empty() {
            return (0, 0);
        }
        let off = (str_offset_base + str_pool.len()) as u32;
        let start = str_pool.len();
        for u in s.encode_utf16() {
            str_pool.extend_from_slice(&u.to_le_bytes());
        }
        let byte_len = (str_pool.len() - start) as u32;
        while str_pool.len() % 4 != 0 {
            str_pool.push(0);
        }
        (off, byte_len)
    };

    let mut ns_entries: Vec<(u32, u32, u32, u32, u32, u32)> = Vec::with_capacity(count);
    let mut val_entries: Vec<(u32, u32, u32, u32, u32)> = Vec::with_capacity(count);
    let mut hashes: Vec<(u32, u32)> = Vec::with_capacity(count);

    for (idx, &(api, host)) in entries.iter().enumerate() {
        let (hash, hash_len_chars) = apiset_hash_str(api, API_SET_HASH_FACTOR);
        let (name_off, name_len) = append_utf16(api);
        let (val_off, val_len) = append_utf16(host);
        let val_entry_off = (value_offset_base + idx * value_size) as u32;
        let val_count = if host.is_empty() { 0u32 } else { 1u32 };

        ns_entries.push((
            API_SET_SCHEMA_ENTRY_FLAG_SEALED,
            name_off,
            name_len,
            (hash_len_chars * 2) as u32,
            val_entry_off,
            val_count,
        ));
        val_entries.push((0, 0, 0, val_off, val_len));
        hashes.push((hash, idx as u32));
    }

    hashes.sort_unstable_by_key(|&(h, idx)| (h, idx));

    let total_size = align4(str_offset_base + str_pool.len());
    let mut buf = vec![0u8; total_size];

    // Header
    write_u32_le(&mut buf, 0, API_SET_SCHEMA_VERSION_V6);
    write_u32_le(&mut buf, 4, total_size as u32);
    write_u32_le(&mut buf, 8, 0);
    write_u32_le(&mut buf, 12, count as u32);
    write_u32_le(&mut buf, 16, entry_offset as u32);
    write_u32_le(&mut buf, 20, hash_offset as u32);
    write_u32_le(&mut buf, 24, API_SET_HASH_FACTOR);

    // Namespace entries
    for (i, &(flags, name_off, name_len, hashed_len, val_off, val_cnt)) in
        ns_entries.iter().enumerate()
    {
        let base = entry_offset + i * entry_size;
        write_u32_le(&mut buf, base, flags);
        write_u32_le(&mut buf, base + 4, name_off);
        write_u32_le(&mut buf, base + 8, name_len);
        write_u32_le(&mut buf, base + 12, hashed_len);
        write_u32_le(&mut buf, base + 16, val_off);
        write_u32_le(&mut buf, base + 20, val_cnt);
    }

    // Value entries
    for (i, &(flags, name_off, name_len, val_off, val_len)) in val_entries.iter().enumerate() {
        let base = value_offset_base + i * value_size;
        write_u32_le(&mut buf, base, flags);
        write_u32_le(&mut buf, base + 4, name_off);
        write_u32_le(&mut buf, base + 8, name_len);
        write_u32_le(&mut buf, base + 12, val_off);
        write_u32_le(&mut buf, base + 16, val_len);
    }

    // Sorted hash table
    for (i, &(h, idx)) in hashes.iter().enumerate() {
        let base = hash_offset + i * hash_size;
        write_u32_le(&mut buf, base, h);
        write_u32_le(&mut buf, base + 4, idx);
    }

    // UTF-16LE string pool
    buf[str_offset_base..str_offset_base + str_pool.len()].copy_from_slice(&str_pool);
    buf
}

/// Cached static Windows 10 `API_SET_NAMESPACE` v6 binary blob for this process.
pub fn schema_v6_bytes() -> &'static [u8] {
    static BLOB: OnceLock<Vec<u8>> = OnceLock::new();
    BLOB.get_or_init(|| build_namespace_v6(APISET_ENTRIES))
}

/// Query a binary `API_SET_NAMESPACE` v6 image for `name_units` (UTF-16LE code units).
/// Returns `(in_schema_exact, Option<resolved_host_dll>)` or an `NTSTATUS` error.
pub fn query_namespace_v6(
    map: &[u8],
    name_units: &[u16],
    forbid_extension: bool,
) -> Result<(bool, Option<String>), NTSTATUS> {
    if name_units.len() <= 4 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let starts_prefix = |pfx: &[u8; 4]| {
        name_units
            .iter()
            .take(4)
            .zip(pfx.iter())
            .all(|(&u, &b)| (u <= 0x7F) && (u as u8).eq_ignore_ascii_case(&b))
    };
    if !starts_prefix(b"api-") && !starts_prefix(b"ext-") {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut hash_len = 0usize;
    for (i, &u) in name_units.iter().enumerate() {
        if u == b'.' as u16 {
            if forbid_extension {
                return Err(STATUS_INVALID_PARAMETER);
            }
            break;
        }
        if u == b'-' as u16 {
            hash_len = i;
        }
    }
    if hash_len == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }

    let version = read_u32_le(map, 0).ok_or(STATUS_APISET_NOT_PRESENT)?;
    if version != API_SET_SCHEMA_VERSION_V6 {
        return Err(STATUS_APISET_NOT_PRESENT);
    }
    let count = read_u32_le(map, 12).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
    let entry_offset = read_u32_le(map, 16).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
    let hash_offset = read_u32_le(map, 20).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
    let factor = read_u32_le(map, 24).ok_or(STATUS_APISET_NOT_PRESENT)?;

    let target_hash = apiset_hash_u16(name_units, hash_len, factor);

    let mut lo: isize = 0;
    let mut hi: isize = (count as isize) - 1;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let hoff = hash_offset + (mid as usize) * 8;
        let h = read_u32_le(map, hoff).ok_or(STATUS_APISET_NOT_PRESENT)?;
        if h < target_hash {
            lo = mid + 1;
        } else if h > target_hash {
            hi = mid - 1;
        } else {
            let idx = read_u32_le(map, hoff + 4).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            if idx >= count {
                return Err(STATUS_APISET_NOT_PRESENT);
            }
            let eoff = entry_offset + idx * 24;
            let name_off = read_u32_le(map, eoff + 4).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let name_len = read_u32_le(map, eoff + 8).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let hashed_len = read_u32_le(map, eoff + 12).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let val_off = read_u32_le(map, eoff + 16).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let val_cnt = read_u32_le(map, eoff + 20).ok_or(STATUS_APISET_NOT_PRESENT)?;

            if name_len % 2 != 0 || hashed_len > name_len {
                return Err(STATUS_APISET_NOT_PRESENT);
            }
            if hashed_len != hash_len * 2 {
                return Ok((false, None));
            }
            let stored_bytes = map
                .get(name_off..name_off + name_len)
                .ok_or(STATUS_APISET_NOT_PRESENT)?;
            let eq_prefix = (0..hash_len).all(|i| {
                let su = u16::from_le_bytes([stored_bytes[i * 2], stored_bytes[i * 2 + 1]]);
                let nu = name_units[i];
                let a = if (b'A' as u16..=b'Z' as u16).contains(&su) { su + 32 } else { su };
                let b = if (b'A' as u16..=b'Z' as u16).contains(&nu) { nu + 32 } else { nu };
                a == b
            });
            if !eq_prefix {
                return Ok((false, None));
            }
            let exact = name_len == name_units.len() * 2
                && (0..name_units.len()).all(|i| {
                    let su = u16::from_le_bytes([stored_bytes[i * 2], stored_bytes[i * 2 + 1]]);
                    let nu = name_units[i];
                    let a = if (b'A' as u16..=b'Z' as u16).contains(&su) { su + 32 } else { su };
                    let b = if (b'A' as u16..=b'Z' as u16).contains(&nu) { nu + 32 } else { nu };
                    a == b
                });
            if val_cnt == 0 {
                return Ok((exact, None));
            }
            let host_off = read_u32_le(map, val_off + 12).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            let host_len = read_u32_le(map, val_off + 16).ok_or(STATUS_APISET_NOT_PRESENT)? as usize;
            if host_off == 0 || host_len == 0 {
                return Ok((exact, None));
            }
            if host_len % 2 != 0 {
                return Err(STATUS_APISET_NOT_PRESENT);
            }
            let host_bytes = map
                .get(host_off..host_off + host_len)
                .ok_or(STATUS_APISET_NOT_PRESENT)?;
            let mut host_units = Vec::with_capacity(host_len / 2);
            for chunk in host_bytes.chunks_exact(2) {
                host_units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
            return Ok((exact, Some(String::from_utf16_lossy(&host_units))));
        }
    }
    Ok((false, None))
}

/// Resolve an API-set contract name (case-insensitive, with or without `.dll`) to its host DLL.
pub fn resolve_apiset(name: &str) -> Option<String> {
    let units: Vec<u16> = name.encode_utf16().collect();
    query_namespace_v6(schema_v6_bytes(), &units, false)
        .ok()
        .and_then(|(_, host)| host)
}

// ---------------------------------------------------------------------------
// Win64 Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

// Wine 12.0-rc2 dlls/ntdll/loader.c, ApiSetQueryApiSetPresence[Ex].
// Copyright 1995, 2003 Alexandre Julliard, 2002 Dmitry Timoshkov for CodeWeavers.
// LGPL-2.1-or-later. Only Length bytes are input. MaximumLength and the
// descriptor padding need not be initialized. No trailing NUL is required.
unsafe fn counted_contract(
    name: *const UNICODE_STRING,
    extended: bool,
) -> Result<(bool, Option<String>), NTSTATUS> {
    use crate::kernel32::memory::inaccessible;
    if name.is_null() || inaccessible(name as usize, std::mem::size_of::<UNICODE_STRING>(), false).is_some() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let len = std::ptr::addr_of!((*name).len).read_unaligned() as usize;
    let count = len / 2;
    if count == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let buf = std::ptr::addr_of!((*name).buf).read_unaligned();
    if buf.is_null() || inaccessible(buf as usize, count * 2, false).is_some() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let units: Vec<u16> = (0..count).map(|i| buf.add(i).read_unaligned()).collect();
    let (exact, host) = query_namespace_v6(schema_v6_bytes(), &units, extended)?;
    Ok((exact && len % 2 == 0, host))
}

pub unsafe extern "win64" fn ApiSetQueryApiSetPresence(
    name: *const UNICODE_STRING,
    present: *mut BOOLEAN,
) -> NTSTATUS {
    if name.is_null() || present.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let is_present = matches!(counted_contract(name, false), Ok((_, Some(_))));
    present.write_unaligned(u8::from(is_present));
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn ApiSetQueryApiSetPresenceEx(
    name: *const UNICODE_STRING,
    in_schema: *mut BOOLEAN,
    present: *mut BOOLEAN,
) -> NTSTATUS {
    if name.is_null() || in_schema.is_null() || present.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    match counted_contract(name, true) {
        Ok((exact, host)) => {
            std::ptr::write_unaligned(in_schema, u8::from(exact));
            std::ptr::write_unaligned(present, u8::from(exact && host.is_some()));
            STATUS_SUCCESS
        }
        Err(STATUS_APISET_NOT_PRESENT) => {
            std::ptr::write_unaligned(in_schema, 0);
            std::ptr::write_unaligned(present, 0);
            STATUS_SUCCESS
        }
        Err(e) => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;

    // Cases adapted from Wine 12.0-rc2 dlls/kernel32/tests/module.c,
    // test_apisets (Copyright 2004 Eric Pouech, LGPL-2.1-or-later).
    #[test]
    fn presence_queries_distinguish_exact_names_from_loader_resolution() {
        let console = "api-ms-win-core-console-l1-1-0";
        for (name, legacy, extended) in [
            (console, 1, Some((1, 1))),
            ("API-MS-WIN-CORE-CONSOLE-L1-1-0", 1, Some((1, 1))),
            ("api-ms-win-core-console-l1-1-0.dll", 1, None),
            ("api-ms-win-core-console-l1-1-9", 1, Some((0, 0))),
            ("api-ms-win-core-console-l1-1-9.dll", 1, None),
            ("api-ms-win-core-console-l1-1", 0, Some((0, 0))),
            ("api-ms-win-core-console-l1-1-0.fake", 1, None),
            ("api-ms-win-foo-bar-l1-1-0", 0, Some((0, 0))),
            ("api-ms-win-foo-bar-l1-1-0.dll", 0, None),
            ("ext-ms-win-gdi-draw-l1-1-1", 1, Some((1, 1))),
            ("ext-ms-win-gdi-draw-l1-1-1.dll", 1, None),
            ("api-ms-win-deprecated-apis-advapi-l1-1-0", 0, Some((1, 0))),
            ("kernel32.dll", 0, None),
            ("foo", 0, None),
            ("foo.dll", 0, None),
            ("", 0, None),
        ] {
            unsafe {
                let mut raw = [0xccu8; 129];
                let buf = raw.as_mut_ptr().add(1).cast::<u16>();
                for (index, unit) in name.encode_utf16().enumerate() {
                    buf.add(index).write_unaligned(unit);
                }
                let mut storage = [0xddu8; 18];
                let desc = storage.as_mut_ptr().add(1).cast::<UNICODE_STRING>();
                let len = (name.len() * 2) as u16;
                std::ptr::addr_of_mut!((*desc).len).write_unaligned(len);
                std::ptr::addr_of_mut!((*desc).buf).write_unaligned(buf);
                let mut out = [0xffu8; 4];
                assert_eq!(ApiSetQueryApiSetPresence(desc, &mut out[1]), STATUS_SUCCESS);
                assert_eq!(out[1], legacy, "{name}");
                out[1] = 0xff;
                let status = ApiSetQueryApiSetPresenceEx(desc, &mut out[1], &mut out[2]);
                let expected = if extended.is_some() { STATUS_SUCCESS } else { STATUS_INVALID_PARAMETER };
                assert_eq!(status, expected, "{name}");
                let (exact, found) = extended.unwrap_or((0xff, 0xff));
                assert_eq!(out, [0xff, exact, found, 0xff], "{name}");
                let ansi = std::ffi::CString::new(name).unwrap();
                assert_eq!(crate::kernel32::process::IsApiSetImplemented(ansi.as_ptr().cast()),
                    i32::from(found == 1), "{name}");
                if name == console {
                    std::ptr::addr_of_mut!((*desc).len).write_unaligned(len + 1);
                    assert_eq!(ApiSetQueryApiSetPresenceEx(desc, &mut out[1], &mut out[2]), STATUS_SUCCESS);
                    assert_eq!(out, [0xff, 0, 0, 0xff]);
                }
            }
        }
    }

    #[test]
    fn every_schema_entry_roundtrips_and_malformed_lengths_fail_cleanly() {
        for &(name, host) in APISET_ENTRIES {
            let units: Vec<u16> = name.encode_utf16().collect();
            let expected = (!host.is_empty()).then(|| host.to_string());
            assert_eq!(query_namespace_v6(schema_v6_bytes(), &units, true),
                Ok((true, expected)), "{name}");
        }
        let contract = "api-ms-win-test-l1-1-0";
        let mut image = build_namespace_v6(&[(contract, "test.dll")]);
        let entry = read_u32_le(&image, 16).unwrap() as usize;
        write_u32_le(&mut image, entry + 8, 2);
        let units: Vec<u16> = contract.encode_utf16().collect();
        assert_eq!(query_namespace_v6(&image, &units, true), Err(STATUS_APISET_NOT_PRESENT));
    }

    #[test]
    fn apiset_schema_v6_binary_and_resolution() {
        let blob = schema_v6_bytes();
        assert_eq!(read_u32_le(blob, 0), Some(API_SET_SCHEMA_VERSION_V6));
        assert_eq!(read_u32_le(blob, 12), Some(APISET_ENTRIES.len() as u32));
        assert_eq!(read_u32_le(blob, 24), Some(API_SET_HASH_FACTOR));
        assert_eq!(APISET_ENTRIES.len(), 672);

        // Resolution (case-insensitive, with/without .dll, different minor version)
        assert_eq!(
            resolve_apiset("api-ms-win-crt-runtime-l1-1-0.dll").as_deref(),
            Some("ucrtbase.dll")
        );
        assert_eq!(
            resolve_apiset("API-MS-WIN-CORE-SYNCH-L1-2-0").as_deref(),
            Some("kernelbase.dll")
        );
        assert_eq!(
            resolve_apiset("ext-ms-win-cluster-resutils-l1-1-3.dll").as_deref(),
            Some("resutils.dll")
        );
        // Empty target in schema returns None
        assert_eq!(resolve_apiset("api-ms-win-deprecated-apis-advapi-l1-1-0"), None);
        assert_eq!(resolve_apiset("not-an-apiset.dll"), None);
    }

    #[test]
    fn apiset_exports_presence_and_com_entry_points() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            let mut out = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());

            let mut units: Vec<u16> = "api-ms-win-crt-runtime-l1-1-0".encode_utf16().collect();
            let us = UNICODE_STRING {
                len: (units.len() * 2) as u16,
                max: (units.len() * 2) as u16,
                buf: units.as_mut_ptr(),
            };
            let mut present = 0u8;
            assert_eq!(ApiSetQueryApiSetPresence(&us, &mut present), STATUS_SUCCESS);
            assert_eq!(present, 1);

            let mut in_schema = 0u8;
            let mut present_ex = 0u8;
            assert_eq!(
                ApiSetQueryApiSetPresenceEx(&us, &mut in_schema, &mut present_ex),
                STATUS_SUCCESS
            );
            assert_eq!(in_schema, 1);
            assert_eq!(present_ex, 1);

            // Extension forbidden in Ex
            let mut with_dll: Vec<u16> =
                "api-ms-win-crt-runtime-l1-1-0.dll".encode_utf16().collect();
            let us_dll = UNICODE_STRING {
                len: (with_dll.len() * 2) as u16,
                max: (with_dll.len() * 2) as u16,
                buf: with_dll.as_mut_ptr(),
            };
            assert_eq!(
                ApiSetQueryApiSetPresenceEx(&us_dll, &mut in_schema, &mut present_ex),
                STATUS_INVALID_PARAMETER
            );
        }

        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "ApiSetQueryApiSetPresence",
            "ApiSetQueryApiSetPresenceEx",
        ] {
            assert!(
                crate::lookup("apisetschema.dll", sym).is_some(),
                "missing export apisetschema.dll!{sym}"
            );
        }
    }
}
