// Ported from Wine 11.23 dlls/mprapi/ (LGPL-2.1-or-later)
//! `mprapi.dll`: Windows Routing and Remote Access (RRAS) administration and
//! configuration API, including POSIX `getifaddrs()`-backed interface GUID <->
//! friendly-name translation, `MprInfo*` header manipulation, and RRAS service
//! queries.

use std::collections::HashMap;
use std::ffi::{c_void, CStr};
use std::sync::{Mutex, OnceLock};

use crate::strings::{read_wide_z, read_wide_z_opt, write_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{err::*, BOOL, DWORD, FALSE, HANDLE, LPCWSTR, LPVOID, LPWSTR};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & structs (mprapi.h / rtinfo.h)
// ---------------------------------------------------------------------------

const ERROR_BAD_NETPATH: DWORD = 53;
const ERROR_UNKNOWN: DWORD = 600;
const MPR_CONFIG_HANDLE_BASE: usize = 0x4D50_5200;
const RTR_INFO_BLOCK_VERSION: DWORD = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct RtrTocEntry {
    info_type: DWORD,
    info_size: DWORD,
    count: DWORD,
    offset: DWORD,
}
const _: () = assert!(std::mem::size_of::<RtrTocEntry>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct RtrInfoBlockHeader {
    version: DWORD,
    size: DWORD,
    toc_entries_count: DWORD,
}
const _: () = assert!(std::mem::size_of::<RtrInfoBlockHeader>() == 12);

// ---------------------------------------------------------------------------
// Internal config server handle table & host interface enumeration
// ---------------------------------------------------------------------------

struct MprConfigServer {
    _server_name: String,
    custom_names: HashMap<String, String>, // guid (uppercase) -> friendly
}

struct MprState {
    next_handle: usize,
    configs: HashMap<usize, MprConfigServer>,
}

fn mpr_state() -> &'static Mutex<MprState> {
    static STATE: OnceLock<Mutex<MprState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(MprState {
            next_handle: MPR_CONFIG_HANDLE_BASE + 1,
            configs: HashMap::new(),
        })
    })
}

fn local_computer_name() -> String {
    let cfg = crate::config::app_config().computer_name;
    if !cfg.is_empty() {
        return cfg;
    }
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) };
    if rc == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let raw = String::from_utf8_lossy(&buf[..end]);
        let short = raw.split('.').next().unwrap_or(&raw);
        if !short.is_empty() {
            return short.to_ascii_uppercase();
        }
    }
    "WORKSTATION".to_string()
}

fn is_local_server(name: Option<&str>) -> bool {
    let Some(s) = name else {
        return true;
    };
    let trimmed = s.trim_start_matches('\\');
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("localhost")
        || trimmed == "."
        || trimmed == "127.0.0.1"
        || trimmed.eq_ignore_ascii_case(&local_computer_name())
}

/// Deterministic `{XXXXXXXX-XXXX-4XXX-8XXX-XXXXXXXXXXXX}` GUID derived from a
/// POSIX interface name so GUID <-> friendly name lookups are stable across calls.
fn deterministic_iface_guid(name: &str) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x1000_0000_01b3_5679;
    for &b in name.as_bytes() {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 = h2.wrapping_mul(31).wrapping_add(b as u64 ^ 0xA5);
    }
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&h1.to_le_bytes());
    bytes[8..].copy_from_slice(&h2.to_le_bytes());
    bytes[7] = (bytes[7] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    let d1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let d2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let d3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    format!(
        "{{{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

/// Returns `(guid_name, friendly_name)` pairs for every live host network interface.
fn host_interface_pairs() -> Vec<(String, String)> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    let rc = unsafe { libc::getifaddrs(&mut head) };
    if rc != 0 || head.is_null() {
        return vec![(deterministic_iface_guid("lo0"), "lo0".to_string())];
    }
    let mut names: Vec<String> = Vec::new();
    let mut cur = head;
    while !cur.is_null() {
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() {
                let n = CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned();
                if !n.is_empty() && !names.iter().any(|x| x == &n) {
                    names.push(n);
                }
            }
            cur = ifa.ifa_next;
        }
    }
    unsafe { libc::freeifaddrs(head) };
    if names.is_empty() {
        names.push("lo0".to_string());
    }
    names
        .into_iter()
        .map(|n| (deterministic_iface_guid(&n), n))
        .collect()
}

