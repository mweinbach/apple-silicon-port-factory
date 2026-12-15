//! Guest-local `wer.dll` report metadata and file/parameter helpers.
//!
//! Verified via read-only `llvm-objdump -p` and `-d --no-show-raw-insn` against
//! the Microsoft x64 `wer.dll` reference binary (18 exports):
//! - Event & report header metadata: `WerpGetEventType`, `WerpSetEventName`,
//!   `WerpGetReportType`, `WerpGetReportFlags`, `WerpSetReportFlags`,
//!   `WerpGetReportInformation`, `WerpSetReportInformation`,
//!   `WerpGetReportTime`, `WerpSetReportTime`.
//! - Signature, UI, and dynamic parameters: `WerpGetNumSigParams`,
//!   `WerpGetSigParamByIndex`, `WerpGetUIParamByIndex`,
//!   `WerpSetDynamicParameter`, `WerpGetDynamicParameter`.
//! - Guest-local file list helpers: `WerpAddFile`, `WerpGetNumFiles`,
//!   `WerpGetFileByIndex`, `WerpGetFilePathByIndex`.
//!
//! Scope and limits:
//! - Operates strictly on guest-local `HREPORT` handles created by
//!   `WerReportCreate` and guest-virtual filesystem/environment state.
//! - Zero host reporting, store enumeration/archiving/deletion, network
//!   uploading, consent policy reads, or sysprep/admin operations.
//! - Unverified or host/upload-only `wer.dll` Wine 12 entries remain withheld.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use std::collections::HashMap;
use std::ptr;

use crate::kernel32::file::{GetFileAttributesW, GetFullPathNameW, INVALID_FILE_ATTRIBUTES};
use crate::kernel32::process::{is_self, ExpandEnvironmentStringsW};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::err::{
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_NOT_FOUND, ERROR_NOT_SUPPORTED,
};
use crate::types::{E_FAIL, E_INVALIDARG, FILETIME, HANDLE, HRESULT, LPCWSTR, S_OK};

use super::{
    hresult_from_win32, wer_state, WerReportFile, WER_MAX_PARAM_COUNT, WER_REPORT_INFORMATION,
};

const DISP_E_BADINDEX: HRESULT = 0x8002_000Bu32 as i32;
const WC_E_NAMECHARACTER: HRESULT = 0xC00C_EE2Bu32 as i32;

const WER_REPORT_INFO_V1_SIZE: usize = 0x898;
const WER_REPORT_INFO_V2_SIZE: usize = 0x8A0;
const WER_REPORT_INFO_V3_SIZE: usize = 0x9A0;
const WER_REPORT_INFO_V4_SIZE: usize = 0x9C0;
const WER_REPORT_INFO_V5_SIZE: usize = 0x9C8;

const WER_MAX_EVENT_NAME_LEN: usize = 64;
const WER_UI_PARAM_MAX_ID: u32 = 10;
const WER_MAX_DYNAMIC_SET_PARAMS: u32 = 32;
const WER_DYNAMIC_USER_OFFSET: usize = 22;
const WER_MAX_DYNAMIC_GET_PARAMS: u32 = 54;
const WER_MAX_DYNAMIC_NAME_LEN: usize = 128;

const WER_FILE_TYPE_HEAPDUMP_I32: i32 = 3;
const WER_FILE_TYPE_USER_DOCUMENT_I32: i32 = 4;
const WER_FILE_TYPE_INTERNAL_10: i32 = 10;
const WER_FILE_TYPE_MAX_WERP: i32 = 11;
const WER_FILE_TYPE_IN_MEMORY_12: u32 = 12;

const WER_FILE_FLAG_AUTO_BIT16: u32 = 0x0001_0000;
const WER_FILE_FLAG_SKIP_EXISTENCE_A: u32 = 0x0010_0000;
const WER_FILE_FLAG_SKIP_EXISTENCE_B: u32 = 0x0400_0000;
const FILE_ATTRIBUTE_ENCRYPTED: u32 = 0x0000_4000;

const MAX_WIDE_SCAN: usize = 32768;

static EMPTY_WIDE_Z: [u16; 1] = [0];

// Byte offsets inside WER_REPORT_INFORMATION (V1..V5 share offsets 0..0x898).
const INFO_OFF_HPROCESS: usize = 0x008;
const INFO_OFF_CONSENT_KEY: usize = 0x010;
const INFO_OFF_FRIENDLY_NAME: usize = 0x090;
const INFO_OFF_APP_NAME: usize = 0x190;
const INFO_OFF_APP_PATH: usize = 0x290;
const INFO_OFF_DESCRIPTION: usize = 0x498;
const INFO_LEN_CONSENT_KEY: usize = 64;
const INFO_LEN_FRIENDLY_NAME: usize = 128;
const INFO_LEN_APP_NAME: usize = 128;
const INFO_LEN_APP_PATH: usize = 260;
const INFO_LEN_DESCRIPTION: usize = 512;

const _: () = assert!(std::mem::size_of::<WER_REPORT_INFORMATION>() == WER_REPORT_INFO_V2_SIZE);

#[repr(C, align(8))]
struct ReportInfoV5Buf([u8; WER_REPORT_INFO_V5_SIZE]);

impl ReportInfoV5Buf {
    fn zeroed_box() -> Box<Self> {
        let mut b = Box::new(Self([0u8; WER_REPORT_INFO_V5_SIZE]));
        b.0[0..4].copy_from_slice(&(WER_REPORT_INFO_V5_SIZE as u32).to_le_bytes());
        b
    }
}

struct CachedWide {
    text: String,
    wide: Box<[u16]>,
}

impl CachedWide {
    fn from_str(s: &str) -> Self {
        Self {
            text: s.to_owned(),
            wide: to_wide_z(s).into_boxed_slice(),
        }
    }

    fn from_units(units: &[u16]) -> Self {
        let mut v = Vec::with_capacity(units.len() + 1);
        v.extend_from_slice(units);
        v.push(0);
        Self {
            text: String::from_utf16_lossy(units),
            wide: v.into_boxed_slice(),
        }
    }

    fn update_if_changed(&mut self, s: &str) -> LPCWSTR {
        if self.text != s {
            self.text.clear();
            self.text.push_str(s);
            self.wide = to_wide_z(s).into_boxed_slice();
        }
        self.wide.as_ptr()
    }
}

struct RetailFileEntry {
    file_type: u32,
    flags: u32,
    display_name_w: Box<[u16]>,
    path_w: Box<[u16]>,
    cab_name_w: Box<[u16]>,
}

struct DynamicParamEntry {
    name_w: Box<[u16]>,
    value_w: Box<[u16]>,
}

pub(super) struct RetailReportExt {
    event_type: Option<CachedWide>,
    pub(super) report_flags: u32,
    report_time: FILETIME,
    report_info: Box<ReportInfoV5Buf>,
    sig_param_cache: [Option<(CachedWide, CachedWide)>; WER_MAX_PARAM_COUNT as usize],
    ui_param_cache: HashMap<u32, CachedWide>,
    dynamic_params: Vec<Option<DynamicParamEntry>>,
    files: HashMap<usize, RetailFileEntry>,
}

