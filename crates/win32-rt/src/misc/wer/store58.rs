//! Guest-local `wer.dll` report store enumeration, `Report.wer` loading,
//! store metadata and state text.
//!
//! Verified via read-only `llvm-objdump -p` and `-d --no-show-raw-insn` against
//! the Microsoft x64 `wer.dll` reference binary (10 exports):
//! - Store open/close & enumeration: `WerpOpenMachineArchive`,
//!   `WerpOpenMachineQueue`, `WerpCloseStore`, `WerpEnumerateStoreStart`,
//!   `WerpEnumerateStoreNext`.
//! - Local `Report.wer` loading & store queries: `WerpLoadReport`,
//!   `WerpGetStoreLocation`, `WerpGetStoreType`, `WerpDeleteReport`.
//! - Loaded report state-text metadata: `WerpGetTextFromReport`.
//!
//! Scope and limits:
//! - Operates strictly on guest-local directories under expanded
//!   `%ALLUSERSPROFILE%\Microsoft\Windows\WER\{ReportArchive,ReportQueue}`,
//!   guest-local UTF-16LE `Report.wer` files, and guest `HREPORT` handles.
//! - Zero host reporting, network upload/transport, CAB/ZIP archiving, OS
//!   consent/telemetry policy probing, UI dialogs, process restarts, or
//!   sysprep/unattended-setup operations.
//! - Removed Wine 12 entries (15 absent from reference `wer.dll`) and
//!   host/upload/policy/UI/admin entries remain withheld.
//! SPDX-License-Identifier: LGPL-2.1-or-later

mod submit627;
pub use submit627::WerpSubmitReportFromStore;

use std::collections::HashMap;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::kernel32::file::{
    CreateFileW, DeleteFileW, FindClose, FindFirstFileW, FindNextFileW, GetFileAttributesW,
    GetFileSizeEx, ReadFile, RemoveDirectoryW, INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::process::ExpandEnvironmentStringsW;
use crate::kernel32::threads::CloseHandle;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::err::{
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER,
    ERROR_NOT_FOUND, ERROR_NO_MORE_FILES, ERROR_PATH_NOT_FOUND,
};
use crate::types::{
    BOOL, E_INVALIDARG, E_OUTOFMEMORY, FALSE, FILETIME, HANDLE, HRESULT, INVALID_HANDLE_VALUE,
    LPCWSTR, LPWSTR, S_FALSE, S_OK,
};

use super::{
    hresult_from_win32, wer_state, WerReportCloseHandle, WerReportCreate, WerReportFile,
    WerReportSetParameter, WerReportSetUIOption, WerpSetDynamicParameter, WerpSetReportFlags,
    WerpSetReportTime, WER_CONSENT_MAX, WER_CONSENT_NOT_ASKED, WER_MAX_PARAM_COUNT,
    WER_REPORT_INFORMATION, WER_REPORT_INVALID,
};

pub const E_STORE_MACHINE_ARCHIVE: u32 = 2;
pub const E_STORE_MACHINE_QUEUE: u32 = 3;

const ERROR_INVALID_STATE: u32 = 5023; // 0x139F

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

const MAX_WIDE_SCAN: usize = 32768;
const MAX_REPORT_WER_BYTES: usize = 4 * 1024 * 1024; // 0x400000 in wer.dll 0x96898
const MAX_STORES: usize = 1024;
const MAX_ENUM_ENTRIES: usize = 4096;
const MAX_REPORT_FILES: usize = 1024;
const MAX_STATE_ENTRIES: usize = 1024;

// Matches wer.dll 0x2c95c (`and dword ptr [r14], 0x20083100`).
const LOADED_REPORT_FLAGS_MASK: u32 = 0x2008_3100;
// Matches wer.dll 0x61338 (`test eax, 0x8100000`).
const WER_FILE_FLAG_SKIP_REL_RESOLVE: u32 = 0x0810_0000;

const WER_DYNAMIC_USER_OFFSET: usize = 22;
const WER_MAX_DYNAMIC_GET_PARAMS: usize = 54;
const WER_UI_PARAM_MAX_ID: usize = 10;

// Forbidden report-key basename characters verified at wer.dll 0x68579..0x6859c:
// ':', '\\', '/', '<', '>', '"', '|', '*', '?', '&', ',', '%'
const FORBIDDEN_KEY_CHARS: [u16; 12] = [
    b':' as u16,
    b'\\' as u16,
    b'/' as u16,
    b'<' as u16,
    b'>' as u16,
    b'"' as u16,
    b'|' as u16,
    b'*' as u16,
    b'?' as u16,
    b'&' as u16,
    b',' as u16,
    b'%' as u16,
];

const WIN32_FIND_DATAW_SIZE: usize = 592;

/// Per-report extension fields owned by `WerReport` (initialized via `Default`).
#[derive(Default)]
pub(super) struct StoreReportExt {
    pub(super) loaded: bool,
    pub(super) submitted: bool,
    report_identifier: Option<String>,
    store_location: Option<Box<[u16]>>,
    pub(super) response_url: Option<Box<[u16]>>,
    store_type: u32,
    pub(super) state_text: HashMap<String, Box<[u16]>>,
}

struct WerStore {
    store_type: u32,
    root_path: Vec<u16>, // UTF-16 without trailing NUL
    enum_entries: Option<Vec<String>>,
    enum_index: usize,
}

#[derive(Default)]
struct Store58State {
    stores: HashMap<usize, WerStore>,
}

static NEXT_STORE_HANDLE: AtomicUsize = AtomicUsize::new(0x5753_0001);

fn store58_state() -> &'static Mutex<Store58State> {
    static STATE: OnceLock<Mutex<Store58State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(Store58State::default()))
}

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, std::mem::size_of::<T>(), true).is_none()
}

fn wide_units(p: LPCWSTR, max_units: usize) -> Option<Vec<u16>> {
    if p.is_null() {
        return None;
    }
    let bytes = read_terminated_bytes::<2>(p as usize, max_units).ok()?;
    Some(
        bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect(),
    )
}

fn units_to_boxed_z(units: &[u16]) -> Box<[u16]> {
    let mut v = Vec::with_capacity(units.len() + 1);
    v.extend_from_slice(units);
    v.push(0);
    v.into_boxed_slice()
}

fn units_to_vec_z(units: &[u16]) -> Vec<u16> {
    let mut v = Vec::with_capacity(units.len() + 1);
    v.extend_from_slice(units);
    v.push(0);
    v
}

fn current_last_error_or(fallback: u32) -> u32 {
    if !teb::current_raw().is_null() {
        let err = teb::last_error();
        if err != 0 {
            return err;
        }
    }
    fallback
}

fn is_valid_store_ptr(h: HANDLE) -> bool {
    !h.is_null() && h != INVALID_HANDLE_VALUE
}

fn extract_basename_units(units: &[u16]) -> &[u16] {
    match units
        .iter()
        .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16)
    {
        Some(pos) => &units[pos + 1..],
        None => units,
    }
}

fn trim_trailing_seps(units: &[u16]) -> &[u16] {
    let mut end = units.len();
    while end > 0 && matches!(units[end - 1], 0x005C | 0x002F) {
        end -= 1;
    }
    &units[..end]
}

fn join_path_units(dir: &[u16], child: &[u16]) -> Vec<u16> {
    let dir = trim_trailing_seps(dir);
    let mut out = Vec::with_capacity(dir.len() + 1 + child.len());
    out.extend_from_slice(dir);
    out.push(b'\\' as u16);
    out.extend_from_slice(child);
    out
}

