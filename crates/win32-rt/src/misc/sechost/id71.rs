//! Retail-verified guest-local identity provider registry exports in
//! `sechost.dll` replacing Wine 12 stub declarations in `db/wine12_exports.tsv`:
//! - `EnumerateIdentityProviders` (ord `#1100`, RVA `0x1f310`)
//! - `GetDefaultIdentityProvider` (ord `#1109`, RVA `0x2cc10`)
//! - `GetIdentityProviderInfoByGUID` (ord `#1113`, RVA `0x1f1e0`)
//! - `GetIdentityProviderInfoByName` (ord `#1114`, RVA `0x25de0`)
//! - `ReleaseIdentityProviderEnumContext` (ord `#1223`, RVA `0x24200`)
//!
//! # Static verification summary
//! Verified via read-only `llvm-objdump` / PE inspection against the
//! SHA-verified Microsoft x64 `sechost.dll` 10.0.26100 reference binary
//! (`sha256: 5e7c073ce6e78e776e4f1d03563a63041e7deb2b843d95353cabe11f782511b1`,
//! ImageBase `0x180000000`):
//!
//! - Registry root: `HKEY_LOCAL_MACHINE\Software\Microsoft\IdentityStore\Providers`
//!   opened with `KEY_READ` (`0x20019`). Absence (`ERROR_FILE_NOT_FOUND` /
//!   `ERROR_PATH_NOT_FOUND`) yields `ERROR_NOT_SUPPORTED` (`0x32`) from
//!   `GetDefaultIdentityProvider` / `GetIdentityProviderInfoByGUID` /
//!   `GetIdentityProviderInfoByName`, and is mapped to `ERROR_NO_MORE_ITEMS`
//!   (`0x103`) by `EnumerateIdentityProviders`.
//! - Subkeys: each subkey whose name parses as a braced 38-WCHAR GUID
//!   (`{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`) via `RtlGUIDFromString` is
//!   inspected for required `REG_SZ` value `Name` (max `0xfe` bytes, even
//!   length, NUL-terminated) and optional `REG_DWORD` value `Connected` (max 4
//!   bytes; absent defaults to `0`). Malformed subkeys or values are skipped.
//!   Each valid provider gets `dwFlags = 2` (`Connected == 0`) or `3`
//!   (`Connected != 0`).
//! - Default selection (`helper_0x2cd34`): if the provider list is empty, no
//!   provider is marked default (`GetDefaultIdentityProvider` returns
//!   `ERROR_NOT_FOUND` `0x490`). Otherwise `DefaultProvider` (`REG_SZ`, max
//!   `0x80` bytes, braced GUID) is queried on the `Providers` key: if valid,
//!   connected providers (`dwFlags & 1 != 0`) are scanned for an exact GUID
//!   match, falling back to the last connected provider, and finally to the
//!   first provider in enumeration order; if `DefaultProvider` is absent or
//!   malformed, the first provider in enumeration order is selected.
//! - Public `IDENTITY_PROVIDER_INFO` layout (copied from internal node `+0x20`
//!   for `total_size - 0x20` bytes = `((0x28 + (wcslen(name) + 1) * 2 + 7) & !7)`):
//!   - `+0x00`: `u32` `cbSize` = `0x28` (40)
//!   - `+0x04`: `u32` zero padding
//!   - `+0x08`: `PCWSTR` `pwszName` (rebased to `pBuffer + 0x28` so the
//!     caller-owned output buffer is self-contained with caller lifetime)
//!   - `+0x10`: `GUID` (16 bytes)
//!   - `+0x20`: `u32` `dwFlags` (`2` or `3`)
//!   - `+0x24`: `u32` zero padding
//!   - `+0x28`: inline NUL-terminated UTF-16LE name, zero-padded to 8 bytes.
//! - Lookup misses return `ERROR_NO_MATCH` (`0x491`); undersized buffers write
//!   the required byte size to `*pcbBuffer` and return
//!   `ERROR_INSUFFICIENT_BUFFER` (`0x7a`); successful copies leave `*pcbBuffer`
//!   unchanged. `GetIdentityProviderInfoByName` rejects names longer than `0x7f`
//!   (127) WCHARs excluding NUL with `ERROR_INVALID_PARAMETER` (`0x57`) and
//!   compares names case-insensitively (`_wcsicmp`).
//! - `EnumerateIdentityProviders` validates `dwFlags & !0x3 == 0`, returns an
//!   opaque non-zero context carrying the 2-bit `dwFlags` filter and an
//!   immutable snapshot of the enumerated provider list, rejects mismatched
//!   `dwFlags` on continuation with `ERROR_INVALID_PARAMETER`, leaves the
//!   context intact on `ERROR_NO_MORE_ITEMS` until released, and
//!   `ReleaseIdentityProviderEnumContext` safely releases valid contexts and
//!   ignores `NULL`, low-bit-only, already-released, or unknown tokens.
//!
//! # Scope and limits
//! - Strictly guest-local: reads only the process-local guest registry under
//!   `HKLM\Software\Microsoft\IdentityStore\Providers` without touching host
//!   accounts, host registry, or network identity services.
//! - Unlike retail `sechost.dll`, missing root status is not permanently
//!   latched so guest registry creation/mutation is observed on subsequent
//!   queries without holding persistent watcher/event handles.
//! - None of these five exports accept guest callback function pointers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory;
use crate::types::err::{
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER,
    ERROR_MORE_DATA, ERROR_NOACCESS, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_FOUND, ERROR_NOT_SUPPORTED,
    ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
};
use crate::types::{GUID, HANDLE, LPCWSTR};
use std::collections::BTreeMap;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex};