impl RetailReportExt {
    pub(super) fn new() -> Self {
        let mut dynamic_params = Vec::with_capacity(WER_MAX_DYNAMIC_GET_PARAMS as usize);
        for _ in 0..WER_MAX_DYNAMIC_GET_PARAMS {
            dynamic_params.push(None);
        }
        Self {
            event_type: None,
            report_flags: 0,
            report_time: FILETIME::default(),
            report_info: ReportInfoV5Buf::zeroed_box(),
            sig_param_cache: std::array::from_fn(|_| None),
            ui_param_cache: HashMap::new(),
            dynamic_params,
            files: HashMap::new(),
        }
    }
}

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, std::mem::size_of::<T>(), true).is_none()
}

fn wide_units(p: LPCWSTR, max_units: usize) -> Option<Vec<u16>> {
    let bytes = read_terminated_bytes::<2>(p as usize, max_units).ok()?;
    Some(
        bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect(),
    )
}

/// XML 1.0 character validity check matching `wer.dll` `0x1800609e4`.
/// Rejects control code points `< 0x20` other than `\t` (0x09), `\n` (0x0A),
/// `\r` (0x0D), as well as `0xFFFE` and `0xFFFF`.
fn has_invalid_xml_char(units: &[u16]) -> bool {
    units
        .iter()
        .any(|&c| (c <= 0x1F && ((0xFFFF_D9FFu32 >> (c as u32)) & 1) != 0) || c >= 0xFFFE)
}

fn is_ascii_ws_u16(c: u16) -> bool {
    matches!(c, 0x0020 | 0x0009 | 0x000A | 0x000D)
}

fn trim_wide_ws(units: &[u16]) -> &[u16] {
    let start = units
        .iter()
        .position(|&c| !is_ascii_ws_u16(c))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|&c| !is_ascii_ws_u16(c))
        .map(|i| i + 1)
        .unwrap_or(start);
    &units[start..end]
}

/// Extract basename after the last `\`, `/`, or `:` (matches `wer.dll` `0x180037864`).
fn extract_filename_units(units: &[u16]) -> &[u16] {
    match units
        .iter()
        .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16)
    {
        Some(pos) => &units[pos + 1..],
        None => units,
    }
}

fn units_to_boxed_z(units: &[u16]) -> Box<[u16]> {
    let mut v = Vec::with_capacity(units.len() + 1);
    v.extend_from_slice(units);
    v.push(0);
    v.into_boxed_slice()
}

fn force_nul_unit(buf: &mut [u8], byte_off: usize, max_units: usize) {
    let off = byte_off + (max_units - 1) * 2;
    buf[off..off + 2].copy_from_slice(&0u16.to_le_bytes());
}

fn read_wide_field_to_string(buf: &[u8], byte_off: usize, max_units: usize) -> String {
    let mut units = Vec::with_capacity(max_units);
    for i in 0..max_units {
        let off = byte_off + i * 2;
        let ch = u16::from_le_bytes([buf[off], buf[off + 1]]);
        if ch == 0 {
            break;
        }
        units.push(ch);
    }
    String::from_utf16_lossy(&units)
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

unsafe fn expand_guest_env_wide(raw_z: &[u16]) -> Result<Vec<u16>, HRESULT> {
    let needed = ExpandEnvironmentStringsW(raw_z.as_ptr(), ptr::null_mut(), 0);
    if needed == 0 {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_INVALID_PARAMETER,
        )));
    }
    let mut buf = vec![0u16; needed as usize];
    let written = ExpandEnvironmentStringsW(raw_z.as_ptr(), buf.as_mut_ptr(), needed);
    if written == 0 || written > needed {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_INVALID_PARAMETER,
        )));
    }
    let actual_len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    buf.truncate(actual_len);
    buf.push(0);
    Ok(buf)
}

unsafe fn resolve_guest_full_path_wide(expanded_z: &[u16]) -> Result<Vec<u16>, HRESULT> {
    let needed = GetFullPathNameW(expanded_z.as_ptr(), 0, ptr::null_mut(), ptr::null_mut());
    if needed == 0 {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_INVALID_PARAMETER,
        )));
    }
    let mut buf = vec![0u16; needed as usize];
    let len = GetFullPathNameW(
        expanded_z.as_ptr(),
        needed,
        buf.as_mut_ptr(),
        ptr::null_mut(),
    );
    if len == 0 || len >= needed {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_INVALID_PARAMETER,
        )));
    }
    buf.truncate(len as usize);
    buf.push(0);
    Ok(buf)
}

fn ensure_file_entry<'a>(
    ext: &'a mut RetailReportExt,
    idx: usize,
    base: &WerReportFile,
) -> &'a RetailFileEntry {
    ext.files.entry(idx).or_insert_with(|| {
        let path_units: Vec<u16> = base.path.encode_utf16().collect();
        let display_units = extract_filename_units(&path_units);
        RetailFileEntry {
            file_type: base._file_type,
            flags: base._flags,
            display_name_w: units_to_boxed_z(display_units),
            path_w: units_to_boxed_z(&path_units),
            cab_name_w: vec![0u16].into_boxed_slice(),
        }
    })
}

// ---------------------------------------------------------------------------
// Exported guest-local report metadata & helper APIs
// ---------------------------------------------------------------------------

/// `WerpGetEventType` (`wer.dll` RVA `0x530c0`).
pub unsafe extern "win64" fn WerpGetEventType(
    hReportHandle: HANDLE,
    ppwzEventType: *mut LPCWSTR,
) -> HRESULT {
    if !ppwzEventType.is_null() && !writable(ppwzEventType) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || ppwzEventType.is_null() {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };
    let ext = &mut *report.ext;
    let ptr = match ext.event_type.as_mut() {
        Some(cached) => cached.update_if_changed(&report.event_type),
        None => {
            let cached = CachedWide::from_str(&report.event_type);
            let p = cached.wide.as_ptr();
            ext.event_type = Some(cached);
            p
        }
    };
    ptr::write_unaligned(ppwzEventType, ptr);
    S_OK
}

/// `WerpSetEventName` (`wer.dll` RVA `0x56470`).
pub unsafe extern "win64" fn WerpSetEventName(
    hReportHandle: HANDLE,
    pwzEventName: LPCWSTR,
) -> HRESULT {
    if hReportHandle.is_null() || pwzEventName.is_null() {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };

    let Some(units) = wide_units(pwzEventName, WER_MAX_EVENT_NAME_LEN + 1) else {
        return E_INVALIDARG;
    };
    if units.len() > WER_MAX_EVENT_NAME_LEN {
        return E_INVALIDARG;
    }
    if has_invalid_xml_char(&units) {
        return WC_E_NAMECHARACTER;
    }
    let trimmed = trim_wide_ws(&units);
    if trimmed.is_empty() {
        return E_INVALIDARG;
    }

    let cached = CachedWide::from_units(trimmed);
    report.event_type = cached.text.clone();
    let ext = &mut *report.ext;
    ext.event_type = Some(cached);
    S_OK
}