/// Resolves `<store_root>\<subpath>` matching `wer.dll` `0x18006853c`:
/// extracts basename after last `\`, `/`, `:`; requires `len >= 6`; rejects
/// all 12 forbidden characters (`: \ / < > " | * ? & , %`).
fn resolve_report_path(store_root: &[u16], report_key: &[u16]) -> Result<Vec<u16>, HRESULT> {
    let subpath = extract_basename_units(report_key);
    if subpath.len() < 6 {
        return Err(E_INVALIDARG);
    }
    if subpath.iter().any(|c| FORBIDDEN_KEY_CHARS.contains(c) || *c == 0) {
        return Err(E_INVALIDARG);
    }
    if subpath.iter().all(|&c| c == b'.' as u16) {
        return Err(E_INVALIDARG);
    }
    Ok(join_path_units(store_root, subpath))
}

unsafe fn resolve_store_root(subdir: &str) -> Result<Vec<u16>, HRESULT> {
    let tmpl = format!("%ALLUSERSPROFILE%\\Microsoft\\Windows\\WER\\{subdir}");
    let tmpl_z = to_wide_z(&tmpl);
    let needed = ExpandEnvironmentStringsW(tmpl_z.as_ptr(), ptr::null_mut(), 0);
    if needed == 0 || needed as usize > MAX_WIDE_SCAN {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_INVALID_PARAMETER,
        )));
    }
    let mut buf = vec![0u16; needed as usize];
    let written = ExpandEnvironmentStringsW(tmpl_z.as_ptr(), buf.as_mut_ptr(), needed);
    if written == 0 || written > needed {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_INVALID_PARAMETER,
        )));
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    buf.truncate(len);
    let trimmed = trim_trailing_seps(&buf).to_vec();
    if trimmed.is_empty() || trimmed.contains(&(b'%' as u16)) {
        return Err(E_INVALIDARG);
    }
    Ok(trimmed)
}

unsafe fn open_machine_store(
    subdir: &str,
    store_type: u32,
    ph_store: *mut HANDLE,
) -> HRESULT {
    if !writable(ph_store) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(ph_store, ptr::null_mut());

    let root_path = match resolve_store_root(subdir) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    register_store(store_type, root_path, ph_store)
}

pub(super) unsafe fn register_store(
    store_type: u32,
    root_path: Vec<u16>,
    ph_store: *mut HANDLE,
) -> HRESULT {
    if !writable(ph_store) {
        return E_INVALIDARG;
    }
    let mut st = store58_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.stores.len() >= MAX_STORES {
        return E_OUTOFMEMORY;
    }
    let id = NEXT_STORE_HANDLE.fetch_add(4, Ordering::Relaxed);
    st.stores.insert(
        id,
        WerStore {
            store_type,
            root_path,
            enum_entries: None,
            enum_index: 0,
        },
    );
    drop(st);
    ptr::write_unaligned(ph_store, id as HANDLE);
    S_OK
}

fn find_data_attrs(buf: &[u8; WIN32_FIND_DATAW_SIZE]) -> u32 {
    u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]])
}

fn find_data_creation_time(buf: &[u8; WIN32_FIND_DATAW_SIZE]) -> u64 {
    let low = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let high = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    ((high as u64) << 32) | (low as u64)
}

fn find_data_name_units(buf: &[u8; WIN32_FIND_DATAW_SIZE]) -> Vec<u16> {
    let mut out = Vec::new();
    for i in 0..260 {
        let off = 44 + i * 2;
        let ch = u16::from_le_bytes([buf[off], buf[off + 1]]);
        if ch == 0 {
            break;
        }
        out.push(ch);
    }
    out
}

fn is_dot_or_dotdot(units: &[u16]) -> bool {
    units == [b'.' as u16] || units == [b'.' as u16, b'.' as u16]
}

/// Scans `store_root` for `*_*_*_*_*` subdirectories matching `wer.dll`
/// `0x297f4` / `0x816c4` / `0x81388` and sorts ascending by creation time
/// (`0x81960`).
unsafe fn scan_store_entries(store_root: &[u16]) -> Result<Vec<String>, HRESULT> {
    let root_z = units_to_vec_z(store_root);
    let attrs = GetFileAttributesW(root_z.as_ptr());
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_PATH_NOT_FOUND,
        )));
    }
    if (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 {
        return Err(hresult_from_win32(ERROR_PATH_NOT_FOUND));
    }

    let pat_units: Vec<u16> = "*_*_*_*_*".encode_utf16().collect();
    let search_z = units_to_vec_z(&join_path_units(store_root, &pat_units));
    let mut find_buf = [0u8; WIN32_FIND_DATAW_SIZE];
    let hfind = FindFirstFileW(search_z.as_ptr(), find_buf.as_mut_ptr());
    if hfind == INVALID_HANDLE_VALUE {
        let err = current_last_error_or(ERROR_FILE_NOT_FOUND);
        if err == ERROR_FILE_NOT_FOUND || err == ERROR_NO_MORE_FILES {
            return Ok(Vec::new());
        }
        return Err(hresult_from_win32(err));
    }

    let mut entries: Vec<(u64, String)> = Vec::new();
    loop {
        let eattrs = find_data_attrs(&find_buf);
        let name_u = find_data_name_units(&find_buf);
        if (eattrs & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) == FILE_ATTRIBUTE_DIRECTORY && !name_u.is_empty() && !is_dot_or_dotdot(&name_u) {
            let full_u = join_path_units(store_root, &name_u);
            entries.push((find_data_creation_time(&find_buf), String::from_utf16_lossy(&full_u)));
            if entries.len() > MAX_ENUM_ENTRIES {
                FindClose(hfind);
                return Err(E_OUTOFMEMORY);
            }
        }
        if FindNextFileW(hfind, find_buf.as_mut_ptr()) == FALSE {
            break;
        }
    }
    FindClose(hfind);

    entries.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
    });
    Ok(entries.into_iter().map(|(_, path)| path).collect())
}

/// Parses UTF-16LE `Key=Value` lines matching `wer.dll` `0x96774` & `0x90db8`.
/// Keys are stored lowercase for case-insensitive lookup (`0x28548`).
fn parse_wer_kv_bytes(raw: &[u8]) -> Result<HashMap<String, Vec<u16>>, HRESULT> {
    if raw.is_empty() || raw.len() % 2 != 0 || raw.len() > MAX_REPORT_WER_BYTES {
        return Err(hresult_from_win32(ERROR_INVALID_DATA));
    }
    let total_units = raw.len() / 2;
    let mut units = Vec::with_capacity(total_units);
    for chunk in raw.chunks_exact(2) {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    let slice = if units.first().copied() == Some(0xFEFF) {
        &units[1..]
    } else {
        &units[..]
    };

    let mut map = HashMap::new();
    let mut i = 0usize;
    let n = slice.len();
    while i < n {
        while i < n && slice[i] <= 0x20 {
            i += 1;
        }
        if i >= n {
            break;
        }
        let key_start = i;
        while i < n && slice[i] != b'=' as u16 && slice[i] != b'\r' as u16 && slice[i] != b'\n' as u16 {
            i += 1;
        }
        if i >= n {
            break;
        }
        if slice[i] != b'=' as u16 {
            continue;
        }
        let key_units = &slice[key_start..i];
        i += 1; // skip '='
        let val_start = i;
        while i < n && slice[i] != b'\r' as u16 && slice[i] != b'\n' as u16 {
            i += 1;
        }
        let val_units = &slice[val_start..i];
        if !key_units.is_empty() {
            let key_lc = String::from_utf16_lossy(key_units).to_ascii_lowercase();
            map.insert(key_lc, val_units.to_vec());
        }
    }
    Ok(map)
}

unsafe fn read_guest_wer_file(path_z: &[u16]) -> Result<Vec<u8>, HRESULT> {
    let fh = CreateFileW(
        path_z.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_READ,
        ptr::null_mut(),
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        ptr::null_mut(),
    );
    if fh == INVALID_HANDLE_VALUE {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_FILE_NOT_FOUND,
        )));
    }
    let mut fsize: i64 = 0;
    if GetFileSizeEx(fh, &mut fsize) == FALSE {
        let err = current_last_error_or(ERROR_INVALID_DATA);
        CloseHandle(fh);
        return Err(hresult_from_win32(err));
    }
    if fsize <= 0 || (fsize as usize) > MAX_REPORT_WER_BYTES {
        CloseHandle(fh);
        return Err(hresult_from_win32(ERROR_INVALID_DATA));
    }
    let target_len = fsize as usize;
    let mut buf = vec![0u8; target_len];
    let mut total = 0usize;
    while total < target_len {
        let mut chunk_read = 0u32;
        let rem = (target_len - total) as u32;
        if ReadFile(
            fh,
            buf[total..].as_mut_ptr().cast(),
            rem,
            &mut chunk_read,
            ptr::null_mut(),
        ) == FALSE
        {
            let err = current_last_error_or(ERROR_INVALID_DATA);
            CloseHandle(fh);
            return Err(hresult_from_win32(err));
        }
        if chunk_read == 0 {
            break;
        }
        total += chunk_read as usize;
    }
    CloseHandle(fh);
    buf.truncate(total);
    Ok(buf)
}