const ERROR_NO_MATCH: u32 = 0x0491; // 1169

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_DWORD: u32 = 4;

const PROVIDERS_SUBKEY: &str = r"Software\Microsoft\IdentityStore\Providers";
const VALUE_NAME: &str = "Name";
const VALUE_CONNECTED: &str = "Connected";
const VALUE_DEFAULT_PROVIDER: &str = "DefaultProvider";

const IDENTITY_PROVIDER_INFO_HEADER_SIZE: u32 = 0x28;
const VALID_ENUM_FLAGS_MASK: u32 = 0x3;
const FLAG_PROVIDER_CONNECTED: u32 = 0x1;
const FLAG_PROVIDER_BASE: u32 = 0x2;

const MAX_SUBKEY_CCH: usize = 0x40; // 64 WCHARs
const MAX_NAME_REG_BYTES: usize = 0xfe; // 254 bytes (<= 126 chars + NUL)
const MAX_DEFAULT_REG_BYTES: usize = 0x80; // 128 bytes
const MAX_QUERY_NAME_CHARS: usize = 0x7f; // 127 WCHARs excluding NUL

const ENUM_CTX_TAG: u64 = 0x5349; // "SI" in top 16 bits
const MAX_ENUM_SESSIONS: usize = 256;
const MAX_PROVIDER_KEYS: u32 = 4096;

#[derive(Clone)]
struct ProviderRecord {
    guid: [u8; 16],
    name_units: Vec<u16>,
    flags: u32,
    is_default: bool,
}

impl ProviderRecord {
    fn info_size(&self) -> u32 {
        // Retail: total_node_size = (2 * wcslen + 0x51) & !7; info_size = total_node_size - 0x20.
        let raw = (IDENTITY_PROVIDER_INFO_HEADER_SIZE as usize) + (self.name_units.len() + 1) * 2;
        ((raw + 7) & !7) as u32
    }

    fn serialize_into_guest_payload(&self, guest_buf_addr: usize) -> Vec<u8> {
        let total = self.info_size() as usize;
        let mut out = vec![0u8; total];
        let name_ptr = guest_buf_addr.wrapping_add(IDENTITY_PROVIDER_INFO_HEADER_SIZE as usize);
        out[0x00..0x04].copy_from_slice(&IDENTITY_PROVIDER_INFO_HEADER_SIZE.to_le_bytes());
        // +0x04..0x08 stays zero (Win64 natural alignment padding).
        out[0x08..0x10].copy_from_slice(&(name_ptr as u64).to_le_bytes());
        out[0x10..0x20].copy_from_slice(&self.guid);
        out[0x20..0x24].copy_from_slice(&self.flags.to_le_bytes());
        // +0x24..0x28 stays zero (tail struct padding).
        let mut off = IDENTITY_PROVIDER_INFO_HEADER_SIZE as usize;
        for &unit in &self.name_units {
            out[off..off + 2].copy_from_slice(&unit.to_le_bytes());
            off += 2;
        }
        // Trailing NUL and alignment padding bytes are already zeroed.
        out
    }
}

struct ProviderSnapshot {
    providers: Vec<ProviderRecord>,
}

struct EnumSession {
    snapshot: Arc<ProviderSnapshot>,
    flags: u32,
}

#[derive(Default)]
struct EnumTable {
    next_id: u32,
    sessions: BTreeMap<u32, EnumSession>,
}

static ENUM_TABLE: LazyLock<Mutex<EnumTable>> = LazyLock::new(Mutex::default);

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn encode_enum_context(session_id: u32, index: usize, flags: u32) -> usize {
    let raw = (ENUM_CTX_TAG << 48)
        | ((u64::from(session_id) & 0x00ff_ffff) << 24)
        | (((index as u64) & 0x003f_ffff) << 2)
        | u64::from(flags & VALID_ENUM_FLAGS_MASK);
    raw as usize
}

fn decode_enum_context(ctx: usize) -> Option<(u32, usize, u32)> {
    if (ctx & !3usize) == 0 {
        return None;
    }
    let raw = ctx as u64;
    if (raw >> 48) != ENUM_CTX_TAG {
        return None;
    }
    let session_id = ((raw >> 24) & 0x00ff_ffff) as u32;
    let index = ((raw >> 2) & 0x003f_ffff) as usize;
    let flags = (raw & 0x3) as u32;
    if session_id == 0 {
        return None;
    }
    Some((session_id, index, flags))
}