/// `WerpGetReportType` (`wer.dll` RVA `0x53fb0`).
pub unsafe extern "win64" fn WerpGetReportType(
    hReportHandle: HANDLE,
    pReportType: *mut u32,
) -> HRESULT {
    if !pReportType.is_null() && !writable(pReportType) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || pReportType.is_null() {
        return E_INVALIDARG;
    }
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    ptr::write_unaligned(pReportType, report.report_type);
    S_OK
}

/// `WerpGetReportFlags` (`wer.dll` RVA `0x53c70`).
pub unsafe extern "win64" fn WerpGetReportFlags(
    hReportHandle: HANDLE,
    pdwFlags: *mut u32,
) -> HRESULT {
    if !pdwFlags.is_null() && !writable(pdwFlags) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || pdwFlags.is_null() {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&id) else {
        return E_INVALIDARG;
    };
    let flags = report.ext.report_flags;
    ptr::write_unaligned(pdwFlags, flags);
    S_OK
}

/// `WerpSetReportFlags` (`wer.dll` RVA `0x56760`).
pub unsafe extern "win64" fn WerpSetReportFlags(hReportHandle: HANDLE, dwFlags: u32) -> HRESULT {
    if hReportHandle.is_null() {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };
    let ext = &mut *report.ext;
    ext.report_flags = dwFlags;
    S_OK
}

/// `WerpGetReportInformation` (`wer.dll` RVA `0x53e20`).
///
/// Writes a borrowed pointer to the report's internal `0x9C8`-byte
/// `WER_REPORT_INFORMATION_V5` structure (binary-compatible on its first 2208
/// bytes with `WER_REPORT_INFORMATION`, `dwSize == 0x9C8`).
pub unsafe extern "win64" fn WerpGetReportInformation(
    hReportHandle: HANDLE,
    ppReportInformation: *mut *mut WER_REPORT_INFORMATION,
) -> HRESULT {
    if !ppReportInformation.is_null() && !writable(ppReportInformation) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || ppReportInformation.is_null() {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };
    let ext = &mut *report.ext;
    let ptr = ext.report_info.0.as_mut_ptr() as *mut WER_REPORT_INFORMATION;
    ptr::write_unaligned(ppReportInformation, ptr);
    S_OK
}