fn parse_u64_dec(units: &[u16]) -> Option<u64> {
    let s = String::from_utf16_lossy(units);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<u64>().ok()
}

fn copy_wide_trunc(dst: &mut [u16], src: &[u16]) {
    dst.fill(0);
    if dst.is_empty() {
        return;
    }
    let n = src.len().min(dst.len() - 1);
    dst[..n].copy_from_slice(&src[..n]);
    dst[n] = 0;
}

unsafe fn build_report_from_kv(
    kv: &HashMap<String, Vec<u16>>,
    store_dir_for_files: Option<&[u16]>,
    store_location: Option<Box<[u16]>>,
    store_type: u32,
) -> Result<HANDLE, HRESULT> {
    let event_type = kv
        .get("eventtype")
        .filter(|v| !v.is_empty())
        .ok_or(E_INVALIDARG)?;
    let report_type = kv
        .get("reporttype")
        .and_then(|v| parse_u64_dec(v))
        .unwrap_or(0) as u32;
    if report_type >= WER_REPORT_INVALID {
        return Err(E_INVALIDARG);
    }

    let mut info = WER_REPORT_INFORMATION {
        dwSize: std::mem::size_of::<WER_REPORT_INFORMATION>() as u32,
        hProcess: ptr::null_mut(),
        wzConsentKey: [0; 64],
        wzFriendlyEventName: [0; 128],
        wzApplicationName: [0; 128],
        wzApplicationPath: [0; 260],
        wzDescription: [0; 512],
        hwndParent: ptr::null_mut(),
    };
    if let Some(v) = kv.get("consentkey") {
        copy_wide_trunc(&mut info.wzConsentKey, v);
    }
    if let Some(v) = kv.get("friendlyeventname") {
        copy_wide_trunc(&mut info.wzFriendlyEventName, v);
    }
    if let Some(v) = kv.get("appname") {
        copy_wide_trunc(&mut info.wzApplicationName, v);
    }
    if let Some(v) = kv.get("apppath") {
        copy_wide_trunc(&mut info.wzApplicationPath, v);
    }
    if let Some(v) = kv.get("reportdescription") {
        copy_wide_trunc(&mut info.wzDescription, v);
    }

    let event_z = units_to_vec_z(event_type);
    let mut h: HANDLE = ptr::null_mut();
    let hr = WerReportCreate(event_z.as_ptr(), report_type, &info, &mut h);
    if hr < 0 {
        return Err(hr);
    }

    let populate = (|| -> Result<(), HRESULT> {
        if let Some(flags) = kv.get("reportflags").and_then(|v| parse_u64_dec(v)) {
            let masked = (flags as u32) & LOADED_REPORT_FLAGS_MASK;
            let hr = WerpSetReportFlags(h, masked);
            if hr < 0 {
                return Err(hr);
            }
        }
        if let Some(ev_time) = kv.get("eventtime").and_then(|v| parse_u64_dec(v)) {
            if ev_time != 0 {
                let ft = FILETIME::from_u64(ev_time);
                let hr = WerpSetReportTime(h, &ft);
                if hr < 0 {
                    return Err(hr);
                }
            }
        }

        // Sig[0..10].Name / Sig[0..10].Value (stops at first absent/empty Name, wer.dll 0x13c75).
        for idx in 0..WER_MAX_PARAM_COUNT as usize {
            let name_k = format!("sig[{idx}].name");
            let Some(name_v) = kv.get(&name_k).filter(|v| !v.is_empty()) else {
                break;
            };
            let val_k = format!("sig[{idx}].value");
            let val_v = kv.get(&val_k).map(|v| v.as_slice()).unwrap_or(&[]);
            let name_z = units_to_vec_z(name_v);
            let val_z = units_to_vec_z(val_v);
            let hr = WerReportSetParameter(h, idx as u32, name_z.as_ptr(), val_z.as_ptr());
            if hr < 0 {
                return Err(hr);
            }
        }

        // User dynamic parameters: DynamicSig[22..54] -> WerpSetDynamicParameter(h, i - 22, ...).
        for idx in WER_DYNAMIC_USER_OFFSET..WER_MAX_DYNAMIC_GET_PARAMS {
            let name_k = format!("dynamicsig[{idx}].name");
            let Some(name_v) = kv.get(&name_k).filter(|v| !v.is_empty()) else {
                continue;
            };
            let val_k = format!("dynamicsig[{idx}].value");
            let val_v = kv.get(&val_k).map(|v| v.as_slice()).unwrap_or(&[]);
            let name_z = units_to_vec_z(name_v);
            let val_z = units_to_vec_z(val_v);
            let hr = WerpSetDynamicParameter(
                h,
                (idx - WER_DYNAMIC_USER_OFFSET) as u32,
                name_z.as_ptr(),
                val_z.as_ptr(),
            );
            if hr < 0 {
                return Err(hr);
            }
        }

        // UI[1..=10] (wer.dll 0x2bb50 -> 0x54680).
        for idx in 1..=WER_UI_PARAM_MAX_ID {
            let ui_k = format!("ui[{idx}]");
            if let Some(val_v) = kv.get(&ui_k).filter(|v| !v.is_empty()) {
                let val_z = units_to_vec_z(val_v);
                let hr = WerReportSetUIOption(h, idx as u32, val_z.as_ptr());
                if hr < 0 {
                    return Err(hr);
                }
            }
        }

        // File[0..] entries (wer.dll 0x13f38 & 0x6135c).
        let mut parsed_files = Vec::new();
        for idx in 0..MAX_REPORT_FILES {
            let path_k = format!("file[{idx}].path");
            let type_k = format!("file[{idx}].type");
            let flags_k = format!("file[{idx}].flags");
            let cab_k = format!("file[{idx}].cabname");
            let path_v = kv.get(&path_k);
            let type_v = kv.get(&type_k);
            let cab_v = kv.get(&cab_k);
            if path_v.is_none() && type_v.is_none() && cab_v.is_none() {
                break;
            }
            let file_type = type_v.and_then(|v| parse_u64_dec(v)).unwrap_or(0) as u32;
            let file_flags = kv
                .get(&flags_k)
                .and_then(|v| parse_u64_dec(v))
                .unwrap_or(0) as u32;
            let raw_path = path_v.map(|v| v.as_slice()).unwrap_or(&[]);
            let resolved_units = if let Some(rep_dir) = store_dir_for_files {
                if !raw_path.is_empty() && (file_flags & WER_FILE_FLAG_SKIP_REL_RESOLVE) == 0 {
                    let base = extract_basename_units(raw_path);
                    if !base.is_empty() {
                        join_path_units(rep_dir, base)
                    } else {
                        raw_path.to_vec()
                    }
                } else {
                    raw_path.to_vec()
                }
            } else {
                raw_path.to_vec()
            };
            parsed_files.push(WerReportFile {
                path: String::from_utf16_lossy(&resolved_units),
                _file_type: file_type,
                _flags: file_flags,
            });
        }

        // State[0..].Key / State[0..].Value (wer.dll 0x139c3 -> 0x29b4c -> WerpGetTextFromReport).
        let mut state_text = HashMap::new();
        for idx in 0..MAX_STATE_ENTRIES {
            let key_k = format!("state[{idx}].key");
            let Some(key_v) = kv.get(&key_k).filter(|v| !v.is_empty()) else {
                break;
            };
            let val_k = format!("state[{idx}].value");
            let val_v = kv.get(&val_k).map(|v| v.as_slice()).unwrap_or(&[]);
            let key_lc = String::from_utf16_lossy(key_v).to_ascii_lowercase();
            state_text.insert(key_lc, units_to_boxed_z(val_v));
        }

        let consent = kv
            .get("consent")
            .and_then(|v| parse_u64_dec(v))
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&c| c > 0 && c < WER_CONSENT_MAX)
            .unwrap_or(WER_CONSENT_NOT_ASKED);
        let upload_time = kv
            .get("uploadtime")
            .and_then(|v| parse_u64_dec(v))
            .map(FILETIME::from_u64);
        let bucket_id = kv
            .get("response.bucketid")
            .map(|v| String::from_utf16_lossy(v));

        let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        let report = st.reports.get_mut(&(h as usize)).ok_or(E_INVALIDARG)?;
        report.files.extend(parsed_files);
        report.submission.final_consent = consent;
        if let Some(ut) = upload_time {
            report.submission.upload_time = ut;
        }
        if let Some(bid) = bucket_id {
            report.submission.bucket_id = bid;
        }
        report.store.loaded = true;
        report.store.report_identifier = kv.get("reportidentifier")
            .filter(|id| id.len() == 36)
            .and_then(|id| String::from_utf16(id).ok());
        report.store.store_location = store_location;
        report.store.response_url = kv.get("response.autolaunch")
            .filter(|v| !v.is_empty())
            .or_else(|| kv.get("response.str").filter(|v| !v.is_empty()))
            .map(|v| units_to_boxed_z(v));
        report.store.store_type = store_type;
        report.store.state_text = state_text;
        report.sec_params.load_from_kv(kv);
        Ok(())
    })();

    if let Err(err) = populate {
        let _ = WerReportCloseHandle(h);
        return Err(err);
    }
    Ok(h)
}