fn allocate_session(snapshot: Arc<ProviderSnapshot>, flags: u32) -> Result<u32, u32> {
    let mut table = ENUM_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    if table.sessions.len() >= MAX_ENUM_SESSIONS {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    for _ in 0..0x00ff_ffffu32 {
        table.next_id = table.next_id.wrapping_add(1) & 0x00ff_ffff;
        if table.next_id == 0 {
            table.next_id = 1;
        }
        let id = table.next_id;
        if !table.sessions.contains_key(&id) {
            table.sessions.insert(id, EnumSession { snapshot, flags });
            return Ok(id);
        }
    }
    Err(ERROR_NOT_ENOUGH_MEMORY)
}

fn remove_session(session_id: u32) {
    let mut table = ENUM_TABLE.lock().unwrap_or_else(|e| e.into_inner());
    table.sessions.remove(&session_id);
}

fn parse_braced_guid(units: &[u16]) -> Option<[u8; 16]> {
    if units.len() != 38 {
        return None;
    }
    let mut bytes = [0u8; 16];
    let mut nibble_idx = 0usize;
    for (i, &unit) in units.iter().enumerate() {
        let expected = match i {
            0 => Some(b'{'),
            9 | 14 | 19 | 24 => Some(b'-'),
            37 => Some(b'}'),
            _ => None,
        };
        if let Some(ch) = expected {
            if unit != u16::from(ch) {
                return None;
            }
        } else {
            let digit = char::from_u32(u32::from(unit))?.to_digit(16)? as u8;
            bytes[nibble_idx / 2] = (bytes[nibble_idx / 2] << 4) | digit;
            nibble_idx += 1;
        }
    }
    bytes[..4].reverse();
    bytes[4..6].reverse();
    bytes[6..8].reverse();
    Some(bytes)
}

fn fold_wide_unit(unit: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&unit) {
        unit + 32
    } else if unit >= 0x80 {
        if let Some(ch) = char::from_u32(u32::from(unit)) {
            let mut lower = ch.to_lowercase();
            if let (Some(c0), None) = (lower.next(), lower.next()) {
                let code = c0 as u32;
                if code <= 0xffff {
                    return code as u16;
                }
            }
        }
        unit
    } else {
        unit
    }
}

fn wide_eq_ignore_case(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(&x, &y)| fold_wide_unit(x) == fold_wide_unit(y))
}

unsafe fn read_guest_bytes(src: *const u8, dst: &mut [u8]) -> Result<(), u32> {
    if src.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(src as usize, dst.len(), false) {
        return Err(ERROR_NOACCESS);
    }
    memory::read_guest_io_bytes(src, dst).map_err(|_| ERROR_NOACCESS)
}

unsafe fn write_guest_bytes(dst: *mut u8, src: &[u8]) -> Result<(), u32> {
    if dst.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(dst as usize, src.len(), true) {
        return Err(ERROR_NOACCESS);
    }
    memory::write_guest_io_bytes(dst, src).map_err(|_| ERROR_NOACCESS)
}

unsafe fn read_guest_u32(src: *const u32) -> Result<u32, u32> {
    let mut raw = [0u8; 4];
    read_guest_bytes(src.cast(), &mut raw)?;
    Ok(u32::from_le_bytes(raw))
}

unsafe fn write_guest_u32(dst: *mut u32, val: u32) -> Result<(), u32> {
    write_guest_bytes(dst.cast(), &val.to_le_bytes())
}

unsafe fn read_guest_usize(src: *const usize) -> Result<usize, u32> {
    let mut raw = [0u8; std::mem::size_of::<usize>()];
    read_guest_bytes(src.cast(), &mut raw)?;
    Ok(usize::from_le_bytes(raw))
}

unsafe fn write_guest_usize(dst: *mut usize, val: usize) -> Result<(), u32> {
    write_guest_bytes(dst.cast(), &val.to_le_bytes())
}

unsafe fn read_guest_query_name(src: LPCWSTR) -> Result<Vec<u16>, u32> {
    if src.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut out = Vec::with_capacity(32);
    for i in 0..=MAX_QUERY_NAME_CHARS {
        let mut raw = [0u8; 2];
        let byte_ptr = src.cast::<u8>().wrapping_add(i * 2);
        read_guest_bytes(byte_ptr, &mut raw)?;
        let unit = u16::from_le_bytes(raw);
        if unit == 0 {
            return Ok(out);
        }
        out.push(unit);
    }
    // More than 0x7f (127) non-NUL WCHARs before terminator.
    Err(ERROR_INVALID_PARAMETER)
}