/// `WerpSetReportInformation` (`wer.dll` RVA `0x567c0`).
///
/// Accepts `dwSize` in `{0x898, 0x8A0, 0x9A0, 0x9C0, 0x9C8}`, normalizes the
/// internal buffer's `dwSize` to `0x9C8`, ensures NUL termination on wide
/// string buffers, and synchronizes summary fields into `WerReport`.
pub unsafe extern "win64" fn WerpSetReportInformation(
    hReportHandle: HANDLE,
    pReportInformation: *const WER_REPORT_INFORMATION,
) -> HRESULT {
    if hReportHandle.is_null() || pReportInformation.is_null() {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    update_information(report, pReportInformation)
}

pub(super) unsafe fn update_information(
    report: &mut super::WerReport,
    info: *const WER_REPORT_INFORMATION,
) -> HRESULT {
    if inaccessible(info as usize, 4, false).is_some() {
        return E_INVALIDARG;
    }
    let size = info.cast::<u32>().read_unaligned() as usize;
    if !matches!(
        size,
        WER_REPORT_INFO_V1_SIZE
            | WER_REPORT_INFO_V2_SIZE
            | WER_REPORT_INFO_V3_SIZE
            | WER_REPORT_INFO_V4_SIZE
            | WER_REPORT_INFO_V5_SIZE
    ) || inaccessible(info as usize, size, false).is_some()
    {
        return E_INVALIDARG;
    }
    // The input may be our own previously borrowed buffer. Snapshot it before
    // normalizing and keep the published address stable until report close.
    let mut snapshot = [0u8; WER_REPORT_INFO_V5_SIZE];
    ptr::copy_nonoverlapping(info.cast(), snapshot.as_mut_ptr(), size);
    let buf = &mut report.ext.report_info.0;
    *buf = snapshot;
    buf[..4].copy_from_slice(&(WER_REPORT_INFO_V5_SIZE as u32).to_le_bytes());
    force_nul_unit(buf, INFO_OFF_CONSENT_KEY, INFO_LEN_CONSENT_KEY);
    force_nul_unit(buf, INFO_OFF_FRIENDLY_NAME, INFO_LEN_FRIENDLY_NAME);
    force_nul_unit(buf, INFO_OFF_APP_NAME, INFO_LEN_APP_NAME);
    force_nul_unit(buf, INFO_OFF_APP_PATH, INFO_LEN_APP_PATH);
    force_nul_unit(buf, INFO_OFF_DESCRIPTION, INFO_LEN_DESCRIPTION);
    report.friendly_name =
        read_wide_field_to_string(buf, INFO_OFF_FRIENDLY_NAME, INFO_LEN_FRIENDLY_NAME);
    report.app_name = read_wide_field_to_string(buf, INFO_OFF_APP_NAME, INFO_LEN_APP_NAME);
    let h_proc = usize::from_le_bytes(
        buf[INFO_OFF_HPROCESS..INFO_OFF_HPROCESS + 8]
            .try_into()
            .unwrap(),
    ) as HANDLE;
    report.local_application = h_proc.is_null() || is_self(h_proc);
    S_OK
}

/// `WerpGetReportTime` (`wer.dll` RVA `0x53f40`).
pub unsafe extern "win64" fn WerpGetReportTime(
    hReportHandle: HANDLE,
    pTime: *mut FILETIME,
) -> HRESULT {
    if !pTime.is_null() && !writable(pTime) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || pTime.is_null() {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&id) else {
        return E_INVALIDARG;
    };
    let time = report.ext.report_time;
    ptr::write_unaligned(pTime, time);
    S_OK
}

/// `WerpSetReportTime` (`wer.dll` RVA `0x56a40`).
///
/// Write-once when the report's stored timestamp is currently zero (matches
/// `wer.dll` `0x180061f11`: `cmpq $0, 0x250(%rcx); jne ret`).
pub unsafe extern "win64" fn WerpSetReportTime(
    hReportHandle: HANDLE,
    pTime: *const FILETIME,
) -> HRESULT {
    if hReportHandle.is_null()
        || inaccessible(pTime as usize, std::mem::size_of::<FILETIME>(), false).is_some()
    {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };
    let ext = &mut *report.ext;
    if ext.report_time.to_u64() == 0 {
        ext.report_time = ptr::read_unaligned(pTime);
    }
    S_OK
}

/// `WerpGetNumSigParams` (`wer.dll` RVA `0x539c0`).
///
/// Counts contiguous populated signature parameters starting from index 0.
pub unsafe extern "win64" fn WerpGetNumSigParams(
    hReportHandle: HANDLE,
    pdwNumParams: *mut u32,
) -> HRESULT {
    if !pdwNumParams.is_null() && !writable(pdwNumParams) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || pdwNumParams.is_null() {
        return E_INVALIDARG;
    }
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    let mut count = 0u32;
    for slot in &report.params {
        if slot.is_some() {
            count += 1;
        } else {
            break;
        }
    }
    ptr::write_unaligned(pdwNumParams, count);
    S_OK
}

/// `WerpGetSigParamByIndex` (`wer.dll` RVA `0x540c0`).
///
/// Verified argument order (`0x1800540c0` -> `0x180038714`):
/// - `r8` (`ppwzValue`): required non-NULL output pointer receiving the value.
/// - `r9` (`ppwzName`): optional output pointer receiving the parameter name.
pub unsafe extern "win64" fn WerpGetSigParamByIndex(
    hReportHandle: HANDLE,
    dwParamIndex: u32,
    ppwzValue: *mut LPCWSTR,
    ppwzName: *mut LPCWSTR,
) -> HRESULT {
    if !ppwzValue.is_null() && !writable(ppwzValue) || !ppwzName.is_null() && !writable(ppwzName) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || ppwzValue.is_null() {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };

    if dwParamIndex >= WER_MAX_PARAM_COUNT {
        ptr::write_unaligned(ppwzValue, ptr::null());
        if !ppwzName.is_null() {
            ptr::write_unaligned(ppwzName, ptr::null());
        }
        return E_INVALIDARG;
    }

    let idx = dwParamIndex as usize;
    let Some((opt_name, value)) = report.params[idx].as_ref() else {
        ptr::write_unaligned(ppwzValue, ptr::null());
        if !ppwzName.is_null() {
            ptr::write_unaligned(ppwzName, ptr::null());
        }
        return E_FAIL;
    };

    let default_name;
    let name_str = match opt_name.as_deref() {
        Some(n) if !n.is_empty() => n,
        _ => {
            default_name = format!("P{}", dwParamIndex + 1);
            &default_name
        }
    };

    let ext = &mut *report.ext;
    let (name_ptr, val_ptr) = match ext.sig_param_cache[idx].as_mut() {
        Some((cached_name, cached_val)) => (
            cached_name.update_if_changed(name_str),
            cached_val.update_if_changed(value),
        ),
        None => {
            let cached_name = CachedWide::from_str(name_str);
            let cached_val = CachedWide::from_str(value);
            let np = cached_name.wide.as_ptr();
            let vp = cached_val.wide.as_ptr();
            ext.sig_param_cache[idx] = Some((cached_name, cached_val));
            (np, vp)
        }
    };

    ptr::write_unaligned(ppwzValue, val_ptr);
    if !ppwzName.is_null() {
        ptr::write_unaligned(ppwzName, name_ptr);
    }
    S_OK
}

/// `WerpGetUIParamByIndex` (`wer.dll` RVA `0x54680`).
///
/// Accepts `WER_REPORT_UI` IDs `1..=10`; returns `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)`
/// and writes `NULL` when unset or empty.
pub unsafe extern "win64" fn WerpGetUIParamByIndex(
    hReportHandle: HANDLE,
    repUITypeID: u32,
    ppwzValue: *mut LPCWSTR,
) -> HRESULT {
    if !ppwzValue.is_null() && !writable(ppwzValue) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || ppwzValue.is_null() {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };
    if repUITypeID == 0 || repUITypeID > WER_UI_PARAM_MAX_ID {
        return E_INVALIDARG;
    }

    match report.ui_options.get(&repUITypeID) {
        Some(val) if !val.is_empty() => {
            let ext = &mut *report.ext;
            let ptr = match ext.ui_param_cache.get_mut(&repUITypeID) {
                Some(cached) => cached.update_if_changed(val),
                None => {
                    let cached = CachedWide::from_str(val);
                    let p = cached.wide.as_ptr();
                    ext.ui_param_cache.insert(repUITypeID, cached);
                    p
                }
            };
            ptr::write_unaligned(ppwzValue, ptr);
            S_OK
        }
        _ => {
            ptr::write_unaligned(ppwzValue, ptr::null());
            hresult_from_win32(ERROR_NOT_FOUND)
        }
    }
}

/// `WerpSetDynamicParameter` (`wer.dll` RVA `0x56370`).
///
/// Accepts caller index `dwParamId < 32` (`0x20`) and stores it at internal
/// dynamic parameter slot `dwParamId + 22` (`0x16`), truncating the name to
/// 128 UTF-16 code units.
pub unsafe extern "win64" fn WerpSetDynamicParameter(
    hReportHandle: HANDLE,
    dwParamId: u32,
    pwzName: LPCWSTR,
    pwzValue: LPCWSTR,
) -> HRESULT {
    if hReportHandle.is_null()
        || dwParamId >= WER_MAX_DYNAMIC_SET_PARAMS
        || pwzName.is_null()
        || pwzValue.is_null()
    {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };

    let Some(mut name_units) = wide_units(pwzName, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };
    if name_units.len() > WER_MAX_DYNAMIC_NAME_LEN {
        name_units.truncate(WER_MAX_DYNAMIC_NAME_LEN);
    }
    let Some(value_units) = wide_units(pwzValue, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };

    let ext = &mut *report.ext;
    ext.dynamic_params[dwParamId as usize + WER_DYNAMIC_USER_OFFSET] = Some(DynamicParamEntry {
        name_w: units_to_boxed_z(&name_units),
        value_w: units_to_boxed_z(&value_units),
    });
    S_OK
}

/// `WerpGetDynamicParameter` (`wer.dll` RVA `0x52fb0`).
///
/// Accepts `dwParamId < 54` (`0x36`), where user-set parameters from
/// `WerpSetDynamicParameter(h, i, ...)` occupy slots `i + 22` (`22..54`).
pub unsafe extern "win64" fn WerpGetDynamicParameter(
    hReportHandle: HANDLE,
    dwParamId: u32,
    ppwzName: *mut LPCWSTR,
    ppwzValue: *mut LPCWSTR,
) -> HRESULT {
    if !ppwzName.is_null() && !writable(ppwzName) || !ppwzValue.is_null() && !writable(ppwzValue) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null()
        || dwParamId >= WER_MAX_DYNAMIC_GET_PARAMS
        || ppwzName.is_null()
        || ppwzValue.is_null()
    {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&id) else {
        return E_INVALIDARG;
    };

    let slot = report.ext.dynamic_params[dwParamId as usize].as_ref();
    match slot {
        Some(entry) if entry.name_w.len() > 1 => {
            ptr::write_unaligned(ppwzValue, entry.value_w.as_ptr());
            ptr::write_unaligned(ppwzName, entry.name_w.as_ptr());
            S_OK
        }
        _ => {
            ptr::write_unaligned(ppwzValue, ptr::null());
            ptr::write_unaligned(ppwzName, ptr::null());
            hresult_from_win32(ERROR_NOT_FOUND)
        }
    }
}

/// `WerpAddFile` (`wer.dll` RVA `0x172e0`).
///
/// Expands guest environment variables and resolves the guest full path.
/// Unless bit 20 (`0x0010_0000`) or bit 26 (`0x0400_0000`) is set in
/// `dwFileFlags`, verifies the file exists in the guest virtual filesystem.
pub unsafe extern "win64" fn WerpAddFile(
    hReportHandle: HANDLE,
    pwzPath: LPCWSTR,
    repFileType: i32,
    dwFileFlags: u32,
    pwzDisplayName: LPCWSTR,
    pwzCabName: LPCWSTR,
) -> HRESULT {
    if hReportHandle.is_null()
        || pwzPath.is_null()
        || !(0..WER_FILE_TYPE_MAX_WERP).contains(&repFileType)
    {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    {
        let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.reports.contains_key(&id) {
            return E_INVALIDARG;
        }
    }

    let Some(raw_units) = wide_units(pwzPath, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };
    if raw_units.is_empty() {
        return E_INVALIDARG;
    }
    let mut raw_z = raw_units.clone();
    raw_z.push(0);

    let expanded_z = match expand_guest_env_wide(&raw_z) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let full_path_z = match resolve_guest_full_path_wide(&expanded_z) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let skip_existence =
        (dwFileFlags & (WER_FILE_FLAG_SKIP_EXISTENCE_A | WER_FILE_FLAG_SKIP_EXISTENCE_B)) != 0;
    let attrs = if !skip_existence || repFileType == WER_FILE_TYPE_USER_DOCUMENT_I32 {
        GetFileAttributesW(full_path_z.as_ptr())
    } else {
        INVALID_FILE_ATTRIBUTES
    };
    if !skip_existence && attrs == INVALID_FILE_ATTRIBUTES {
        return hresult_from_win32(ERROR_FILE_NOT_FOUND);
    }

    let mut stored_flags = dwFileFlags;
    if repFileType == WER_FILE_TYPE_USER_DOCUMENT_I32 {
        if attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_ENCRYPTED) != 0 {
            return hresult_from_win32(ERROR_NOT_SUPPORTED);
        }
    } else if repFileType != WER_FILE_TYPE_HEAPDUMP_I32 && repFileType != WER_FILE_TYPE_INTERNAL_10
    {
        stored_flags |= WER_FILE_FLAG_AUTO_BIT16;
    }

    let display_name_w = if !pwzDisplayName.is_null() {
        let Some(units) = wide_units(pwzDisplayName, MAX_WIDE_SCAN) else {
            return E_INVALIDARG;
        };
        units_to_boxed_z(&units)
    } else {
        units_to_boxed_z(extract_filename_units(&raw_units))
    };
    let cab_name_w = if !pwzCabName.is_null() {
        let Some(units) = wide_units(pwzCabName, MAX_WIDE_SCAN) else {
            return E_INVALIDARG;
        };
        units_to_boxed_z(&units)
    } else {
        vec![0u16].into_boxed_slice()
    };

    let full_units_no_nul = &full_path_z[..full_path_z.len().saturating_sub(1)];
    let path_str = String::from_utf16_lossy(full_units_no_nul);

    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };
    let idx = report.files.len();
    report.files.push(WerReportFile {
        path: path_str,
        _file_type: repFileType as u32,
        _flags: stored_flags,
    });
    let ext = &mut *report.ext;
    ext.files.insert(
        idx,
        RetailFileEntry {
            file_type: repFileType as u32,
            flags: stored_flags,
            display_name_w,
            path_w: full_path_z.into_boxed_slice(),
            cab_name_w,
        },
    );
    S_OK
}