unsafe fn write_wide_bytes_checked(dst: LPWSTR, buf_bytes: DWORD, text: &str) -> DWORD {
    let needed_units = text.encode_utf16().count() + 1;
    let needed_bytes = needed_units * 2;
    if dst.is_null() || (buf_bytes as usize) < needed_bytes {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    write_wide_z(dst, needed_units, text);
    ERROR_SUCCESS
}

fn error_description(code: DWORD) -> Option<&'static str> {
    match code {
        ERROR_SUCCESS => Some("The operation completed successfully."),
        ERROR_ACCESS_DENIED => Some("Access is denied."),
        ERROR_INVALID_HANDLE => Some("The handle is invalid."),
        ERROR_NOT_ENOUGH_MEMORY | ERROR_OUTOFMEMORY => Some("Not enough memory resources are available."),
        ERROR_NOT_SUPPORTED => Some("The request is not supported."),
        ERROR_BAD_NETPATH => Some("The network path was not found."),
        ERROR_INVALID_PARAMETER => Some("The parameter is incorrect."),
        ERROR_INSUFFICIENT_BUFFER => Some("The data area passed to a system call is too small."),
        ERROR_NO_MORE_ITEMS => Some("No more data is available."),
        ERROR_NOT_FOUND => Some("Element not found."),
        ERROR_UNKNOWN => Some("An operation is pending."),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Core MPRAPI exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MprAdminGetErrorString(
    mprerror: DWORD,
    localstr: *mut LPWSTR,
) -> DWORD {
    if localstr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(localstr, std::ptr::null_mut());
    let Some(msg) = error_description(mprerror) else {
        return ERROR_MR_MID_NOT_FOUND;
    };
    let units: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
    let mem = crate::heap::alloc(units.len() * 2, false) as LPWSTR;
    if mem.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), u);
    }
    std::ptr::write_unaligned(localstr, mem);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MprAdminIsServiceRunning(_server: LPWSTR) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn MprConfigServerConnect(
    server_name: LPWSTR,
    hmprconfig: *mut HANDLE,
) -> DWORD {
    if hmprconfig.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(hmprconfig, std::ptr::null_mut());
    let name_opt = read_wide_z_opt(server_name, DEFAULT_MAX_STR_LEN);
    if !is_local_server(name_opt.as_deref()) {
        return ERROR_BAD_NETPATH;
    }
    let mut state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
    let h = state.next_handle;
    state.next_handle = state.next_handle.wrapping_add(1);
    state.configs.insert(
        h,
        MprConfigServer {
            _server_name: name_opt.unwrap_or_else(local_computer_name),
            custom_names: HashMap::new(),
        },
    );
    std::ptr::write_unaligned(hmprconfig, h as HANDLE);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MprConfigServerDisconnect(hmprconfig: HANDLE) {
    if hmprconfig.is_null() {
        return;
    }
    let mut state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
    state.configs.remove(&(hmprconfig as usize));
}

pub unsafe extern "win64" fn MprConfigBufferFree(buffer: LPVOID) -> DWORD {
    if !buffer.is_null() {
        crate::heap::free(buffer);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MprAdminBufferFree(buffer: LPVOID) -> DWORD {
    MprConfigBufferFree(buffer)
}

pub unsafe extern "win64" fn MprAdminMIBBufferFree(buffer: LPVOID) -> DWORD {
    MprConfigBufferFree(buffer)
}

pub unsafe extern "win64" fn RasAdminBufferFree(buffer: LPVOID) -> DWORD {
    MprConfigBufferFree(buffer)
}

/// `MprConfigGetFriendlyName`: resolves an interface GUID name (`{...}`) to its
/// friendly interface name (e.g. `en0`, `lo0`). `buffer_size` is in bytes.
pub unsafe extern "win64" fn MprConfigGetFriendlyName(
    hmprconfig: HANDLE,
    guid_name: LPWSTR,
    buffer: LPWSTR,
    buffer_size: DWORD,
) -> DWORD {
    if hmprconfig.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if guid_name.is_null() || buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let target = read_wide_z(guid_name, DEFAULT_MAX_STR_LEN);
    if target.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let custom = {
        let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(cfg) = state.configs.get(&(hmprconfig as usize)) else {
            return ERROR_INVALID_HANDLE;
        };
        cfg.custom_names
            .iter()
            .find(|(g, _)| g.eq_ignore_ascii_case(&target))
            .map(|(_, f)| f.clone())
    };
    if let Some(friendly) = custom {
        return write_wide_bytes_checked(buffer, buffer_size, &friendly);
    }
    for (guid, friendly) in host_interface_pairs() {
        if guid.eq_ignore_ascii_case(&target) {
            return write_wide_bytes_checked(buffer, buffer_size, &friendly);
        }
    }
    ERROR_NOT_FOUND
}

/// `MprConfigGetGuidName`: resolves a friendly interface name to its `{...}`
/// GUID string. `buffer_size` is in bytes.
pub unsafe extern "win64" fn MprConfigGetGuidName(
    hmprconfig: HANDLE,
    friendly_name: LPWSTR,
    buffer: LPWSTR,
    buffer_size: DWORD,
) -> DWORD {
    if hmprconfig.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if friendly_name.is_null() || buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let target = read_wide_z(friendly_name, DEFAULT_MAX_STR_LEN);
    if target.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let custom = {
        let state = mpr_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(cfg) = state.configs.get(&(hmprconfig as usize)) else {
            return ERROR_INVALID_HANDLE;
        };
        cfg.custom_names
            .iter()
            .find(|(_, f)| f.eq_ignore_ascii_case(&target))
            .map(|(g, _)| g.clone())
    };
    if let Some(guid) = custom {
        return write_wide_bytes_checked(buffer, buffer_size, &guid);
    }
    for (guid, friendly) in host_interface_pairs() {
        if friendly.eq_ignore_ascii_case(&target) {
            return write_wide_bytes_checked(buffer, buffer_size, &guid);
        }
    }
    ERROR_NOT_FOUND
}

/// `CompressPhoneNumber`: strips non-dialable formatting characters (spaces,
/// parentheses, hyphens) from a phone number string.
pub unsafe extern "win64" fn CompressPhoneNumber(
    uncompressed: LPWSTR,
    compressed: LPWSTR,
) -> DWORD {
    if uncompressed.is_null() || compressed.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let raw = read_wide_z(uncompressed, DEFAULT_MAX_STR_LEN);
    let cleaned: String = raw
        .chars()
        .filter(|&c| !matches!(c, ' ' | '\t' | '-' | '(' | ')' | '.'))
        .collect();
    write_wide_z(compressed, cleaned.encode_utf16().count() + 1, &cleaned);
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// MprInfo* router information block helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MprInfoCreate(version: DWORD, new_header: *mut LPVOID) -> DWORD {
    if new_header.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(new_header, std::ptr::null_mut());
    if version != RTR_INFO_BLOCK_VERSION {
        return ERROR_INVALID_PARAMETER;
    }
    let sz = std::mem::size_of::<RtrInfoBlockHeader>();
    let raw = crate::heap::alloc(sz, true) as *mut u8;
    if raw.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let hdr = RtrInfoBlockHeader {
        version,
        size: sz as DWORD,
        toc_entries_count: 0,
    };
    std::ptr::write_unaligned(raw as *mut RtrInfoBlockHeader, hdr);
    std::ptr::write_unaligned(new_header, raw as LPVOID);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MprInfoDelete(header: LPVOID) -> DWORD {
    if header.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    crate::heap::free(header);
    ERROR_SUCCESS
}

const MAX_RTR_INFO_SIZE: usize = 64 * 1024 * 1024;

fn validate_rtr_header(hdr: &RtrInfoBlockHeader) -> Result<(usize, usize), DWORD> {
    let hdr_sz = std::mem::size_of::<RtrInfoBlockHeader>();
    let toc_sz = std::mem::size_of::<RtrTocEntry>();
    let total_sz = hdr.size as usize;
    if total_sz < hdr_sz || total_sz > MAX_RTR_INFO_SIZE {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let count = hdr.toc_entries_count as usize;
    let max_tocs = (total_sz - hdr_sz) / toc_sz;
    if count > max_tocs {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok((total_sz, count))
}

fn validate_rtr_toc_span(toc: &RtrTocEntry, total_sz: usize) -> Result<(usize, usize), DWORD> {
    let off = toc.offset as usize;
    let blen = (toc.info_size as usize)
        .checked_mul(toc.count as usize)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let end = off.checked_add(blen).ok_or(ERROR_INVALID_PARAMETER)?;
    if off > total_sz || end > total_sz {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok((off, blen))
}

fn align8_checked(len: usize) -> Option<usize> {
    len.checked_add(7).map(|n| n & !7)
}

pub unsafe extern "win64" fn MprInfoDuplicate(
    header: LPVOID,
    new_header: *mut LPVOID,
) -> DWORD {
    if header.is_null() || new_header.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(new_header, std::ptr::null_mut());
    let hdr = std::ptr::read_unaligned(header as *const RtrInfoBlockHeader);
    let Ok((sz, _)) = validate_rtr_header(&hdr) else {
        return ERROR_INVALID_PARAMETER;
    };
    let copy = crate::heap::alloc(sz, false) as *mut u8;
    if copy.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::copy_nonoverlapping(header as *const u8, copy, sz);
    std::ptr::write_unaligned(new_header, copy as LPVOID);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MprInfoRemoveAll(
    header: LPVOID,
    new_header: *mut LPVOID,
) -> DWORD {
    if header.is_null() || new_header.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let hdr = std::ptr::read_unaligned(header as *const RtrInfoBlockHeader);
    MprInfoCreate(hdr.version, new_header)
}

pub unsafe extern "win64" fn MprInfoBlockQuerySize(header: LPVOID) -> DWORD {
    if header.is_null() {
        return 0;
    }
    let hdr = std::ptr::read_unaligned(header as *const RtrInfoBlockHeader);
    hdr.size
}

pub unsafe extern "win64" fn MprInfoBlockFind(
    header: LPVOID,
    info_type: DWORD,
    item_size: *mut DWORD,
    item_count: *mut DWORD,
    item_data: *mut *mut u8,
) -> DWORD {
    if header.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let hdr = std::ptr::read_unaligned(header as *const RtrInfoBlockHeader);
    let (total_sz, count) = match validate_rtr_header(&hdr) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let base = header as *mut u8;
    let toc_base = base.add(std::mem::size_of::<RtrInfoBlockHeader>());
    for i in 0..count {
        let toc = std::ptr::read_unaligned(
            toc_base.add(i * std::mem::size_of::<RtrTocEntry>()) as *const RtrTocEntry,
        );
        if toc.info_type == info_type {
            let (off, _) = match validate_rtr_toc_span(&toc, total_sz) {
                Ok(v) => v,
                Err(e) => return e,
            };
            if !item_size.is_null() {
                std::ptr::write_unaligned(item_size, toc.info_size);
            }
            if !item_count.is_null() {
                std::ptr::write_unaligned(item_count, toc.count);
            }
            if !item_data.is_null() {
                std::ptr::write_unaligned(item_data, base.add(off));
            }
            return ERROR_SUCCESS;
        }
    }
    ERROR_NOT_FOUND
}

pub unsafe extern "win64" fn MprInfoBlockAdd(
    header: LPVOID,
    info_type: DWORD,
    item_size: DWORD,
    item_count: DWORD,
    item_data: *const u8,
    new_header: *mut LPVOID,
) -> DWORD {
    if header.is_null() || new_header.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(new_header, std::ptr::null_mut());
    let old_hdr = std::ptr::read_unaligned(header as *const RtrInfoBlockHeader);
    let (old_sz, old_count) = match validate_rtr_header(&old_hdr) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Some(new_len) = (item_size as usize).checked_mul(item_count as usize) else {
        return ERROR_INVALID_PARAMETER;
    };
    if new_len > MAX_RTR_INFO_SIZE {
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    let old_base = header as *const u8;
    let hdr_sz = std::mem::size_of::<RtrInfoBlockHeader>();
    let toc_sz = std::mem::size_of::<RtrTocEntry>();
    let mut blocks: Vec<(RtrTocEntry, Vec<u8>)> = Vec::new();
    if blocks.try_reserve_exact(old_count.saturating_add(1)).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    for i in 0..old_count {
        let toc = std::ptr::read_unaligned(old_base.add(hdr_sz + i * toc_sz) as *const RtrTocEntry);
        if toc.info_type == info_type {
            return ERROR_ALREADY_EXISTS;
        }
        let (off, blen) = match validate_rtr_toc_span(&toc, old_sz) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let mut data = Vec::new();
        if blen > 0 {
            if data.try_reserve_exact(blen).is_err() {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            data.resize(blen, 0);
            std::ptr::copy_nonoverlapping(old_base.add(off), data.as_mut_ptr(), blen);
        }
        blocks.push((toc, data));
    }

    let mut new_data = Vec::new();
    if new_len > 0 {
        if new_data.try_reserve_exact(new_len).is_err() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        new_data.resize(new_len, 0);
        if !item_data.is_null() {
            std::ptr::copy_nonoverlapping(item_data, new_data.as_mut_ptr(), new_len);
        }
    }
    blocks.push((
        RtrTocEntry {
            info_type,
            info_size: item_size,
            count: item_count,
            offset: 0,
        },
        new_data,
    ));

    let Some(data_start) = blocks.len().checked_mul(toc_sz).and_then(|n| hdr_sz.checked_add(n)) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut total_size = data_start;
    for (_, d) in &blocks {
        let Some(padded) = align8_checked(d.len()).and_then(|p| total_size.checked_add(p)) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        total_size = padded;
    }
    if total_size > MAX_RTR_INFO_SIZE || total_size > u32::MAX as usize {
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    let out = crate::heap::alloc(total_size, true) as *mut u8;
    if out.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let out_hdr = RtrInfoBlockHeader {
        version: old_hdr.version,
        size: total_size as DWORD,
        toc_entries_count: blocks.len() as DWORD,
    };
    std::ptr::write_unaligned(out as *mut RtrInfoBlockHeader, out_hdr);
    let mut cur_off = data_start;
    for (idx, (mut toc, data)) in blocks.into_iter().enumerate() {
        toc.offset = cur_off as DWORD;
        std::ptr::write_unaligned(out.add(hdr_sz + idx * toc_sz) as *mut RtrTocEntry, toc);
        if !data.is_empty() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), out.add(cur_off), data.len());
        }
        cur_off += (data.len() + 7) & !7;
    }
    std::ptr::write_unaligned(new_header, out as LPVOID);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MprInfoBlockRemove(
    header: LPVOID,
    info_type: DWORD,
    new_header: *mut LPVOID,
) -> DWORD {
    if header.is_null() || new_header.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(new_header, std::ptr::null_mut());
    let old_hdr = std::ptr::read_unaligned(header as *const RtrInfoBlockHeader);
    let (old_sz, old_count) = match validate_rtr_header(&old_hdr) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let old_base = header as *const u8;
    let hdr_sz = std::mem::size_of::<RtrInfoBlockHeader>();
    let toc_sz = std::mem::size_of::<RtrTocEntry>();
    let mut blocks: Vec<(RtrTocEntry, Vec<u8>)> = Vec::new();
    if blocks.try_reserve_exact(old_count).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let mut found = false;

    for i in 0..old_count {
        let toc = std::ptr::read_unaligned(old_base.add(hdr_sz + i * toc_sz) as *const RtrTocEntry);
        if toc.info_type == info_type {
            found = true;
            continue;
        }
        let (off, blen) = match validate_rtr_toc_span(&toc, old_sz) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let mut data = Vec::new();
        if blen > 0 {
            if data.try_reserve_exact(blen).is_err() {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            data.resize(blen, 0);
            std::ptr::copy_nonoverlapping(old_base.add(off), data.as_mut_ptr(), blen);
        }
        blocks.push((toc, data));
    }
    if !found {
        return ERROR_NOT_FOUND;
    }
    let Some(data_start) = blocks.len().checked_mul(toc_sz).and_then(|n| hdr_sz.checked_add(n)) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut total_size = data_start;
    for (_, d) in &blocks {
        let Some(padded) = align8_checked(d.len()).and_then(|p| total_size.checked_add(p)) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        total_size = padded;
    }
    if total_size > MAX_RTR_INFO_SIZE || total_size > u32::MAX as usize {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let out = crate::heap::alloc(total_size, true) as *mut u8;
    if out.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let out_hdr = RtrInfoBlockHeader {
        version: old_hdr.version,
        size: total_size as DWORD,
        toc_entries_count: blocks.len() as DWORD,
    };
    std::ptr::write_unaligned(out as *mut RtrInfoBlockHeader, out_hdr);
    let mut cur_off = data_start;
    for (idx, (mut toc, data)) in blocks.into_iter().enumerate() {
        toc.offset = cur_off as DWORD;
        std::ptr::write_unaligned(out.add(hdr_sz + idx * toc_sz) as *mut RtrTocEntry, toc);
        if !data.is_empty() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), out.add(cur_off), data.len());
        }
        cur_off += (data.len() + 7) & !7;
    }
    std::ptr::write_unaligned(new_header, out as LPVOID);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MprInfoBlockSet(
    header: LPVOID,
    info_type: DWORD,
    item_size: DWORD,
    item_count: DWORD,
    item_data: *const u8,
    new_header: *mut LPVOID,
) -> DWORD {
    if header.is_null() || new_header.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut intermediate: LPVOID = std::ptr::null_mut();
    let rc = MprInfoBlockRemove(header, info_type, &mut intermediate);
    let base = if rc == ERROR_SUCCESS { intermediate } else { header };
    let add_rc = MprInfoBlockAdd(base, info_type, item_size, item_count, item_data, new_header);
    if !intermediate.is_null() {
        crate::heap::free(intermediate);
    }
    add_rc
}

// ---------------------------------------------------------------------------
// Remaining RRAS admin/config/RAS exports (honest documented failures)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn MprAdminServerConnect(_s: LPWSTR, out: *mut HANDLE) -> DWORD {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminServerDisconnect(_h: HANDLE) {}
pub unsafe extern "win64" fn MprAdminServerGetInfo(_h: HANDLE, _lvl: DWORD, out: *mut *mut u8) -> DWORD {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminServerGetCredentials(_h: HANDLE, _lvl: DWORD, out: *mut *mut u8) -> DWORD {
    if !out.is_null() {
        std::ptr::write_unaligned(out, std::ptr::null_mut());
    }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminServerSetCredentials(_h: HANDLE, _lvl: DWORD, _buf: *const u8) -> DWORD {
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminConnectionClearStats(_h: HANDLE, _c: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminConnectionEnum(_h: HANDLE, _l: DWORD, out: *mut *mut u8, _m: DWORD, r: *mut DWORD, t: *mut DWORD, _res: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !r.is_null() { std::ptr::write_unaligned(r, 0); }
    if !t.is_null() { std::ptr::write_unaligned(t, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminConnectionGetInfo(_h: HANDLE, _l: DWORD, _c: HANDLE, out: *mut *mut u8) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminDeregisterConnectionNotification(_h: HANDLE, _e: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminRegisterConnectionNotification(_h: HANDLE, _e: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminDeviceEnum(_h: HANDLE, _l: DWORD, out: *mut *mut u8, total: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !total.is_null() { std::ptr::write_unaligned(total, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminEstablishDomainRasServer(_d: LPWSTR, _s: LPWSTR, _e: BOOL) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminIsDomainRasServer(_d: LPWSTR, _s: LPWSTR, is_ras: *mut BOOL) -> DWORD {
    if !is_ras.is_null() { std::ptr::write_unaligned(is_ras, FALSE); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminGetPDCServer(_d: LPWSTR, _s: LPWSTR, _pdc: LPWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceConnect(_h: HANDLE, _i: HANDLE, _e: HANDLE, _b: BOOL) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceCreate(_h: HANDLE, _l: DWORD, _b: *const u8, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminInterfaceDelete(_h: HANDLE, _i: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceDeviceGetInfo(_h: HANDLE, _i: HANDLE, _idx: DWORD, _l: DWORD, out: *mut *mut u8) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminInterfaceDeviceSetInfo(_h: HANDLE, _i: HANDLE, _idx: DWORD, _l: DWORD, _b: *const u8) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceDisconnect(_h: HANDLE, _i: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceEnum(_h: HANDLE, _l: DWORD, out: *mut *mut u8, _m: DWORD, r: *mut DWORD, t: *mut DWORD, _res: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !r.is_null() { std::ptr::write_unaligned(r, 0); }
    if !t.is_null() { std::ptr::write_unaligned(t, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminInterfaceGetCredentials(_s: LPWSTR, _i: LPWSTR, _u: LPWSTR, _p: LPWSTR, _d: LPWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceGetCredentialsEx(_h: HANDLE, _i: HANDLE, _l: DWORD, out: *mut *mut u8) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminInterfaceGetHandle(_h: HANDLE, _n: LPWSTR, out: *mut HANDLE, _c: BOOL) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminInterfaceGetInfo(_h: HANDLE, _i: HANDLE, _l: DWORD, out: *mut *mut u8) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminInterfaceQueryUpdateResult(_h: HANDLE, _i: HANDLE, _p: DWORD, _r: *mut DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceSetCredentials(_s: LPWSTR, _i: LPWSTR, _u: LPWSTR, _d: LPWSTR, _p: LPWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceSetCredentialsEx(_h: HANDLE, _i: HANDLE, _l: DWORD, _b: *const u8) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceSetInfo(_h: HANDLE, _i: HANDLE, _l: DWORD, _b: *const u8) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceTransportAdd(_h: HANDLE, _i: HANDLE, _t: DWORD, _b: *const u8, _s: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceTransportGetInfo(_h: HANDLE, _i: HANDLE, _t: DWORD, out: *mut *mut u8, sz: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !sz.is_null() { std::ptr::write_unaligned(sz, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminInterfaceTransportRemove(_h: HANDLE, _i: HANDLE, _t: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceTransportSetInfo(_h: HANDLE, _i: HANDLE, _t: DWORD, _b: *const u8, _s: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceUpdatePhonebookInfo(_h: HANDLE, _i: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminInterfaceUpdateRoutes(_h: HANDLE, _i: HANDLE, _p: DWORD, _e: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminMIBEntryCreate(_h: HANDLE, _p: DWORD, _r: DWORD, _i: LPVOID, _s: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminMIBEntryDelete(_h: HANDLE, _p: DWORD, _r: DWORD, _i: LPVOID, _s: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminMIBEntryGet(_h: HANDLE, _p: DWORD, _r: DWORD, _i: LPVOID, _s: DWORD, out: *mut LPVOID, os: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !os.is_null() { std::ptr::write_unaligned(os, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminMIBEntryGetFirst(_h: HANDLE, _p: DWORD, _r: DWORD, _i: LPVOID, _s: DWORD, out: *mut LPVOID, os: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !os.is_null() { std::ptr::write_unaligned(os, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminMIBEntryGetNext(_h: HANDLE, _p: DWORD, _r: DWORD, _i: LPVOID, _s: DWORD, out: *mut LPVOID, os: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !os.is_null() { std::ptr::write_unaligned(os, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminMIBEntrySet(_h: HANDLE, _p: DWORD, _r: DWORD, _i: LPVOID, _s: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminMIBServerConnect(_s: LPWSTR, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminMIBServerDisconnect(_h: HANDLE) {}
pub unsafe extern "win64" fn MprAdminPortClearStats(_h: HANDLE, _p: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminPortDisconnect(_h: HANDLE, _p: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminPortEnum(_h: HANDLE, _l: DWORD, _c: HANDLE, out: *mut *mut u8, _m: DWORD, r: *mut DWORD, t: *mut DWORD, _res: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !r.is_null() { std::ptr::write_unaligned(r, 0); }
    if !t.is_null() { std::ptr::write_unaligned(t, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminPortGetInfo(_h: HANDLE, _l: DWORD, _p: HANDLE, out: *mut *mut u8) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminPortReset(_h: HANDLE, _p: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminSendUserMessage(_h: HANDLE, _c: HANDLE, _m: LPWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminTransportCreate(_h: HANDLE, _t: DWORD, _n: LPWSTR, _g: *const u8, _gs: DWORD, _c: *const u8, _cs: DWORD, _dll: LPWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminTransportGetInfo(_h: HANDLE, _t: DWORD, g: *mut *mut u8, gs: *mut DWORD, c: *mut *mut u8, cs: *mut DWORD) -> DWORD {
    if !g.is_null() { std::ptr::write_unaligned(g, std::ptr::null_mut()); }
    if !gs.is_null() { std::ptr::write_unaligned(gs, 0); }
    if !c.is_null() { std::ptr::write_unaligned(c, std::ptr::null_mut()); }
    if !cs.is_null() { std::ptr::write_unaligned(cs, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminTransportSetInfo(_h: HANDLE, _t: DWORD, _g: *const u8, _gs: DWORD, _c: *const u8, _cs: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminUpgradeUsers(_s: LPWSTR, _l: BOOL) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminUserClose(_h: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminUserGetInfo(_s: LPCWSTR, _u: LPCWSTR, _l: DWORD, _b: *mut u8) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminUserOpen(_s: LPWSTR, _u: LPWSTR, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminUserRead(_h: HANDLE, _l: DWORD, _b: *mut u8) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminUserReadProfFlags(_h: HANDLE, _f: *mut DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminUserServerConnect(_s: LPWSTR, _l: BOOL, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprAdminUserServerDisconnect(_h: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminUserSetInfo(_s: LPCWSTR, _u: LPCWSTR, _l: DWORD, _b: *const u8) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminUserWrite(_h: HANDLE, _l: DWORD, _b: *const u8) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprAdminUserWriteProfFlags(_h: HANDLE, _f: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprConfigInterfaceCreate(_h: HANDLE, _l: DWORD, _b: *const u8, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigInterfaceDelete(_h: HANDLE, _i: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprConfigInterfaceEnum(_h: HANDLE, _l: DWORD, out: *mut *mut u8, _m: DWORD, r: *mut DWORD, t: *mut DWORD, _res: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !r.is_null() { std::ptr::write_unaligned(r, 0); }
    if !t.is_null() { std::ptr::write_unaligned(t, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigInterfaceGetHandle(_h: HANDLE, _n: LPWSTR, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigInterfaceGetInfo(_h: HANDLE, _i: HANDLE, _l: DWORD, out: *mut *mut u8, sz: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !sz.is_null() { std::ptr::write_unaligned(sz, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigInterfaceSetInfo(_h: HANDLE, _i: HANDLE, _l: DWORD, _b: *const u8) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprConfigInterfaceTransportAdd(_h: HANDLE, _i: HANDLE, _t: DWORD, _n: LPWSTR, _b: *const u8, _s: DWORD, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigInterfaceTransportEnum(_h: HANDLE, _i: HANDLE, _l: DWORD, out: *mut *mut u8, _m: DWORD, r: *mut DWORD, t: *mut DWORD, _res: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !r.is_null() { std::ptr::write_unaligned(r, 0); }
    if !t.is_null() { std::ptr::write_unaligned(t, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigInterfaceTransportGetHandle(_h: HANDLE, _i: HANDLE, _t: DWORD, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigInterfaceTransportGetInfo(_h: HANDLE, _i: HANDLE, _t: HANDLE, out: *mut *mut u8, sz: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !sz.is_null() { std::ptr::write_unaligned(sz, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigInterfaceTransportRemove(_h: HANDLE, _i: HANDLE, _t: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprConfigInterfaceTransportSetInfo(_h: HANDLE, _i: HANDLE, _t: HANDLE, _b: *const u8, _s: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprConfigServerBackup(_h: HANDLE, _p: LPWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprConfigServerGetInfo(_h: HANDLE, _l: DWORD, out: *mut *mut u8) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigServerInstall(_l: DWORD, _p: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprConfigServerRefresh(_h: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprConfigServerRestore(_h: HANDLE, _p: LPWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprConfigTransportCreate(_h: HANDLE, _t: DWORD, _n: LPWSTR, _g: *const u8, _gs: DWORD, _c: *const u8, _cs: DWORD, _dll: LPWSTR, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigTransportDelete(_h: HANDLE, _t: HANDLE) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprConfigTransportEnum(_h: HANDLE, _l: DWORD, out: *mut *mut u8, _m: DWORD, r: *mut DWORD, t: *mut DWORD, _res: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !r.is_null() { std::ptr::write_unaligned(r, 0); }
    if !t.is_null() { std::ptr::write_unaligned(t, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigTransportGetHandle(_h: HANDLE, _t: DWORD, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigTransportGetInfo(_h: HANDLE, _t: HANDLE, g: *mut *mut u8, gs: *mut DWORD, c: *mut *mut u8, cs: *mut DWORD, dll: *mut LPWSTR) -> DWORD {
    if !g.is_null() { std::ptr::write_unaligned(g, std::ptr::null_mut()); }
    if !gs.is_null() { std::ptr::write_unaligned(gs, 0); }
    if !c.is_null() { std::ptr::write_unaligned(c, std::ptr::null_mut()); }
    if !cs.is_null() { std::ptr::write_unaligned(cs, 0); }
    if !dll.is_null() { std::ptr::write_unaligned(dll, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprConfigTransportSetInfo(_h: HANDLE, _t: HANDLE, _g: *const u8, _gs: DWORD, _c: *const u8, _cs: DWORD, _dll: LPWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprDomainQueryAccess(_d: LPWSTR, _a: *mut DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprDomainQueryRasServer(_d: LPWSTR, _s: LPWSTR, _r: *mut BOOL) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprDomainRegisterRasServer(_d: LPWSTR, _s: LPWSTR, _e: BOOL) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprDomainSetAccess(_d: LPWSTR, _a: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprGetUsrParams(_t: DWORD, _u: LPWSTR, _b: LPWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprPortSetUsage(_u: DWORD) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprSetupIpInIpInterfaceFriendlyNameCreate(_n: LPWSTR, _i: *const c_void) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprSetupIpInIpInterfaceFriendlyNameDelete(_n: LPWSTR, _g: *const c_void) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn MprSetupIpInIpInterfaceFriendlyNameEnum(_n: LPWSTR, out: *mut *mut u8, cnt: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !cnt.is_null() { std::ptr::write_unaligned(cnt, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn MprSetupIpInIpInterfaceFriendlyNameFree(buf: LPVOID) -> DWORD {
    MprConfigBufferFree(buf)
}
pub unsafe extern "win64" fn RasAdminConnectionClearStats(_s: LPCWSTR, _p: LPCWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RasAdminConnectionEnum(_s: LPCWSTR, _l: DWORD, out: *mut *mut u8, _m: DWORD, r: *mut DWORD, t: *mut DWORD, _res: *mut DWORD) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !r.is_null() { std::ptr::write_unaligned(r, 0); }
    if !t.is_null() { std::ptr::write_unaligned(t, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn RasAdminConnectionGetInfo(_s: LPCWSTR, _p: LPCWSTR, _l: DWORD, out: *mut *mut u8) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn RasAdminGetErrorString(err: DWORD, buf: LPWSTR, buflen: DWORD) -> DWORD {
    let Some(msg) = error_description(err) else {
        return ERROR_MR_MID_NOT_FOUND;
    };
    if buf.is_null() || buflen == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    write_wide_z(buf, buflen as usize, msg);
    ERROR_SUCCESS
}
pub unsafe extern "win64" fn RasAdminGetPDCServer(_d: LPCWSTR, _s: LPCWSTR, _pdc: LPWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RasAdminIsServiceRunning(_s: LPCWSTR) -> BOOL { FALSE }
pub unsafe extern "win64" fn RasAdminPortClearStats(_s: LPCWSTR, _p: LPCWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RasAdminPortDisconnect(_s: LPCWSTR, _p: LPCWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RasAdminPortEnum(_s: LPCWSTR, out: *mut *mut u8, cnt: *mut u16) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    if !cnt.is_null() { std::ptr::write_unaligned(cnt, 0); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn RasAdminPortGetInfo(_s: LPCWSTR, _p: LPCWSTR, _i: LPVOID, _st: LPVOID, _params: *mut LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RasAdminPortReset(_s: LPCWSTR, _p: LPCWSTR) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RasAdminServerConnect(_s: LPWSTR, out: *mut HANDLE) -> DWORD {
    if !out.is_null() { std::ptr::write_unaligned(out, std::ptr::null_mut()); }
    ERROR_NOT_SUPPORTED
}
pub unsafe extern "win64" fn RasAdminServerDisconnect(_h: HANDLE) {}
pub unsafe extern "win64" fn RasAdminUserGetInfo(_s: LPCWSTR, _u: LPCWSTR, _i: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RasAdminUserSetInfo(_s: LPCWSTR, _u: LPCWSTR, _i: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }
pub unsafe extern "win64" fn RasPrivilegeAndCallBackNumber(_c: BOOL, _u: LPVOID) -> DWORD { ERROR_NOT_SUPPORTED }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn mpr_config_connect_and_guid_friendly_roundtrip() {
        unsafe {
            assert_eq!(MprAdminIsServiceRunning(std::ptr::null_mut()), FALSE);

            // Connect to local server.
            let mut hcfg: HANDLE = std::ptr::null_mut();
            assert_eq!(
                MprConfigServerConnect(std::ptr::null_mut(), &mut hcfg),
                ERROR_SUCCESS
            );
            assert!(!hcfg.is_null());

            // Pick a real host interface and verify GUID <-> friendly name round-trip.
            let pairs = host_interface_pairs();
            assert!(!pairs.is_empty());
            let (ref expected_guid, ref expected_friendly) = pairs[0];

            let friendly_w = to_wide_z(expected_friendly);
            let mut raw_buf = [0u8; 256];
            let unaligned_buf = raw_buf.as_mut_ptr().add(1) as LPWSTR;

            assert_eq!(
                MprConfigGetGuidName(hcfg, friendly_w.as_ptr() as LPWSTR, unaligned_buf, 200),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(unaligned_buf, 100), *expected_guid);

            let guid_w = to_wide_z(expected_guid);
            let mut friendly_out = [0u16; 128];
            assert_eq!(
                MprConfigGetFriendlyName(
                    hcfg,
                    guid_w.as_ptr() as LPWSTR,
                    friendly_out.as_mut_ptr(),
                    (friendly_out.len() * 2) as DWORD,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(friendly_out.as_ptr(), 128), *expected_friendly);

            // Too-small buffer -> ERROR_INSUFFICIENT_BUFFER.
            assert_eq!(
                MprConfigGetFriendlyName(
                    hcfg,
                    guid_w.as_ptr() as LPWSTR,
                    friendly_out.as_mut_ptr(),
                    2,
                ),
                ERROR_INSUFFICIENT_BUFFER
            );

            // Unknown interface -> ERROR_NOT_FOUND.
            let missing = to_wide_z("{00000000-0000-0000-0000-000000000000}");
            assert_eq!(
                MprConfigGetFriendlyName(
                    hcfg,
                    missing.as_ptr() as LPWSTR,
                    friendly_out.as_mut_ptr(),
                    256,
                ),
                ERROR_NOT_FOUND
            );

            MprConfigServerDisconnect(hcfg);

            // Disconnected handle -> ERROR_INVALID_HANDLE.
            assert_eq!(
                MprConfigGetFriendlyName(
                    hcfg,
                    guid_w.as_ptr() as LPWSTR,
                    friendly_out.as_mut_ptr(),
                    256,
                ),
                ERROR_INVALID_HANDLE
            );

            // Buffer free and error strings.
            let p = crate::heap::alloc(32, true);
            assert_eq!(MprConfigBufferFree(p), ERROR_SUCCESS);
            assert_eq!(MprConfigBufferFree(std::ptr::null_mut()), ERROR_SUCCESS);

            let mut err_str: LPWSTR = std::ptr::null_mut();
            assert_eq!(MprAdminGetErrorString(ERROR_ACCESS_DENIED, &mut err_str), ERROR_SUCCESS);
            assert!(!err_str.is_null());
            assert!(read_wide_z(err_str, 128).contains("Access"));
            crate::heap::free(err_str as LPVOID);

            assert_eq!(MprAdminGetErrorString(0xDEAD_BEEF, &mut err_str), ERROR_MR_MID_NOT_FOUND);
            assert!(err_str.is_null());
        }
    }

    #[test]
    fn mpr_info_block_lifecycle() {
        unsafe {
            let mut hdr: LPVOID = std::ptr::null_mut();
            assert_eq!(MprInfoCreate(RTR_INFO_BLOCK_VERSION, &mut hdr), ERROR_SUCCESS);
            assert_eq!(MprInfoBlockQuerySize(hdr), 12);

            let payload = [0x11u8, 0x22, 0x33, 0x44];
            let mut hdr2: LPVOID = std::ptr::null_mut();
            assert_eq!(
                MprInfoBlockAdd(hdr, 0x42, 4, 1, payload.as_ptr(), &mut hdr2),
                ERROR_SUCCESS
            );
            assert_eq!(MprInfoDelete(hdr), ERROR_SUCCESS);

            let mut isz = 0u32;
            let mut icnt = 0u32;
            let mut idata: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                MprInfoBlockFind(hdr2, 0x42, &mut isz, &mut icnt, &mut idata),
                ERROR_SUCCESS
            );
            assert_eq!((isz, icnt), (4, 1));
            assert_eq!(std::slice::from_raw_parts(idata, 4), &payload);

            let mut hdr3: LPVOID = std::ptr::null_mut();
            assert_eq!(MprInfoBlockRemove(hdr2, 0x42, &mut hdr3), ERROR_SUCCESS);
            assert_eq!(
                MprInfoBlockFind(hdr3, 0x42, &mut isz, &mut icnt, &mut idata),
                ERROR_NOT_FOUND
            );
            assert_eq!(MprInfoDelete(hdr2), ERROR_SUCCESS);
            assert_eq!(MprInfoDelete(hdr3), ERROR_SUCCESS);

            // Malformed guest headers must be rejected safely without OOB reads or OOM aborts.
            let mut bad_tiny = RtrInfoBlockHeader {
                version: RTR_INFO_BLOCK_VERSION,
                size: 4, // < size_of::<RtrInfoBlockHeader>()
                toc_entries_count: 0,
            };
            let mut bad_out: LPVOID = std::ptr::null_mut();
            assert_eq!(
                MprInfoBlockFind(&mut bad_tiny as *mut _ as LPVOID, 1, &mut isz, &mut icnt, &mut idata),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MprInfoBlockAdd(&mut bad_tiny as *mut _ as LPVOID, 1, 4, 1, payload.as_ptr(), &mut bad_out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MprInfoBlockRemove(&mut bad_tiny as *mut _ as LPVOID, 1, &mut bad_out),
                ERROR_INVALID_PARAMETER
            );

            let mut bad_count = RtrInfoBlockHeader {
                version: RTR_INFO_BLOCK_VERSION,
                size: 12,
                toc_entries_count: 0x0FFF_FFFF,
            };
            assert_eq!(
                MprInfoBlockFind(&mut bad_count as *mut _ as LPVOID, 1, &mut isz, &mut icnt, &mut idata),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MprInfoBlockAdd(&mut bad_count as *mut _ as LPVOID, 1, 4, 1, payload.as_ptr(), &mut bad_out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MprInfoBlockRemove(&mut bad_count as *mut _ as LPVOID, 1, &mut bad_out),
                ERROR_INVALID_PARAMETER
            );

            // Valid header size with 1 TOC entry whose offset points past hdr.size.
            #[repr(C)]
            struct BadTocBuf {
                hdr: RtrInfoBlockHeader,
                toc: RtrTocEntry,
            }
            let mut bad_toc = BadTocBuf {
                hdr: RtrInfoBlockHeader {
                    version: RTR_INFO_BLOCK_VERSION,
                    size: std::mem::size_of::<BadTocBuf>() as DWORD,
                    toc_entries_count: 1,
                },
                toc: RtrTocEntry {
                    info_type: 0x99,
                    info_size: 4,
                    count: 1,
                    offset: 4096, // OOB
                },
            };
            assert_eq!(
                MprInfoBlockFind(&mut bad_toc as *mut _ as LPVOID, 0x99, &mut isz, &mut icnt, &mut idata),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MprInfoBlockAdd(&mut bad_toc as *mut _ as LPVOID, 0xAA, 4, 1, payload.as_ptr(), &mut bad_out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MprInfoBlockRemove(&mut bad_toc as *mut _ as LPVOID, 0xAA, &mut bad_out),
                ERROR_INVALID_PARAMETER
            );
        }
    }
}