/// Retail `helper_0x2cc74` equivalent for `REG_SZ` values: verifies exact
/// `REG_SZ` type, byte bound `<= max_bytes`, even length, and trailing NUL,
/// then returns the UTF-16 code units up to the first NUL (`wcslen`).
unsafe fn query_reg_sz_units(
    key: HANDLE,
    value_name: &str,
    max_bytes: usize,
) -> Result<Vec<u16>, u32> {
    let wname = wide_z(value_name);
    let mut ty = 0u32;
    let mut buf = vec![0u8; max_bytes];
    let mut cb = max_bytes as u32;
    let rc = RegQueryValueExW(
        key,
        wname.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb,
    );
    if matches!(rc, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Err(ERROR_NOT_FOUND);
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let len = cb as usize;
    if ty != REG_SZ || len < 2 || len > max_bytes || (len & 1) != 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let last_unit = u16::from_le_bytes([buf[len - 2], buf[len - 1]]);
    if last_unit != 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let mut units = Vec::with_capacity((len / 2).saturating_sub(1));
    for chunk in buf[..len].chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Ok(units)
}

/// Retail `helper_0x2cc74` equivalent for optional `REG_DWORD` values: absent
/// maps to `Ok(0)`, while present values must have type `REG_DWORD` and byte
/// size `<= 4`.
unsafe fn query_optional_reg_dword(key: HANDLE, value_name: &str) -> Result<u32, u32> {
    let wname = wide_z(value_name);
    let mut ty = 0u32;
    let mut buf = [0u8; 4];
    let mut cb = 4u32;
    let rc = RegQueryValueExW(
        key,
        wname.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut cb,
    );
    if matches!(rc, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(0);
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    if ty != REG_DWORD || cb > 4 {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(u32::from_le_bytes(buf))
}

unsafe fn load_provider_snapshot() -> Result<Arc<ProviderSnapshot>, u32> {
    let root_path = wide_z(PROVIDERS_SUBKEY);
    let mut raw_root: HANDLE = null_mut();
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        root_path.as_ptr(),
        0,
        KEY_READ,
        &mut raw_root,
    );
    if matches!(rc, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let root = RegKeyGuard(raw_root);

    let mut providers = Vec::new();
    let mut sub_buf = [0u16; MAX_SUBKEY_CCH];
    let mut idx = 0u32;
    loop {
        let mut cch = MAX_SUBKEY_CCH as u32;
        let enum_rc = RegEnumKeyExW(
            root.0,
            idx,
            sub_buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if enum_rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if idx >= MAX_PROVIDER_KEYS {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        idx += 1;
        if enum_rc == ERROR_MORE_DATA {
            continue;
        }
        if enum_rc != ERROR_SUCCESS {
            return Err(enum_rc);
        }
        let sub_len = cch as usize;
        if sub_len >= MAX_SUBKEY_CCH {
            continue;
        }
        sub_buf[sub_len] = 0;
        let Some(guid) = parse_braced_guid(&sub_buf[..sub_len]) else {
            continue;
        };

        let mut raw_sub: HANDLE = null_mut();
        if RegOpenKeyExW(root.0, sub_buf.as_ptr(), 0, KEY_READ, &mut raw_sub) != ERROR_SUCCESS {
            continue;
        }
        let sub = RegKeyGuard(raw_sub);

        let Ok(name_units) = query_reg_sz_units(sub.0, VALUE_NAME, MAX_NAME_REG_BYTES) else {
            continue;
        };
        let Ok(connected) = query_optional_reg_dword(sub.0, VALUE_CONNECTED) else {
            continue;
        };
        let flags = if connected != 0 {
            FLAG_PROVIDER_BASE | FLAG_PROVIDER_CONNECTED
        } else {
            FLAG_PROVIDER_BASE
        };
        providers.push(ProviderRecord {
            guid,
            name_units,
            flags,
            is_default: false,
        });
    }

    if !providers.is_empty() {
        let default_guid =
            query_reg_sz_units(root.0, VALUE_DEFAULT_PROVIDER, MAX_DEFAULT_REG_BYTES)
                .ok()
                .and_then(|units| parse_braced_guid(&units));
        let chosen = if let Some(target_guid) = default_guid {
            let mut exact = None;
            let mut last_connected = None;
            for (i, rec) in providers.iter().enumerate() {
                if (rec.flags & FLAG_PROVIDER_CONNECTED) != 0 {
                    last_connected = Some(i);
                    if rec.guid == target_guid {
                        exact = Some(i);
                        break;
                    }
                }
            }
            exact.or(last_connected).unwrap_or(0)
        } else {
            0
        };
        providers[chosen].is_default = true;
    }

    Ok(Arc::new(ProviderSnapshot { providers }))
}

unsafe fn write_provider_info(
    rec: &ProviderRecord,
    p_buffer: *mut u8,
    pcb_buffer: *mut u32,
    cap: u32,
) -> u32 {
    let needed = rec.info_size();
    if needed > cap {
        if let Err(err) = write_guest_u32(pcb_buffer, needed) {
            return err;
        }
        return ERROR_INSUFFICIENT_BUFFER;
    }
    let buf = p_buffer as usize;
    let size = pcb_buffer as usize;
    if buf < size.saturating_add(4) && size < buf.saturating_add(needed as usize) {
        return ERROR_INVALID_PARAMETER;
    }
    let payload = rec.serialize_into_guest_payload(buf);
    if let Err(err) = write_guest_bytes(p_buffer, &payload) {
        return err;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn EnumerateIdentityProviders(
    p_enum_context: *mut usize,
    flags: u32,
    p_provider_guid: *mut GUID,
) -> u32 {
    if p_enum_context.is_null() || p_provider_guid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if (flags & !VALID_ENUM_FLAGS_MASK) != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let ctx = p_enum_context as usize;
    let guid = p_provider_guid as usize;
    if ctx < guid.saturating_add(16) && guid < ctx.saturating_add(8) {
        return ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(p_enum_context as usize, std::mem::size_of::<usize>(), true)
        || !memory::guest_io_accessible(p_provider_guid as usize, 16, true)
    {
        return ERROR_NOACCESS;
    }
    let cur_ctx = match read_guest_usize(p_enum_context) {
        Ok(v) => v,
        Err(err) => return err,
    };

    if cur_ctx == 0 {
        let snapshot = match load_provider_snapshot() {
            Ok(s) => s,
            Err(ERROR_NOT_SUPPORTED) => return ERROR_NO_MORE_ITEMS,
            Err(err) => return err,
        };
        let Some(first_idx) = snapshot
            .providers
            .iter()
            .position(|rec| (rec.flags & flags) == flags)
        else {
            return ERROR_NO_MORE_ITEMS;
        };
        let guid = snapshot.providers[first_idx].guid;
        let session_id = match allocate_session(snapshot, flags) {
            Ok(id) => id,
            Err(err) => return err,
        };
        let next_ctx = encode_enum_context(session_id, first_idx, flags);
        if let Err(err) = write_guest_bytes(p_provider_guid.cast(), &guid) {
            remove_session(session_id);
            return err;
        }
        if let Err(err) = write_guest_usize(p_enum_context, next_ctx) {
            remove_session(session_id);
            return err;
        }
        return ERROR_SUCCESS;
    }

    let Some((session_id, cur_idx, saved_flags)) = decode_enum_context(cur_ctx) else {
        return ERROR_INVALID_PARAMETER;
    };
    if saved_flags != flags {
        return ERROR_INVALID_PARAMETER;
    }

    let snapshot = {
        let table = ENUM_TABLE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = table.sessions.get(&session_id) else {
            return ERROR_INVALID_PARAMETER;
        };
        if session.flags != flags || cur_idx >= session.snapshot.providers.len() {
            return ERROR_INVALID_PARAMETER;
        }
        Arc::clone(&session.snapshot)
    };

    let Some(rel_idx) = snapshot.providers[cur_idx + 1..]
        .iter()
        .position(|rec| (rec.flags & flags) == flags)
    else {
        return ERROR_NO_MORE_ITEMS;
    };
    let next_idx = cur_idx + 1 + rel_idx;
    let next_ctx = encode_enum_context(session_id, next_idx, flags);
    if let Err(err) = write_guest_bytes(p_provider_guid.cast(), &snapshot.providers[next_idx].guid)
    {
        return err;
    }
    if let Err(err) = write_guest_usize(p_enum_context, next_ctx) {
        return err;
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ReleaseIdentityProviderEnumContext(enum_context: usize) {
    if let Some((session_id, _, _)) = decode_enum_context(enum_context) {
        remove_session(session_id);
    }
}

pub unsafe extern "win64" fn GetDefaultIdentityProvider(p_provider_guid: *mut GUID) -> u32 {
    if p_provider_guid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(p_provider_guid as usize, 16, true) {
        return ERROR_NOACCESS;
    }
    let snapshot = match load_provider_snapshot() {
        Ok(s) => s,
        Err(err) => return err,
    };
    let Some(rec) = snapshot.providers.iter().find(|rec| rec.is_default) else {
        return ERROR_NOT_FOUND;
    };
    match write_guest_bytes(p_provider_guid.cast(), &rec.guid) {
        Ok(()) => ERROR_SUCCESS,
        Err(err) => err,
    }
}

pub unsafe extern "win64" fn GetIdentityProviderInfoByGUID(
    p_provider_guid: *const GUID,
    p_buffer: *mut u8,
    pcb_buffer: *mut u32,
) -> u32 {
    if pcb_buffer.is_null() || p_provider_guid.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = match read_guest_u32(pcb_buffer) {
        Ok(v) => v,
        Err(err) => return err,
    };
    if p_buffer.is_null() && cap != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let mut target_guid = [0u8; 16];
    if let Err(err) = read_guest_bytes(p_provider_guid.cast(), &mut target_guid) {
        return err;
    }
    let snapshot = match load_provider_snapshot() {
        Ok(s) => s,
        Err(err) => return err,
    };
    let Some(rec) = snapshot
        .providers
        .iter()
        .find(|rec| rec.guid == target_guid)
    else {
        return ERROR_NO_MATCH;
    };
    write_provider_info(rec, p_buffer, pcb_buffer, cap)
}

pub unsafe extern "win64" fn GetIdentityProviderInfoByName(
    pwsz_name: LPCWSTR,
    p_buffer: *mut u8,
    pcb_buffer: *mut u32,
) -> u32 {
    if pcb_buffer.is_null() || pwsz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let query_units = match read_guest_query_name(pwsz_name) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let cap = match read_guest_u32(pcb_buffer) {
        Ok(v) => v,
        Err(err) => return err,
    };
    if p_buffer.is_null() && cap != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let snapshot = match load_provider_snapshot() {
        Ok(s) => s,
        Err(err) => return err,
    };
    let Some(rec) = snapshot
        .providers
        .iter()
        .find(|rec| wide_eq_ignore_case(&rec.name_units, &query_units))
    else {
        return ERROR_NO_MATCH;
    };
    write_provider_info(rec, p_buffer, pcb_buffer, cap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegSetValueExW};
    use std::ptr::null;

    const KEY_ALL_ACCESS: u32 = 0x000f_003f;

    const GUID1_STR: &str = "{11111111-2222-3333-4444-555555555555}";
    const GUID2_STR: &str = "{22222222-3333-4444-5555-666666666666}";
    const GUID3_STR: &str = "{33333333-4444-5555-6666-777777777777}";
    const GUID_MISSING_STR: &str = "{99999999-aaaa-bbbb-cccc-dddddddddddd}";
    const ZERO_GUID: GUID = GUID {
        data1: 0,
        data2: 0,
        data3: 0,
        data4: [0; 8],
    };

    static REG_TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(Mutex::default);

    struct CleanIdentityStore;

    impl CleanIdentityStore {
        fn enter() -> (std::sync::MutexGuard<'static, ()>, Self) {
            let guard = REG_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            assert!(matches!(
                unsafe { load_provider_snapshot() },
                Err(ERROR_NOT_SUPPORTED)
            ));
            (guard, Self)
        }

        fn wipe() {
            unsafe {
                let w = wide_z(PROVIDERS_SUBKEY);
                let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, w.as_ptr());
            }
        }
    }

    impl Drop for CleanIdentityStore {
        fn drop(&mut self) {
            Self::wipe();
        }
    }

    unsafe fn create_providers_root() -> RegKeyGuard {
        let w = wide_z(PROVIDERS_SUBKEY);
        let mut h: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h,
                null_mut(),
            ),
            ERROR_SUCCESS
        );
        RegKeyGuard(h)
    }

    unsafe fn set_reg_sz(key: HANDLE, name: &str, value: &str) {
        let wn = wide_z(name);
        let wv = wide_z(value);
        let bytes: Vec<u8> = wv.iter().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(
            RegSetValueExW(
                key,
                wn.as_ptr(),
                0,
                REG_SZ,
                bytes.as_ptr(),
                bytes.len() as u32
            ),
            ERROR_SUCCESS
        );
    }

    unsafe fn set_reg_dword(key: HANDLE, name: &str, value: u32) {
        let wn = wide_z(name);
        let bytes = value.to_le_bytes();
        assert_eq!(
            RegSetValueExW(key, wn.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
            ERROR_SUCCESS
        );
    }

    unsafe fn add_provider(root: HANDLE, guid_str: &str, name: &str, connected: Option<u32>) {
        let wg = wide_z(guid_str);
        let mut h: HANDLE = null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                wg.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h,
                null_mut(),
            ),
            ERROR_SUCCESS
        );
        let sub = RegKeyGuard(h);
        set_reg_sz(sub.0, VALUE_NAME, name);
        if let Some(c) = connected {
            set_reg_dword(sub.0, VALUE_CONNECTED, c);
        }
    }

    fn guid_from_str(s: &str) -> GUID {
        let units: Vec<u16> = s.encode_utf16().collect();
        let bytes = parse_braced_guid(&units).expect("valid test GUID");
        GUID {
            data1: u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            data2: u16::from_le_bytes(bytes[4..6].try_into().unwrap()),
            data3: u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
            data4: bytes[8..16].try_into().unwrap(),
        }
    }

    fn guid_bytes(g: &GUID) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&g.data1.to_le_bytes());
        out[4..6].copy_from_slice(&g.data2.to_le_bytes());
        out[6..8].copy_from_slice(&g.data3.to_le_bytes());
        out[8..16].copy_from_slice(&g.data4);
        out
    }

    #[test]
    fn missing_and_empty_registry_root_contracts() {
        let (_lock, _clean) = CleanIdentityStore::enter();
        unsafe {
            let mut guid = ZERO_GUID;
            let g1 = guid_from_str(GUID1_STR);
            let mut cb = 0u32;
            let mut ctx = 0usize;
            let wname = wide_z("Alpha");

            assert_eq!(GetDefaultIdentityProvider(&mut guid), ERROR_NOT_SUPPORTED);
            assert_eq!(
                GetIdentityProviderInfoByGUID(&g1, null_mut(), &mut cb),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                GetIdentityProviderInfoByName(wname.as_ptr(), null_mut(), &mut cb),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                EnumerateIdentityProviders(&mut ctx, 0, &mut guid),
                ERROR_NO_MORE_ITEMS
            );
            assert_eq!(ctx, 0);

            // Empty root + malformed subkeys (non-GUID, missing Name, wrong Connected type).
            let root = create_providers_root();
            let bad_name = wide_z("NotAGuid");
            let mut h_bad: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    root.0,
                    bad_name.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_bad,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let _bad_guard = RegKeyGuard(h_bad);

            let missing_name_guid = wide_z(GUID1_STR);
            let mut h_mn: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    root.0,
                    missing_name_guid.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_mn,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let _mn_guard = RegKeyGuard(h_mn);

            let bad_conn_guid = wide_z(GUID2_STR);
            let mut h_bc: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    root.0,
                    bad_conn_guid.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_bc,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let bc_guard = RegKeyGuard(h_bc);
            set_reg_sz(bc_guard.0, VALUE_NAME, "Broken");
            set_reg_sz(bc_guard.0, VALUE_CONNECTED, "not-a-dword");

            assert_eq!(GetDefaultIdentityProvider(&mut guid), ERROR_NOT_FOUND);
            assert_eq!(
                GetIdentityProviderInfoByGUID(&g1, null_mut(), &mut cb),
                ERROR_NO_MATCH
            );
            assert_eq!(
                GetIdentityProviderInfoByName(wname.as_ptr(), null_mut(), &mut cb),
                ERROR_NO_MATCH
            );
            assert_eq!(
                EnumerateIdentityProviders(&mut ctx, 0, &mut guid),
                ERROR_NO_MORE_ITEMS
            );
            assert_eq!(ctx, 0);
        }
    }

    #[test]
    fn enumerate_flags_snapshot_isolation_and_release_lifetime() {
        let (_lock, _clean) = CleanIdentityStore::enter();
        unsafe {
            let root = create_providers_root();
            add_provider(root.0, GUID1_STR, "Alpha", None);
            add_provider(root.0, GUID2_STR, "Beta", Some(1));
            add_provider(root.0, GUID3_STR, "Gamma", Some(0));

            let g1 = guid_bytes(&guid_from_str(GUID1_STR));
            let g2 = guid_bytes(&guid_from_str(GUID2_STR));
            let g3 = guid_bytes(&guid_from_str(GUID3_STR));

            // flags = 0 enumerates all 3 providers; snapshot stays stable across deletion.
            let mut ctx = 0usize;
            let mut out = ZERO_GUID;
            assert_eq!(
                EnumerateIdentityProviders(&mut ctx, 0, &mut out),
                ERROR_SUCCESS
            );
            assert_ne!(ctx, 0);
            assert_eq!(guid_bytes(&out), g1);
            let first_ctx = ctx;

            // Mutate registry mid-enumeration: live snapshot must continue cleanly.
            let wg2 = wide_z(GUID2_STR);
            assert_eq!(RegDeleteTreeW(root.0, wg2.as_ptr()), ERROR_SUCCESS);

            // Changing flags mid-enumeration fails with ERROR_INVALID_PARAMETER without breaking ctx.
            assert_eq!(
                EnumerateIdentityProviders(&mut ctx, 1, &mut out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(ctx, first_ctx);

            assert_eq!(
                EnumerateIdentityProviders(&mut ctx, 0, &mut out),
                ERROR_SUCCESS
            );
            assert_ne!(ctx, first_ctx);
            assert_eq!(guid_bytes(&out), g2);

            assert_eq!(
                EnumerateIdentityProviders(&mut ctx, 0, &mut out),
                ERROR_SUCCESS
            );
            assert_eq!(guid_bytes(&out), g3);
            let last_ctx = ctx;

            assert_eq!(
                EnumerateIdentityProviders(&mut ctx, 0, &mut out),
                ERROR_NO_MORE_ITEMS
            );
            assert_eq!(ctx, last_ctx);
            assert_eq!(
                EnumerateIdentityProviders(&mut ctx, 0, &mut out),
                ERROR_NO_MORE_ITEMS
            );

            // Release frees the session; subsequent calls with old context fail cleanly.
            ReleaseIdentityProviderEnumContext(ctx);
            ReleaseIdentityProviderEnumContext(ctx);
            ReleaseIdentityProviderEnumContext(0);
            ReleaseIdentityProviderEnumContext(3);
            ReleaseIdentityProviderEnumContext(0x1234_5678);
            assert_eq!(
                EnumerateIdentityProviders(&mut ctx, 0, &mut out),
                ERROR_INVALID_PARAMETER
            );

            // Re-add P2 and verify connected filtering (flags = 1, 2, 3, and invalid 4).
            add_provider(root.0, GUID2_STR, "Beta", Some(1));
            for filter in [1u32, 3u32] {
                let mut fctx = 0usize;
                assert_eq!(
                    EnumerateIdentityProviders(&mut fctx, filter, &mut out),
                    ERROR_SUCCESS
                );
                assert_eq!(guid_bytes(&out), g2);
                assert_eq!(
                    EnumerateIdentityProviders(&mut fctx, filter, &mut out),
                    ERROR_NO_MORE_ITEMS
                );
                ReleaseIdentityProviderEnumContext(fctx);
            }
            let mut f2_ctx = 0usize;
            let mut seen = Vec::new();
            while EnumerateIdentityProviders(&mut f2_ctx, 2, &mut out) == ERROR_SUCCESS {
                seen.push(guid_bytes(&out));
            }
            ReleaseIdentityProviderEnumContext(f2_ctx);
            assert_eq!(seen, vec![g1, g2, g3]);

            let mut bad_ctx = 0usize;
            assert_eq!(
                EnumerateIdentityProviders(&mut bad_ctx, 4, &mut out),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn default_provider_selection_matches_retail_rules() {
        let (_lock, _clean) = CleanIdentityStore::enter();
        unsafe {
            let root = create_providers_root();
            add_provider(root.0, GUID1_STR, "Alpha", Some(0));
            add_provider(root.0, GUID2_STR, "Beta", Some(1));
            add_provider(root.0, GUID3_STR, "Gamma", Some(1));

            let g1 = guid_bytes(&guid_from_str(GUID1_STR));
            let g2 = guid_bytes(&guid_from_str(GUID2_STR));
            let g3 = guid_bytes(&guid_from_str(GUID3_STR));
            let mut out = ZERO_GUID;

            // 1. DefaultProvider absent -> head (P1) even though P2/P3 are connected.
            assert_eq!(GetDefaultIdentityProvider(&mut out), ERROR_SUCCESS);
            assert_eq!(guid_bytes(&out), g1);

            // 2. DefaultProvider malformed -> head (P1).
            set_reg_sz(root.0, VALUE_DEFAULT_PROVIDER, "not-a-guid");
            assert_eq!(GetDefaultIdentityProvider(&mut out), ERROR_SUCCESS);
            assert_eq!(guid_bytes(&out), g1);

            // 3. DefaultProvider points to unconnected P1 -> last connected (P3).
            set_reg_sz(root.0, VALUE_DEFAULT_PROVIDER, GUID1_STR);
            assert_eq!(GetDefaultIdentityProvider(&mut out), ERROR_SUCCESS);
            assert_eq!(guid_bytes(&out), g3);

            // 4. DefaultProvider points to connected P2 -> exact match (P2).
            set_reg_sz(root.0, VALUE_DEFAULT_PROVIDER, GUID2_STR);
            assert_eq!(GetDefaultIdentityProvider(&mut out), ERROR_SUCCESS);
            assert_eq!(guid_bytes(&out), g2);

            // 5. DefaultProvider valid GUID with no connected providers -> fallback to head (P1).
            add_provider(root.0, GUID2_STR, "Beta", Some(0));
            add_provider(root.0, GUID3_STR, "Gamma", Some(0));
            set_reg_sz(root.0, VALUE_DEFAULT_PROVIDER, GUID_MISSING_STR);
            assert_eq!(GetDefaultIdentityProvider(&mut out), ERROR_SUCCESS);
            assert_eq!(guid_bytes(&out), g1);

            let wdef = wide_z(VALUE_DEFAULT_PROVIDER);
            assert_eq!(RegDeleteValueW(root.0, wdef.as_ptr()), ERROR_SUCCESS);
        }
    }

    #[test]
    fn info_lookup_layout_unaligned_and_validation() {
        let (_lock, _clean) = CleanIdentityStore::enter();
        unsafe {
            let root = create_providers_root();
            add_provider(root.0, GUID1_STR, "MSA", None);
            add_provider(root.0, GUID2_STR, "WorkAccount", Some(5));

            let g1 = guid_from_str(GUID1_STR);
            let g2 = guid_from_str(GUID2_STR);
            let g_missing = guid_from_str(GUID_MISSING_STR);

            // Sizing probe with NULL buffer and *pcb == 0.
            // "WorkAccount" = 11 chars -> 0x28 + 12*2 = 64 (0x40), already 8-byte aligned.
            let mut cb = 0u32;
            assert_eq!(
                GetIdentityProviderInfoByGUID(&g2, null_mut(), &mut cb),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(cb, 0x40);

            // Query into an unaligned (+1) buffer via case-insensitive name lookup.
            let mut raw = vec![0xCCu8; cb as usize + 16];
            let unaligned = raw.as_mut_ptr().add(1);
            let mut cap = cb + 8;
            let qname = wide_z("wOrKaCcOuNt");
            assert_eq!(
                GetIdentityProviderInfoByName(qname.as_ptr(), unaligned, &mut cap),
                ERROR_SUCCESS
            );
            // Successful copy leaves *pcbBuffer unchanged (matching retail).
            assert_eq!(cap, cb + 8);
            assert_eq!(u32::from_le_bytes(raw[1..5].try_into().unwrap()), 0x28);
            assert_eq!(u32::from_le_bytes(raw[5..9].try_into().unwrap()), 0);
            let name_ptr = usize::from_le_bytes(raw[9..17].try_into().unwrap());
            assert_eq!(name_ptr, unaligned as usize + 0x28);
            assert_eq!(&raw[17..33], &guid_bytes(&g2));
            assert_eq!(u32::from_le_bytes(raw[33..37].try_into().unwrap()), 3);
            assert_eq!(u32::from_le_bytes(raw[37..41].try_into().unwrap()), 0);
            let expected_name: Vec<u8> = wide_z("WorkAccount")
                .into_iter()
                .flat_map(|u| u.to_le_bytes())
                .collect();
            assert_eq!(&raw[41..41 + expected_name.len()], expected_name.as_slice());

            // "MSA" = 3 chars -> 0x28 + 4*2 = 0x30; Connected absent -> dwFlags == 2.
            let mut cb1 = 0u32;
            assert_eq!(
                GetIdentityProviderInfoByGUID(&g1, null_mut(), &mut cb1),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(cb1, 0x30);
            let mut buf1 = vec![0u8; cb1 as usize];
            assert_eq!(
                GetIdentityProviderInfoByGUID(&g1, buf1.as_mut_ptr(), &mut cb1),
                ERROR_SUCCESS
            );
            assert_eq!(u32::from_le_bytes(buf1[0x20..0x24].try_into().unwrap()), 2);

            // Misses return ERROR_NO_MATCH (1169).
            let mut miss_cb = 64u32;
            assert_eq!(
                GetIdentityProviderInfoByGUID(&g_missing, buf1.as_mut_ptr(), &mut miss_cb),
                ERROR_NO_MATCH
            );
            let max_ok_name = wide_z(&"a".repeat(127));
            assert_eq!(
                GetIdentityProviderInfoByName(max_ok_name.as_ptr(), null_mut(), &mut cb),
                ERROR_INVALID_PARAMETER
            );
            let mut zero_cb = 0u32;
            assert_eq!(
                GetIdentityProviderInfoByName(max_ok_name.as_ptr(), null_mut(), &mut zero_cb),
                ERROR_NO_MATCH
            );
            let too_long = wide_z(&"a".repeat(128));
            assert_eq!(
                GetIdentityProviderInfoByName(too_long.as_ptr(), null_mut(), &mut zero_cb),
                ERROR_INVALID_PARAMETER
            );

            // NULL and unmapped pointer validation.
            assert_eq!(
                GetDefaultIdentityProvider(null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetDefaultIdentityProvider(0x1000usize as *mut GUID),
                ERROR_NOACCESS
            );
            assert_eq!(
                GetIdentityProviderInfoByGUID(null(), null_mut(), &mut zero_cb),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetIdentityProviderInfoByGUID(&g1, null_mut(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetIdentityProviderInfoByName(null(), null_mut(), &mut zero_cb),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                GetIdentityProviderInfoByName(0x1000usize as LPCWSTR, null_mut(), &mut zero_cb),
                ERROR_NOACCESS
            );
        }
    }
}