/// `WerpGetNumFiles` (`wer.dll` RVA `0x538a0`).
pub unsafe extern "win64" fn WerpGetNumFiles(
    hReportHandle: HANDLE,
    pdwNumFiles: *mut u32,
) -> HRESULT {
    if !pdwNumFiles.is_null() && !writable(pdwNumFiles) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || pdwNumFiles.is_null() {
        return E_INVALIDARG;
    }
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    ptr::write_unaligned(pdwNumFiles, report.files.len() as u32);
    S_OK
}

// Copy both strings under the report lock. The public getters return
// borrowed pointers that could be freed by a concurrent report close.
pub(super) fn extraction_files(handle: HANDLE) -> Result<Vec<(u32, Vec<u16>, Vec<u16>)>, HRESULT> {
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let report = st.reports.get_mut(&(handle as usize)).ok_or(E_INVALIDARG)?;
    let mut budget = 8usize << 20; // UTF-16 units
    let mut files = Vec::new();
    for (idx, file) in report.files.iter().enumerate() {
        let entry = ensure_file_entry(&mut report.ext, idx, file);
        let display = &entry.display_name_w[..entry.display_name_w.len() - 1];
        let path = &entry.path_w[..entry.path_w.len() - 1];
        budget = budget.checked_sub(display.len() + path.len() + 16).ok_or(crate::types::E_OUTOFMEMORY)?;
        if display.contains(&0) || path.contains(&0) {
            return Err(E_INVALIDARG);
        }
        files.push((entry.flags, display.to_vec(), path.to_vec()));
    }
    Ok(files)
}

/// `WerpGetFileByIndex` (`wer.dll` RVA `0x533f0`).
///
/// All five metadata output pointers are independently optional.
pub unsafe extern "win64" fn WerpGetFileByIndex(
    hReportHandle: HANDLE,
    dwIndex: u32,
    pFileType: *mut u32,
    pdwFlags: *mut u32,
    ppwzDisplayName: *mut LPCWSTR,
    ppwzPath: *mut LPCWSTR,
    ppwzCabName: *mut LPCWSTR,
) -> HRESULT {
    if !pFileType.is_null() && !writable(pFileType)
        || !pdwFlags.is_null() && !writable(pdwFlags)
        || !ppwzDisplayName.is_null() && !writable(ppwzDisplayName)
        || !ppwzPath.is_null() && !writable(ppwzPath)
        || !ppwzCabName.is_null() && !writable(ppwzCabName)
    {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };
    let idx = dwIndex as usize;
    let Some(base) = report.files.get(idx) else {
        return DISP_E_BADINDEX;
    };
    let ext = &mut *report.ext;
    let entry = ensure_file_entry(ext, idx, base);

    if !pFileType.is_null() {
        ptr::write_unaligned(pFileType, entry.file_type);
    }
    if !pdwFlags.is_null() {
        ptr::write_unaligned(pdwFlags, entry.flags);
    }
    if !ppwzDisplayName.is_null() {
        ptr::write_unaligned(ppwzDisplayName, entry.display_name_w.as_ptr());
    }
    if !ppwzPath.is_null() {
        ptr::write_unaligned(ppwzPath, entry.path_w.as_ptr());
    }
    if !ppwzCabName.is_null() {
        ptr::write_unaligned(ppwzCabName, entry.cab_name_w.as_ptr());
    }
    S_OK
}