// Only remove a flat store report and its declared attachments. Preflight the
// entire directory before removing anything; never recurse into unknown data.
unsafe fn delete_report_files(dir: &[u16], report: &[u16]) -> Result<(), HRESULT> {
    let kv = parse_wer_kv_bytes(&read_guest_wer_file(report)?)?;
    if !kv.contains_key("eventtype") {
        return Err(hresult_from_win32(ERROR_INVALID_DATA));
    }
    let mut allowed = std::collections::HashSet::new();
    for i in 0..MAX_REPORT_FILES {
        if let Some(path) = kv.get(&format!("file[{i}].path")) {
            allowed.insert(String::from_utf16_lossy(extract_basename_units(path)).to_ascii_lowercase());
        }
    }
    let search = units_to_vec_z(&join_path_units(dir, &[b'*' as u16]));
    let mut buf = [0u8; WIN32_FIND_DATAW_SIZE];
    let find = FindFirstFileW(search.as_ptr(), buf.as_mut_ptr());
    if find == INVALID_HANDLE_VALUE {
        return Err(hresult_from_win32(current_last_error_or(ERROR_FILE_NOT_FOUND)));
    }
    let mut files = Vec::new();
    let scan = loop {
        let name = find_data_name_units(&buf);
        if !is_dot_or_dotdot(&name) {
            if find_data_attrs(&buf) & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                break Err(E_INVALIDARG);
            }
            let key = String::from_utf16_lossy(&name).to_ascii_lowercase();
            if key != "report.wer" {
                if !allowed.remove(&key) || name.iter().any(|c| FORBIDDEN_KEY_CHARS.contains(c)) {
                    break Err(E_INVALIDARG);
                }
                files.push(units_to_vec_z(&join_path_units(dir, &name)));
            }
        }
        if FindNextFileW(find, buf.as_mut_ptr()) == FALSE {
            let err = current_last_error_or(ERROR_NO_MORE_FILES);
            break if err == ERROR_NO_MORE_FILES { Ok(()) } else { Err(hresult_from_win32(err)) };
        }
    };
    FindClose(find);
    scan?;
    for file in files.iter().map(Vec::as_slice).chain(std::iter::once(report)) {
        if DeleteFileW(file.as_ptr()) == FALSE {
            return Err(hresult_from_win32(current_last_error_or(ERROR_FILE_NOT_FOUND)));
        }
    }
    if RemoveDirectoryW(units_to_vec_z(dir).as_ptr()) == FALSE {
        return Err(hresult_from_win32(current_last_error_or(ERROR_PATH_NOT_FOUND)));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Exported guest-local report store, loader, text APIs
// ---------------------------------------------------------------------------

/// `WerpOpenMachineArchive` (`wer.dll` RVA `0x55200` -> `0x4f44c`).
///
/// Opens a handle to the guest-local machine archive store
/// (`%ALLUSERSPROFILE%\Microsoft\Windows\WER\ReportArchive`).
pub unsafe extern "win64" fn WerpOpenMachineArchive(phReportStore: *mut HANDLE) -> HRESULT {
    open_machine_store("ReportArchive", E_STORE_MACHINE_ARCHIVE, phReportStore)
}

/// `WerpOpenMachineQueue` (`wer.dll` RVA `0x55210`).
///
/// Opens a handle to the guest-local machine queue store
/// (`%ALLUSERSPROFILE%\Microsoft\Windows\WER\ReportQueue`).
pub unsafe extern "win64" fn WerpOpenMachineQueue(phReportStore: *mut HANDLE) -> HRESULT {
    open_machine_store("ReportQueue", E_STORE_MACHINE_QUEUE, phReportStore)
}

/// `WerpCloseStore` (`wer.dll` RVA `0x52510`).
///
/// Closes a guest-local report store handle. Safely ignores `NULL`,
/// `INVALID_HANDLE_VALUE`, and unknown/already-closed handles.
pub unsafe extern "win64" fn WerpCloseStore(hReportStore: HANDLE) {
    if !is_valid_store_ptr(hReportStore) {
        return;
    }
    let mut st = store58_state().lock().unwrap_or_else(|e| e.into_inner());
    st.stores.remove(&(hReportStore as usize));
}

/// `WerpEnumerateStoreStart` (`wer.dll` RVA `0x52990` -> `0x229a0`).
///
/// Resets enumeration state on `hReportStore` so the next call to
/// `WerpEnumerateStoreNext` rescans the guest store directory from index 0.
pub unsafe extern "win64" fn WerpEnumerateStoreStart(hReportStore: HANDLE) -> HRESULT {
    if !is_valid_store_ptr(hReportStore) {
        return E_INVALIDARG;
    }
    let mut st = store58_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(store) = st.stores.get_mut(&(hReportStore as usize)) else {
        return E_INVALIDARG;
    };
    store.enum_entries = None;
    store.enum_index = 0;
    S_OK
}

/// `WerpEnumerateStoreNext` (`wer.dll` RVA `0x528c0` -> `0x67da8`).
///
/// Returns the next report key in `hReportStore` as a `WER_STRING_HANDLE` in
/// `*phReportKey` (creating or reusing the handle). `phReportKey` may be `NULL`
/// to advance the cursor without retrieving the key. Returns
/// `HRESULT_FROM_WIN32(ERROR_NO_MORE_FILES)` (`0x80070012`) when exhausted.
pub unsafe extern "win64" fn WerpEnumerateStoreNext(
    hReportStore: HANDLE,
    phReportKey: *mut HANDLE,
) -> HRESULT {
    if !is_valid_store_ptr(hReportStore) {
        return E_INVALIDARG;
    }
    if !phReportKey.is_null() && !writable(phReportKey) {
        return E_INVALIDARG;
    }

    let id = hReportStore as usize;
    let needs_scan_root = {
        let st = store58_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.stores.get(&id) else {
            return E_INVALIDARG;
        };
        if store.enum_entries.is_none() {
            Some(store.root_path.clone())
        } else {
            None
        }
    };

    // Match wer.dll 0x528ee & 0x67dd7: ensure/clear WER_STRING before enumeration.
    if !phReportKey.is_null() {
        let hr = super::wer52::set_wer_string(phReportKey, vec![0u16].into_boxed_slice());
        if hr < 0 {
            return hr;
        }
    }

    if let Some(root_path) = needs_scan_root {
        let scanned = match scan_store_entries(&root_path) {
            Ok(v) => v,
            Err(hr) => return hr,
        };
        let mut st = store58_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.stores.get_mut(&id) else {
            return E_INVALIDARG;
        };
        if store.enum_entries.is_none() {
            store.enum_entries = Some(scanned);
            store.enum_index = 0;
        }
    }

    let next_key = {
        let mut st = store58_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.stores.get_mut(&id) else {
            return E_INVALIDARG;
        };
        let Some(entries) = store.enum_entries.as_ref() else {
            return E_INVALIDARG;
        };
        if store.enum_index >= entries.len() {
            return hresult_from_win32(ERROR_NO_MORE_FILES);
        }
        let item = entries[store.enum_index].clone();
        store.enum_index += 1;
        item
    };

    if !phReportKey.is_null() {
        let wide = to_wide_z(&next_key).into_boxed_slice();
        let hr = super::wer52::set_wer_string(phReportKey, wide);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

/// `WerpLoadReport` (`wer.dll` RVA `0x551a0` -> `0x4f054`).
///
/// Loads a local guest `Report.wer` file into a new `HREPORT` handle.
/// - When `hReportStore` is non-NULL, resolves `pwzReportKey` inside the store
///   and loads `<store_root>\<basename>\Report.wer`.
/// - When `hReportStore` is NULL, loads `pwzReportKey` directly as a guest
///   `Report.wer` file path.
pub unsafe extern "win64" fn WerpLoadReport(
    hReportStore: HANDLE,
    pwzReportKey: LPCWSTR,
    phReportHandle: *mut HANDLE,
    flags: u32,
    lock: BOOL,
) -> HRESULT {
    if !writable(phReportHandle) {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(phReportHandle, ptr::null_mut());
    if flags != 0 || lock != FALSE {
        return crate::types::E_NOTIMPL;
    }

    let Some(key_units) = wide_units(pwzReportKey, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };
    if key_units.is_empty() {
        return E_INVALIDARG;
    }

    let (wer_file_z, store_dir_for_files, store_location, store_type) = if !hReportStore.is_null() {
        if hReportStore == INVALID_HANDLE_VALUE {
            return E_INVALIDARG;
        }
        let (root_path, s_type) = {
            let st = store58_state().lock().unwrap_or_else(|e| e.into_inner());
            let Some(store) = st.stores.get(&(hReportStore as usize)) else {
                return E_INVALIDARG;
            };
            (store.root_path.clone(), store.store_type)
        };
        let report_dir = match resolve_report_path(&root_path, &key_units) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        let wer_name: Vec<u16> = "Report.wer".encode_utf16().collect();
        let wer_path_z = units_to_vec_z(&join_path_units(&report_dir, &wer_name));
        // Matches reference wer.dll: MQ_LoadReport (0x6663d) calls SetStoreLocation
        // with the report directory; MA_LoadReport (0x65bfc) leaves store_location empty.
        let loc = if matches!(s_type, E_STORE_MACHINE_QUEUE | super::archive271::E_STORE_USER_QUEUE) {
            Some(units_to_boxed_z(&report_dir))
        } else {
            None
        };
        (wer_path_z, Some(report_dir), loc, s_type)
    } else {
        (units_to_vec_z(&key_units), None, None, 0)
    };

    let raw = match read_guest_wer_file(&wer_file_z) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let kv = match parse_wer_kv_bytes(&raw) {
        Ok(m) => m,
        Err(hr) => return hr,
    };

    let h = match build_report_from_kv(
        &kv,
        store_dir_for_files.as_deref(),
        store_location,
        store_type,
    ) {
        Ok(handle) => handle,
        Err(hr) => return hr,
    };
    ptr::write_unaligned(phReportHandle, h);
    S_OK
}

/// `WerpGetStoreLocation` (`wer.dll` RVA `0x54150`).
///
/// Queries the guest store directory path associated with `hReportHandle`.
/// - Returns `S_FALSE` (`1`) when the report has no store location.
/// - Returns `HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER)` (`0x8007007A`) and
///   writes the required length (including NUL) to `*pcchStorePath` when
///   `pwzStorePath` is `NULL` or `*pcchStorePath` is too small.
pub unsafe extern "win64" fn WerpGetStoreLocation(
    hReportHandle: HANDLE,
    pwzStorePath: LPWSTR,
    pcchStorePath: *mut u32,
) -> HRESULT {
    if hReportHandle.is_null() || !writable(pcchStorePath) {
        return E_INVALIDARG;
    }
    let loc_units = {
        let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(report) = st.reports.get(&(hReportHandle as usize)) else {
            return E_INVALIDARG;
        };
        match report.store.store_location.as_ref() {
            Some(w) if w.len() > 1 => Some(w.clone()),
            _ => None,
        }
    };

    let Some(loc_z) = loc_units else {
        return S_FALSE;
    };
    let needed = loc_z.len() as u32; // includes NUL
    let cap = ptr::read_unaligned(pcchStorePath);
    if pwzStorePath.is_null() || needed > cap {
        ptr::write_unaligned(pcchStorePath, needed);
        return hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
    }
    if inaccessible(pwzStorePath as usize, (needed as usize) * 2, true).is_some() {
        return E_INVALIDARG;
    }
    for (i, &ch) in loc_z.iter().enumerate() {
        ptr::write_unaligned(pwzStorePath.add(i), ch);
    }
    S_OK
}

/// `WerpGetStoreType` (`wer.dll` RVA `0x54530`).
///
/// Queries the store type (`E_STORE_MACHINE_ARCHIVE = 2`,
/// `E_STORE_MACHINE_QUEUE = 3`) of a report with an associated store location.
/// Returns `HRESULT_FROM_WIN32(ERROR_INVALID_STATE)` (`0x8007139F`) when the
/// report has no store location.
pub unsafe extern "win64" fn WerpGetStoreType(
    hReportHandle: HANDLE,
    pStoreType: *mut u32,
) -> HRESULT {
    if hReportHandle.is_null() || !writable(pStoreType) {
        return E_INVALIDARG;
    }
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    if report
        .store
        .store_location
        .as_ref()
        .map_or(true, |w| w.len() <= 1)
    {
        return hresult_from_win32(ERROR_INVALID_STATE);
    }
    ptr::write_unaligned(pStoreType, report.store.store_type);
    S_OK
}

/// `WerpDeleteReport` (`wer.dll` RVA `0x52820` -> `0x66f8c`).
///
/// Deletes the guest-local report directory identified by `pwzReportKey` from
/// `hReportStore` after validating key safety and confirming `Report.wer`
/// exists inside the target directory.
pub unsafe extern "win64" fn WerpDeleteReport(
    hReportStore: HANDLE,
    pwzReportKey: LPCWSTR,
) -> HRESULT {
    if !is_valid_store_ptr(hReportStore) {
        return E_INVALIDARG;
    }
    let Some(key_units) = wide_units(pwzReportKey, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };
    if key_units.is_empty() {
        return E_INVALIDARG;
    }

    let root_path = {
        let st = store58_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(store) = st.stores.get(&(hReportStore as usize)) else {
            return E_INVALIDARG;
        };
        store.root_path.clone()
    };

    let report_dir = match resolve_report_path(&root_path, &key_units) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let dir_z = units_to_vec_z(&report_dir);
    let attrs = GetFileAttributesW(dir_z.as_ptr());
    if attrs == INVALID_FILE_ATTRIBUTES {
        return hresult_from_win32(current_last_error_or(ERROR_PATH_NOT_FOUND));
    }
    if (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 || (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return hresult_from_win32(ERROR_PATH_NOT_FOUND);
    }

    // Match wer.dll 0x6707f: target directory must contain Report.wer.
    let wer_name: Vec<u16> = "Report.wer".encode_utf16().collect();
    let wer_z = units_to_vec_z(&join_path_units(&report_dir, &wer_name));
    if GetFileAttributesW(wer_z.as_ptr()) == INVALID_FILE_ATTRIBUTES {
        return hresult_from_win32(current_last_error_or(ERROR_FILE_NOT_FOUND));
    }

    match delete_report_files(&report_dir, &wer_z) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

/// `WerpGetTextFromReport` (`wer.dll` RVA `0x54600` -> `0x38c18`).
///
/// Looks up a case-insensitive `State[i].Key` entry loaded from `Report.wer` on
/// `hReportHandle`. `ppwzValue` is optional (`NULL` checks presence only).
/// Returns `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)` (`0x80070490`) when absent.
pub unsafe extern "win64" fn WerpGetTextFromReport(
    hReportHandle: HANDLE,
    pwzKey: LPCWSTR,
    ppwzValue: *mut LPCWSTR,
) -> HRESULT {
    if !ppwzValue.is_null() && !writable(ppwzValue) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() {
        return E_INVALIDARG;
    }
    let Some(key_units) = wide_units(pwzKey, super::param168::MAX_CSTRING_LEN + 1) else {
        return E_INVALIDARG;
    };
    let key_lc = String::from_utf16_lossy(&key_units).to_ascii_lowercase();

    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    let Some(val) = report.store.state_text.get(&key_lc) else {
        return hresult_from_win32(ERROR_NOT_FOUND);
    };
    if !ppwzValue.is_null() {
        ptr::write_unaligned(ppwzValue, val.as_ptr());
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::{
        WerpDestroyWerString, WerpGetBucketId, WerpGetDynamicParameter, WerpGetEventType,
        WerpGetFileByIndex, WerpGetNumFiles, WerpGetNumSigParams, WerpGetReportFinalConsent,
        WerpGetReportFlags, WerpGetReportInformation, WerpGetReportTime, WerpGetReportType,
        WerpGetSigParamByIndex, WerpGetUIParamByIndex, WerpGetUploadTime, WerpGetWerStringData,
        WER_REPORT_APPLICATION_CRASH,
    };
    use super::*;
    use crate::kernel32::file::{CreateDirectoryW, GetTempPathW, WriteFile};
    use crate::strings::from_wide;
    use crate::types::TRUE;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;

    struct AllUsersEnvGuard(Option<String>);

    impl AllUsersEnvGuard {
        fn set(val: &str) -> Self {
            let prev = crate::process::get_env("ALLUSERSPROFILE");
            crate::process::set_env("ALLUSERSPROFILE", Some(val));
            Self(prev)
        }
    }

    impl Drop for AllUsersEnvGuard {
        fn drop(&mut self) {
            crate::process::set_env("ALLUSERSPROFILE", self.0.as_deref());
        }
    }

    fn utf16le_bytes(text: &str, with_bom: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if with_bom {
            out.extend_from_slice(&0xFEFFu16.to_le_bytes());
        }
        for u in text.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    unsafe fn mkdir_p(base: &str, rel_parts: &[&str]) -> String {
        let mut cur = base.trim_end_matches('\\').to_string();
        let cur_z = to_wide_z(&cur);
        let _ = CreateDirectoryW(cur_z.as_ptr(), ptr::null_mut());
        for part in rel_parts {
            cur.push('\\');
            cur.push_str(part);
            let z = to_wide_z(&cur);
            let _ = CreateDirectoryW(z.as_ptr(), ptr::null_mut());
        }
        cur
    }

    unsafe fn write_bytes_file(path: &str, data: &[u8]) {
        let z = to_wide_z(path);
        let fh = CreateFileW(
            z.as_ptr(),
            GENERIC_WRITE,
            0,
            ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        assert_ne!(fh, INVALID_HANDLE_VALUE);
        let mut written = 0u32;
        assert_eq!(
            WriteFile(
                fh,
                data.as_ptr().cast(),
                data.len() as u32,
                &mut written,
                ptr::null_mut()
            ),
            TRUE
        );
        assert_eq!(written as usize, data.len());
        assert_eq!(CloseHandle(fh), TRUE);
    }

    unsafe fn make_temp_root(tag: &str) -> (String, crate::path::tests::TempMount) {
        let mut tmp = [0u16; 512];
        let n = GetTempPathW(tmp.len() as u32, tmp.as_mut_ptr());
        assert!(n > 0);
        let base = from_wide(tmp.as_ptr());
        let mount = crate::path::tests::temp_mount(&base);
        let root = format!("{}\\{tag}", base.trim_end_matches('\\'));
        let root_z = to_wide_z(&root);
        let _ = CreateDirectoryW(root_z.as_ptr(), ptr::null_mut());
        (root, mount)
    }

    #[test]
    fn exports_present_in_wer_table_store58() {
        for sym in [
            "WerpOpenMachineArchive",
            "WerpOpenMachineQueue",
            "WerpCloseStore",
            "WerpEnumerateStoreStart",
            "WerpEnumerateStoreNext",
            "WerpLoadReport",
            "WerpGetStoreLocation",
            "WerpGetStoreType",
            "WerpDeleteReport",
            "WerpGetTextFromReport",
        ] {
            assert!(
                crate::lookup("wer.dll", sym).is_some(),
                "missing wer.dll!{sym}"
            );
        }
    }

    #[test]
    fn machine_queue_and_archive_enum_load_query_delete() {
        unsafe {
            let (root, _mount) = make_temp_root("wer_store58_unit_a");
            let _env = AllUsersEnvGuard::set(&root);

            let q_rep1 = mkdir_p(
                &root,
                &[
                    "Microsoft",
                    "Windows",
                    "WER",
                    "ReportQueue",
                    "AppCrash_demo.exe_1111_2222_3333",
                ],
            );
            let q_rep2 = mkdir_p(
                &root,
                &[
                    "Microsoft",
                    "Windows",
                    "WER",
                    "ReportQueue",
                    "AppCrash_demo.exe_4444_5555_6666",
                ],
            );
            let _q_ignored = mkdir_p(
                &root,
                &["Microsoft", "Windows", "WER", "ReportQueue", "not_a_report"],
            );
            let a_rep1 = mkdir_p(
                &root,
                &[
                    "Microsoft",
                    "Windows",
                    "WER",
                    "ReportArchive",
                    "AppHang_arch.exe_aa_bb_cc",
                ],
            );

            let wer1 = concat!(
                "Version=1\r\n",
                "EventType=APPCRASH\r\n",
                "EventTime=133500000000000000\r\n",
                "ReportType=2\r\n",
                "Consent=2\r\n",
                "UploadTime=133500000001234567\r\n",
                "ReportFlags=537407744\r\n", // 0x20083100
                "FriendlyEventName=Stopped working\r\n",
                "ConsentKey=APPCRASH\r\n",
                "AppName=demo.exe\r\n",
                "AppPath=C:\\App\\demo.exe\r\n",
                "ReportDescription=Synthetic guest crash\r\n",
                "Response.BucketId=bucket_58_local\r\n",
                "Sig[0].Name=Application Name\r\n",
                "Sig[0].Value=demo.exe\r\n",
                "Sig[1].Name=Fault Module\r\n",
                "Sig[1].Value=core.dll\r\n",
                "DynamicSig[22].Name=CustomTag\r\n",
                "DynamicSig[22].Value=TagVal58\r\n",
                "UI[1]=Custom Header\r\n",
                "File[0].Type=5\r\n",
                "File[0].Flags=0\r\n",
                "File[0].Path=C:\\orig\\diag.log\r\n",
                "State[0].Key=SessionNote\r\n",
                "State[0].Value=LocalState58\r\n",
            );
            write_bytes_file(&format!("{q_rep1}\\Report.wer"), &utf16le_bytes(wer1, true));
            write_bytes_file(&format!("{q_rep1}\\diag.log"), b"LOG-58");

            let wer2 = "Version=1\r\nEventType=BEX64\r\nReportType=2\r\nResponse.Str=https://example.invalid/original\r\n";
            write_bytes_file(&format!("{q_rep2}\\Report.wer"), &utf16le_bytes(wer2, false));

            let wer_arch = "Version=1\r\nEventType=AppHangB1\r\nReportType=3\r\nState[0].Key=ArchKey\r\nState[0].Value=ArchVal\r\n";
            write_bytes_file(
                &format!("{a_rep1}\\Report.wer"),
                &utf16le_bytes(wer_arch, true),
            );

            // Open machine queue with unaligned out-pointer.
            let mut hq_raw = [0xCCu8; std::mem::size_of::<HANDLE>() + 2];
            assert_eq!(
                WerpOpenMachineQueue(hq_raw.as_mut_ptr().add(1).cast()),
                S_OK
            );
            let hq = ptr::read_unaligned(hq_raw.as_ptr().add(1).cast::<HANDLE>());
            assert!(!hq.is_null());
            assert_eq!(WerpOpenMachineQueue(ptr::null_mut()), E_INVALIDARG);

            assert_eq!(WerpEnumerateStoreStart(hq), S_OK);
            assert_eq!(WerpEnumerateStoreStart(ptr::null_mut()), E_INVALIDARG);
            assert_eq!(WerpEnumerateStoreStart(INVALID_HANDLE_VALUE), E_INVALIDARG);

            let mut hkey: HANDLE = ptr::null_mut();
            let mut found = Vec::new();
            loop {
                let hr = WerpEnumerateStoreNext(hq, &mut hkey);
                if hr == hresult_from_win32(ERROR_NO_MORE_FILES) {
                    break;
                }
                assert_eq!(hr, S_OK);
                assert!(!hkey.is_null());
                let ptr_w = WerpGetWerStringData(hkey);
                assert!(!ptr_w.is_null());
                found.push(from_wide(ptr_w));
            }
            assert_eq!(found.len(), 2);
            assert!(found.iter().any(|k| k.ends_with("AppCrash_demo.exe_1111_2222_3333")));
            assert!(found.iter().any(|k| k.ends_with("AppCrash_demo.exe_4444_5555_6666")));
            WerpDestroyWerString(&mut hkey);
            assert!(hkey.is_null());

            // NULL phReportKey advances enumeration cleanly.
            assert_eq!(WerpEnumerateStoreStart(hq), S_OK);
            assert_eq!(WerpEnumerateStoreNext(hq, ptr::null_mut()), S_OK);
            assert_eq!(WerpEnumerateStoreNext(hq, ptr::null_mut()), S_OK);
            assert_eq!(
                WerpEnumerateStoreNext(hq, ptr::null_mut()),
                hresult_from_win32(ERROR_NO_MORE_FILES)
            );

            // Load report 1 from queue store and verify all metadata getters.
            let key1_z = to_wide_z(&q_rep1);
            let mut hrep: HANDLE = ptr::null_mut();
            assert_eq!(WerpLoadReport(hq, key1_z.as_ptr(), &mut hrep, 0, FALSE), S_OK);
            assert!(!hrep.is_null());

            let mut ev_ptr: LPCWSTR = ptr::null();
            assert_eq!(WerpGetEventType(hrep, &mut ev_ptr), S_OK);
            assert_eq!(from_wide(ev_ptr), "APPCRASH");

            let mut rtype = 0u32;
            assert_eq!(WerpGetReportType(hrep, &mut rtype), S_OK);
            assert_eq!(rtype, WER_REPORT_APPLICATION_CRASH);

            let mut rflags = 0u32;
            assert_eq!(WerpGetReportFlags(hrep, &mut rflags), S_OK);
            assert_eq!(rflags, LOADED_REPORT_FLAGS_MASK);

            let mut rtime = FILETIME::default();
            assert_eq!(WerpGetReportTime(hrep, &mut rtime), S_OK);
            assert_eq!(rtime.to_u64(), 133_500_000_000_000_000);

            let mut consent = 0u32;
            assert_eq!(WerpGetReportFinalConsent(hrep, &mut consent), S_OK);
            assert_eq!(consent, 2);

            let mut utime = FILETIME::default();
            assert_eq!(WerpGetUploadTime(hrep, &mut utime), S_OK);
            assert_eq!(utime.to_u64(), 133_500_000_001_234_567);

            let mut hbucket: HANDLE = ptr::null_mut();
            assert_eq!(WerpGetBucketId(hrep, &mut hbucket), S_OK);
            assert_eq!(from_wide(WerpGetWerStringData(hbucket)), "bucket_58_local");
            WerpDestroyWerString(&mut hbucket);

            let mut info_ptr: *mut WER_REPORT_INFORMATION = ptr::null_mut();
            assert_eq!(WerpGetReportInformation(hrep, &mut info_ptr), S_OK);
            assert!(!info_ptr.is_null());
            assert_eq!(from_wide((*info_ptr).wzApplicationName.as_ptr()), "demo.exe");
            assert_eq!(
                from_wide((*info_ptr).wzFriendlyEventName.as_ptr()),
                "Stopped working"
            );

            let mut nsig = 0u32;
            assert_eq!(WerpGetNumSigParams(hrep, &mut nsig), S_OK);
            assert_eq!(nsig, 2);
            let mut sval: LPCWSTR = ptr::null();
            let mut sname: LPCWSTR = ptr::null();
            assert_eq!(WerpGetSigParamByIndex(hrep, 1, &mut sval, &mut sname), S_OK);
            assert_eq!(from_wide(sname), "Fault Module");
            assert_eq!(from_wide(sval), "core.dll");

            let mut dname: LPCWSTR = ptr::null();
            let mut dval: LPCWSTR = ptr::null();
            assert_eq!(WerpGetDynamicParameter(hrep, 22, &mut dname, &mut dval), S_OK);
            assert_eq!(from_wide(dname), "CustomTag");
            assert_eq!(from_wide(dval), "TagVal58");

            let mut uival: LPCWSTR = ptr::null();
            assert_eq!(WerpGetUIParamByIndex(hrep, 1, &mut uival), S_OK);
            assert_eq!(from_wide(uival), "Custom Header");

            let mut nfiles = 0u32;
            assert_eq!(WerpGetNumFiles(hrep, &mut nfiles), S_OK);
            assert_eq!(nfiles, 1);
            let mut fpath: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetFileByIndex(
                    hrep,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut fpath,
                    ptr::null_mut()
                ),
                S_OK
            );
            assert_eq!(from_wide(fpath), format!("{q_rep1}\\diag.log"));

            // Store location & type on MachineQueue report.
            let mut cch = 0u32;
            assert_eq!(
                WerpGetStoreLocation(hrep, ptr::null_mut(), &mut cch),
                hresult_from_win32(ERROR_INSUFFICIENT_BUFFER)
            );
            assert_eq!(cch as usize, q_rep1.encode_utf16().count() + 1);
            let mut loc_buf = vec![0u16; cch as usize];
            assert_eq!(WerpGetStoreLocation(hrep, loc_buf.as_mut_ptr(), &mut cch), S_OK);
            assert_eq!(from_wide(loc_buf.as_ptr()), q_rep1);

            let mut stype = 0u32;
            assert_eq!(WerpGetStoreType(hrep, &mut stype), S_OK);
            assert_eq!(stype, E_STORE_MACHINE_QUEUE);

            // State text (case-insensitive) & optional NULL output.
            let sk_z = to_wide_z("sessionnote");
            let mut tval: LPCWSTR = ptr::null();
            assert_eq!(WerpGetTextFromReport(hrep, sk_z.as_ptr(), &mut tval), S_OK);
            assert_eq!(from_wide(tval), "LocalState58");
            assert_eq!(
                WerpGetTextFromReport(hrep, sk_z.as_ptr(), ptr::null_mut()),
                S_OK
            );
            let miss_z = to_wide_z("NoSuchStateKey");
            assert_eq!(
                WerpGetTextFromReport(hrep, miss_z.as_ptr(), &mut tval),
                hresult_from_win32(ERROR_NOT_FOUND)
            );

            assert_eq!(WerReportCloseHandle(hrep), S_OK);

            // MachineArchive open, enum, load (store_location empty -> S_FALSE / ERROR_INVALID_STATE).
            let mut ha: HANDLE = ptr::null_mut();
            assert_eq!(WerpOpenMachineArchive(&mut ha), S_OK);
            let mut ha_key: HANDLE = ptr::null_mut();
            assert_eq!(WerpEnumerateStoreNext(ha, &mut ha_key), S_OK);
            let ak_str = from_wide(WerpGetWerStringData(ha_key));
            assert!(ak_str.ends_with("AppHang_arch.exe_aa_bb_cc"));
            assert_eq!(
                WerpEnumerateStoreNext(ha, &mut ha_key),
                hresult_from_win32(ERROR_NO_MORE_FILES)
            );
            WerpDestroyWerString(&mut ha_key);

            let ak_z = to_wide_z(&ak_str);
            let mut harch: HANDLE = ptr::null_mut();
            assert_eq!(WerpLoadReport(ha, ak_z.as_ptr(), &mut harch, 0, FALSE), S_OK);
            assert_eq!(WerpGetStoreLocation(harch, ptr::null_mut(), &mut cch), S_FALSE);
            assert_eq!(
                WerpGetStoreType(harch, &mut stype),
                hresult_from_win32(ERROR_INVALID_STATE)
            );
            let arch_k = to_wide_z("ARCHKEY");
            let mut arch_v: LPCWSTR = ptr::null();
            assert_eq!(WerpGetTextFromReport(harch, arch_k.as_ptr(), &mut arch_v), S_OK);
            assert_eq!(from_wide(arch_v), "ArchVal");
            assert_eq!(WerReportCloseHandle(harch), S_OK);

            // Direct file load (hReportStore == NULL).
            let direct_z = to_wide_z(&format!("{q_rep2}\\Report.wer"));
            let mut hdir: HANDLE = ptr::null_mut();
            assert_eq!(
                WerpLoadReport(ptr::null_mut(), direct_z.as_ptr(), &mut hdir, 0, FALSE),
                S_OK
            );
            assert_eq!(WerpGetEventType(hdir, &mut ev_ptr), S_OK);
            assert_eq!(from_wide(ev_ptr), "BEX64");
            write_bytes_file(&format!("{q_rep2}\\Report.wer"), &utf16le_bytes(
                &wer2.replace("original", "replacement"), false,
            ));
            let mut url = ptr::null();
            assert_eq!(crate::misc::wer::WerpGetResponseUrl(hdir, &mut url), S_OK);
            assert_eq!(from_wide(url), "https://example.invalid/original");
            assert_eq!(WerpGetStoreLocation(hdir, ptr::null_mut(), &mut cch), S_FALSE);
            assert_eq!(WerReportCloseHandle(hdir), S_OK);

            // Key traversal rejection & genuine report deletion.
            let bad_short = to_wide_z("short");
            assert_eq!(WerpDeleteReport(hq, bad_short.as_ptr()), E_INVALIDARG);
            let bad_star = to_wide_z("AppCrash_bad*key_1234");
            assert_eq!(WerpDeleteReport(hq, bad_star.as_ptr()), E_INVALIDARG);
            let other = format!("{q_rep1}\\unrelated.txt");
            write_bytes_file(&other, b"unrelated");
            assert_eq!(WerpDeleteReport(hq, key1_z.as_ptr()), E_INVALIDARG);
            assert_ne!(DeleteFileW(to_wide_z(&other).as_ptr()), FALSE);
            assert_eq!(WerpDeleteReport(hq, key1_z.as_ptr()), S_OK);
            assert_eq!(GetFileAttributesW(key1_z.as_ptr()), INVALID_FILE_ATTRIBUTES);

            // Re-enumerate confirms only 1 report remains in queue.
            assert_eq!(WerpEnumerateStoreStart(hq), S_OK);
            assert_eq!(WerpEnumerateStoreNext(hq, ptr::null_mut()), S_OK);
            assert_eq!(
                WerpEnumerateStoreNext(hq, ptr::null_mut()),
                hresult_from_win32(ERROR_NO_MORE_FILES)
            );

            WerpCloseStore(ha);
            WerpCloseStore(hq);
            WerpCloseStore(hq); // double close safe
            WerpCloseStore(ptr::null_mut());
            WerpCloseStore(INVALID_HANDLE_VALUE);
            assert_eq!(WerpEnumerateStoreStart(hq), E_INVALIDARG);
            assert_eq!(WerpEnumerateStoreNext(hq, ptr::null_mut()), E_INVALIDARG);

            // Cleanup temp tree.
            for dir in [&q_rep2, &a_rep1] {
                DeleteFileW(to_wide_z(&format!("{dir}\\Report.wer")).as_ptr());
                RemoveDirectoryW(to_wide_z(dir).as_ptr());
            }
            RemoveDirectoryW(to_wide_z(&_q_ignored).as_ptr());
            for sub in [r"\Microsoft\Windows\WER\ReportQueue", r"\Microsoft\Windows\WER\ReportArchive",
                        r"\Microsoft\Windows\WER", r"\Microsoft\Windows", r"\Microsoft", ""] {
                RemoveDirectoryW(to_wide_z(&format!("{root}{sub}")).as_ptr());
            }
        }
    }
}