/// `WerpGetFilePathByIndex` (`wer.dll` RVA `0x53510`).
pub unsafe extern "win64" fn WerpGetFilePathByIndex(
    hReportHandle: HANDLE,
    dwIndex: u32,
    ppwzPath: *mut LPCWSTR,
) -> HRESULT {
    if !ppwzPath.is_null() && !writable(ppwzPath) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || ppwzPath.is_null() {
        return E_INVALIDARG;
    }
    let id = hReportHandle as usize;
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&id) else {
        return E_INVALIDARG;
    };
    let idx = dwIndex as usize;
    let Some(base) = report.files.get(idx) else {
        return DISP_E_BADINDEX;
    };
    let ext = &mut *report.ext;
    let entry = ensure_file_entry(ext, idx, base);
    let path_ptr = if entry.file_type == WER_FILE_TYPE_IN_MEMORY_12 {
        EMPTY_WIDE_Z.as_ptr()
    } else {
        entry.path_w.as_ptr()
    };
    ptr::write_unaligned(ppwzPath, path_ptr);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::{
        WerReportAddFile, WerReportCloseHandle, WerReportCreate, WerReportSetParameter,
        WerReportSetUIOption, WER_FILE_TYPE_HEAPDUMP, WER_FILE_TYPE_OTHER,
        WER_REPORT_APPLICATION_CRASH, WER_UI_ADDITIONAL_DATA_DLG_HEADER,
    };
    use super::*;
    use crate::kernel32::file::{CreateFileW, DeleteFileW, GetTempPathW};
    use crate::kernel32::process::SetEnvironmentVariableW;
    use crate::kernel32::threads::CloseHandle;
    use crate::strings::from_wide;
    use crate::types::INVALID_HANDLE_VALUE;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

    #[test]
    fn event_type_report_type_flags_and_time_round_trip() {
        unsafe {
            let ev = to_wide_z("APPCRASH");
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(
                    ev.as_ptr(),
                    WER_REPORT_APPLICATION_CRASH,
                    ptr::null(),
                    &mut h
                ),
                S_OK
            );

            // Event type initially matches WerReportCreate.
            let mut got_ev: LPCWSTR = ptr::null();
            assert_eq!(WerpGetEventType(h, &mut got_ev), S_OK);
            assert!(!got_ev.is_null());
            assert_eq!(from_wide(got_ev), "APPCRASH");

            // WerpSetEventName trims whitespace and updates WerpGetEventType.
            let trimmed_ev = to_wide_z("  \tCustomEvent\r\n");
            assert_eq!(WerpSetEventName(h, trimmed_ev.as_ptr()), S_OK);
            assert_eq!(WerpGetEventType(h, &mut got_ev), S_OK);
            assert_eq!(from_wide(got_ev), "CustomEvent");

            // Event name validation: empty, whitespace-only, >64 chars, invalid XML chars.
            let empty = to_wide_z("");
            let ws_only = to_wide_z(" \t\r\n");
            let too_long = to_wide_z(&"A".repeat(65));
            let max_ok = to_wide_z(&"B".repeat(64));
            let bad_ctrl: [u16; 4] = [b'X' as u16, 0x0001, b'Y' as u16, 0];
            let bad_fffe: [u16; 3] = [b'X' as u16, 0xFFFE, 0];
            assert_eq!(WerpSetEventName(h, ptr::null()), E_INVALIDARG);
            assert_eq!(WerpSetEventName(h, empty.as_ptr()), E_INVALIDARG);
            assert_eq!(WerpSetEventName(h, ws_only.as_ptr()), E_INVALIDARG);
            assert_eq!(WerpSetEventName(h, too_long.as_ptr()), E_INVALIDARG);
            assert_eq!(WerpSetEventName(h, bad_ctrl.as_ptr()), WC_E_NAMECHARACTER);
            assert_eq!(WerpSetEventName(h, bad_fffe.as_ptr()), WC_E_NAMECHARACTER);
            assert_eq!(WerpSetEventName(h, max_ok.as_ptr()), S_OK);
            assert_eq!(WerpGetEventType(h, &mut got_ev), S_OK);
            assert_eq!(from_wide(got_ev), "B".repeat(64));

            // Report type & flags.
            let mut rtype = 0xFFFF_FFFFu32;
            assert_eq!(WerpGetReportType(h, &mut rtype), S_OK);
            assert_eq!(rtype, WER_REPORT_APPLICATION_CRASH);

            let mut flags = 0xDEAD_BEEFu32;
            assert_eq!(WerpGetReportFlags(h, &mut flags), S_OK);
            assert_eq!(flags, 0);
            assert_eq!(WerpSetReportFlags(h, 0x0005_00A1), S_OK);
            assert_eq!(WerpGetReportFlags(h, &mut flags), S_OK);
            assert_eq!(flags, 0x0005_00A1);

            // Report time is initially 0 and write-once on first non-zero value.
            let mut ft = FILETIME {
                dwLowDateTime: 1,
                dwHighDateTime: 1,
            };
            assert_eq!(WerpGetReportTime(h, &mut ft), S_OK);
            assert_eq!(ft.to_u64(), 0);
            let t1 = FILETIME {
                dwLowDateTime: 0x1122_3344,
                dwHighDateTime: 0x01DB_5566,
            };
            let t2 = FILETIME {
                dwLowDateTime: 0x9988_7766,
                dwHighDateTime: 0x01DB_7788,
            };
            assert_eq!(WerpSetReportTime(h, &t1), S_OK);
            assert_eq!(WerpSetReportTime(h, &t2), S_OK);
            assert_eq!(WerpGetReportTime(h, &mut ft), S_OK);
            assert_eq!(ft.to_u64(), t1.to_u64());

            assert_eq!(WerReportCloseHandle(h), S_OK);
            assert_eq!(WerpGetEventType(h, &mut got_ev), E_INVALIDARG);
            assert_eq!(WerpGetReportType(h, &mut rtype), E_INVALIDARG);
            assert_eq!(WerpGetReportFlags(h, &mut flags), E_INVALIDARG);
            assert_eq!(WerpSetReportFlags(h, 1), E_INVALIDARG);
            assert_eq!(WerpGetReportTime(h, &mut ft), E_INVALIDARG);
            assert_eq!(WerpSetReportTime(h, &t1), E_INVALIDARG);
        }
    }

    #[test]
    fn report_information_versions_and_stable_pointer() {
        unsafe {
            let ev = to_wide_z("APPCRASH");
            let mut init_info: WER_REPORT_INFORMATION = std::mem::zeroed();
            init_info.dwSize = std::mem::size_of::<WER_REPORT_INFORMATION>() as u32;
            let app = to_wide_z("SeedApp");
            init_info.wzApplicationName[..app.len()].copy_from_slice(&app);

            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(
                    ev.as_ptr(),
                    WER_REPORT_APPLICATION_CRASH,
                    &init_info,
                    &mut h
                ),
                S_OK
            );

            let mut p1: *mut WER_REPORT_INFORMATION = ptr::null_mut();
            assert_eq!(WerpGetReportInformation(h, &mut p1), S_OK);
            assert!(!p1.is_null());
            assert_eq!((p1 as usize) % 8, 0);
            assert_eq!((*p1).dwSize as usize, WER_REPORT_INFO_V5_SIZE);
            assert_eq!(from_wide((*p1).wzApplicationName.as_ptr()), "SeedApp");
            assert_eq!(WerpSetReportInformation(h, p1), S_OK);
            assert_eq!(from_wide((*p1).wzApplicationName.as_ptr()), "SeedApp");
            assert_eq!(WerpGetReportInformation(h, 1usize as *mut _), E_INVALIDARG);

            // Invalid sizes rejected.
            let mut bad_buf = [0u8; WER_REPORT_INFO_V2_SIZE];
            bad_buf[0..4].copy_from_slice(&123u32.to_le_bytes());
            assert_eq!(
                WerpSetReportInformation(h, bad_buf.as_ptr() as *const WER_REPORT_INFORMATION),
                E_INVALIDARG
            );
            assert_eq!(WerpSetReportInformation(h, ptr::null()), E_INVALIDARG);

            // Unaligned V2 struct update preserves returned pointer identity and normalizes dwSize.
            let mut unaligned_raw = vec![0u8; WER_REPORT_INFO_V2_SIZE + 3];
            let mut v2: WER_REPORT_INFORMATION = std::mem::zeroed();
            v2.dwSize = WER_REPORT_INFO_V2_SIZE as u32;
            let desc = to_wide_z("Guest crash detail");
            v2.wzDescription[..desc.len()].copy_from_slice(&desc);
            v2.wzApplicationName.fill(b'Z' as u16); // intentionally unterminated
            ptr::copy_nonoverlapping(
                &v2 as *const WER_REPORT_INFORMATION as *const u8,
                unaligned_raw.as_mut_ptr().add(1),
                WER_REPORT_INFO_V2_SIZE,
            );
            assert_eq!(
                WerpSetReportInformation(
                    h,
                    unaligned_raw.as_ptr().add(1) as *const WER_REPORT_INFORMATION
                ),
                S_OK
            );

            let mut p2: *mut WER_REPORT_INFORMATION = ptr::null_mut();
            assert_eq!(WerpGetReportInformation(h, &mut p2), S_OK);
            assert_eq!(p1, p2);
            assert_eq!((*p2).dwSize as usize, WER_REPORT_INFO_V5_SIZE);
            assert_eq!(
                from_wide((*p2).wzDescription.as_ptr()),
                "Guest crash detail"
            );
            assert_eq!((*p2).wzApplicationName[127], 0);
            assert_eq!(from_wide((*p2).wzApplicationName.as_ptr()).len(), 127);

            // V1 (0x898) and V5 (0x9C8) accepted.
            let mut v1 = vec![0u8; WER_REPORT_INFO_V1_SIZE];
            v1[0..4].copy_from_slice(&(WER_REPORT_INFO_V1_SIZE as u32).to_le_bytes());
            assert_eq!(
                WerpSetReportInformation(h, v1.as_ptr() as *const WER_REPORT_INFORMATION),
                S_OK
            );
            let mut v5 = vec![0u8; WER_REPORT_INFO_V5_SIZE];
            v5[0..4].copy_from_slice(&(WER_REPORT_INFO_V5_SIZE as u32).to_le_bytes());
            assert_eq!(
                WerpSetReportInformation(h, v5.as_ptr() as *const WER_REPORT_INFORMATION),
                S_OK
            );

            assert_eq!(WerReportCloseHandle(h), S_OK);
            assert_eq!(WerpGetReportInformation(h, &mut p2), E_INVALIDARG);
        }
    }

    #[test]
    fn sig_ui_and_dynamic_parameters() {
        unsafe {
            let ev = to_wide_z("APPCRASH");
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(
                    ev.as_ptr(),
                    WER_REPORT_APPLICATION_CRASH,
                    ptr::null(),
                    &mut h
                ),
                S_OK
            );

            // Contiguous sig param counting stops at gap (set 0, 1, and 3 -> count == 2).
            let v0 = to_wide_z("game.exe");
            let n1 = to_wide_z("AppVer");
            let v1 = to_wide_z("1.2.3");
            let v3 = to_wide_z("gap_val");
            assert_eq!(WerReportSetParameter(h, 0, ptr::null(), v0.as_ptr()), S_OK);
            assert_eq!(WerReportSetParameter(h, 1, n1.as_ptr(), v1.as_ptr()), S_OK);
            assert_eq!(WerReportSetParameter(h, 3, ptr::null(), v3.as_ptr()), S_OK);

            let mut count = 99u32;
            assert_eq!(WerpGetNumSigParams(h, &mut count), S_OK);
            assert_eq!(count, 2);

            let mut out_val: LPCWSTR = ptr::null();
            let mut out_name: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetSigParamByIndex(h, 0, &mut out_val, &mut out_name),
                S_OK
            );
            assert_eq!(from_wide(out_val), "game.exe");
            assert_eq!(from_wide(out_name), "P1");

            // Optional ppwzName == NULL works.
            out_val = ptr::null();
            assert_eq!(
                WerpGetSigParamByIndex(h, 1, &mut out_val, ptr::null_mut()),
                S_OK
            );
            assert_eq!(from_wide(out_val), "1.2.3");

            // Unset slot 2 returns E_FAIL and zeroes both output pointers.
            assert_eq!(
                WerpGetSigParamByIndex(h, 2, &mut out_val, &mut out_name),
                E_FAIL
            );
            assert!(out_val.is_null() && out_name.is_null());

            // Out-of-range index returns E_INVALIDARG and zeroes both output pointers.
            out_val = v0.as_ptr();
            out_name = n1.as_ptr();
            assert_eq!(
                WerpGetSigParamByIndex(h, 10, &mut out_val, &mut out_name),
                E_INVALIDARG
            );
            assert!(out_val.is_null() && out_name.is_null());

            // UI params (1..=10).
            let ui_text = to_wide_z("Header Text");
            assert_eq!(
                WerReportSetUIOption(h, WER_UI_ADDITIONAL_DATA_DLG_HEADER, ui_text.as_ptr()),
                S_OK
            );
            let mut got_ui: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetUIParamByIndex(h, WER_UI_ADDITIONAL_DATA_DLG_HEADER, &mut got_ui),
                S_OK
            );
            assert_eq!(from_wide(got_ui), "Header Text");
            assert_eq!(
                WerpGetUIParamByIndex(h, 2, &mut got_ui),
                hresult_from_win32(ERROR_NOT_FOUND)
            );
            assert!(got_ui.is_null());
            assert_eq!(WerpGetUIParamByIndex(h, 0, &mut got_ui), E_INVALIDARG);
            assert_eq!(WerpGetUIParamByIndex(h, 11, &mut got_ui), E_INVALIDARG);

            // Dynamic params: setter index i (<32) maps to getter slot i + 22 (<54).
            let long_dyn_name = to_wide_z(&"N".repeat(140));
            let dyn_val = to_wide_z("DynValue");
            assert_eq!(
                WerpSetDynamicParameter(h, 32, long_dyn_name.as_ptr(), dyn_val.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpSetDynamicParameter(h, 0, long_dyn_name.as_ptr(), dyn_val.as_ptr()),
                S_OK
            );

            let mut dname: LPCWSTR = ptr::null();
            let mut dval: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetDynamicParameter(h, 0, &mut dname, &mut dval),
                hresult_from_win32(ERROR_NOT_FOUND)
            );
            assert!(dname.is_null() && dval.is_null());
            assert_eq!(WerpGetDynamicParameter(h, 22, &mut dname, &mut dval), S_OK);
            assert_eq!(from_wide(dname).len(), 128);
            assert_eq!(from_wide(dval), "DynValue");
            assert_eq!(
                WerpGetDynamicParameter(h, 54, &mut dname, &mut dval),
                E_INVALIDARG
            );

            assert_eq!(WerReportCloseHandle(h), S_OK);
        }
    }

    #[test]
    fn add_and_query_files_guest_local() {
        unsafe {
            let ev = to_wide_z("APPCRASH");
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(
                    ev.as_ptr(),
                    WER_REPORT_APPLICATION_CRASH,
                    ptr::null(),
                    &mut h
                ),
                S_OK
            );

            // Interop with WerReportAddFile.
            let p0 = to_wide_z("C:\\Temp\\from_public.log");
            assert_eq!(
                WerReportAddFile(h, p0.as_ptr(), WER_FILE_TYPE_OTHER, 0x0002),
                S_OK
            );

            // Missing file without skip-existence flag returns ERROR_FILE_NOT_FOUND.
            let missing = to_wide_z("C:\\Temp\\definitely_missing_wer_retail_file.bin");
            assert_eq!(
                WerpAddFile(
                    h,
                    missing.as_ptr(),
                    WER_FILE_TYPE_OTHER as i32,
                    0,
                    ptr::null(),
                    ptr::null()
                ),
                hresult_from_win32(ERROR_FILE_NOT_FOUND)
            );

            // Skip-existence flag (bit 20) succeeds and auto-sets bit 16 for type != {3,4,10}.
            let cab = to_wide_z("custom.cab");
            assert_eq!(
                WerpAddFile(
                    h,
                    missing.as_ptr(),
                    WER_FILE_TYPE_OTHER as i32,
                    WER_FILE_FLAG_SKIP_EXISTENCE_A | 0x2,
                    ptr::null(),
                    cab.as_ptr()
                ),
                S_OK
            );

            // Real guest temp file with %ENV% expansion and Heapdump (no auto bit 16).
            let mut tmp_dir = [0u16; 260];
            let tlen = GetTempPathW(tmp_dir.len() as u32, tmp_dir.as_mut_ptr());
            assert!(tlen > 0 && (tlen as usize) < tmp_dir.len());
            let dir_str = from_wide(tmp_dir.as_ptr());
            let _mount = crate::path::tests::temp_mount(&dir_str);
            let file_str = format!("{dir_str}wer_retail_unit.dmp");
            let file_w = to_wide_z(&file_str);
            let fh = CreateFileW(
                file_w.as_ptr(),
                GENERIC_WRITE,
                0,
                ptr::null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            );
            assert_ne!(fh, INVALID_HANDLE_VALUE);
            CloseHandle(fh);

            let env_k = to_wide_z("WER_RETAIL_TEST_DIR");
            let env_v = to_wide_z(&dir_str);
            assert_ne!(SetEnvironmentVariableW(env_k.as_ptr(), env_v.as_ptr()), 0);
            let env_path = to_wide_z("%WER_RETAIL_TEST_DIR%wer_retail_unit.dmp");
            let disp = to_wide_z("heap_custom.dmp");
            assert_eq!(
                WerpAddFile(
                    h,
                    env_path.as_ptr(),
                    WER_FILE_TYPE_HEAPDUMP as i32,
                    0x0001,
                    disp.as_ptr(),
                    ptr::null()
                ),
                S_OK
            );

            let mut nfiles = 0u32;
            assert_eq!(WerpGetNumFiles(h, &mut nfiles), S_OK);
            assert_eq!(nfiles, 3);

            // Entry 0 (from WerReportAddFile).
            let (mut ft, mut fl) = (0u32, 0u32);
            let (mut d_ptr, mut p_ptr, mut c_ptr): (LPCWSTR, LPCWSTR, LPCWSTR) =
                (ptr::null(), ptr::null(), ptr::null());
            assert_eq!(
                WerpGetFileByIndex(h, 0, &mut ft, &mut fl, &mut d_ptr, &mut p_ptr, &mut c_ptr),
                S_OK
            );
            assert_eq!(ft, WER_FILE_TYPE_OTHER);
            assert_eq!(fl, 0x0002);
            assert_eq!(from_wide(d_ptr), "from_public.log");
            assert_eq!(from_wide(p_ptr), "C:\\Temp\\from_public.log");
            assert_eq!(from_wide(c_ptr), "");

            // Entry 1 (from WerpAddFile with auto bit 16 and cab name).
            assert_eq!(
                WerpGetFileByIndex(h, 1, &mut ft, &mut fl, &mut d_ptr, &mut p_ptr, &mut c_ptr),
                S_OK
            );
            assert_eq!(ft, WER_FILE_TYPE_OTHER);
            assert_eq!(
                fl,
                WER_FILE_FLAG_SKIP_EXISTENCE_A | WER_FILE_FLAG_AUTO_BIT16 | 0x2
            );
            assert_eq!(from_wide(d_ptr), "definitely_missing_wer_retail_file.bin");
            assert_eq!(from_wide(c_ptr), "custom.cab");

            // Entry 2 (from WerpAddFile with env expansion, Heapdump has no bit 16).
            assert_eq!(
                WerpGetFileByIndex(h, 2, &mut ft, &mut fl, &mut d_ptr, &mut p_ptr, &mut c_ptr),
                S_OK
            );
            assert_eq!(ft, WER_FILE_TYPE_HEAPDUMP);
            assert_eq!(fl, 0x0001);
            assert_eq!(from_wide(d_ptr), "heap_custom.dmp");
            assert_eq!(from_wide(c_ptr), "");
            let mut path_only: LPCWSTR = ptr::null();
            assert_eq!(WerpGetFilePathByIndex(h, 2, &mut path_only), S_OK);
            assert_eq!(from_wide(path_only), from_wide(p_ptr));

            // Out-of-range index returns DISP_E_BADINDEX.
            assert_eq!(
                WerpGetFileByIndex(
                    h,
                    3,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                DISP_E_BADINDEX
            );
            assert_eq!(
                WerpGetFilePathByIndex(h, 3, &mut path_only),
                DISP_E_BADINDEX
            );
            assert_eq!(
                WerpAddFile(h, missing.as_ptr(), 11, 0, ptr::null(), ptr::null()),
                E_INVALIDARG
            );

            SetEnvironmentVariableW(env_k.as_ptr(), ptr::null());
            DeleteFileW(file_w.as_ptr());
            assert_eq!(WerReportCloseHandle(h), S_OK);
        }
    }
}
