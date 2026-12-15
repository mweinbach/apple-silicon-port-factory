//! Guest-local `faultrep.dll` hang reporting (`ReportHang`) backed by the
//! guest-local Windows Error Reporting machine queue
//! (`%ALLUSERSPROFILE%\Microsoft\Windows\WER\ReportQueue`).
//!
//! # Static ABI & behavioral evidence
//! Verified via read-only PE/CodeView/PDB symbol mapping and
//! `llvm-objdump -d --no-show-raw-insn --print-imm-hex` against official
//! Microsoft x64 retail binaries and exact RSDS-matched PDB files:
//!
//! 1. **Windows 10 RTM (`10.0.10240.17533`) x64 `faultrep.dll`** (MSDL key
//!    `5981CD815e000`, SHA-256
//!    `033c62425d8d3b6fc1a8eb34ffda8efba7105f0b9ac9efc247dca2387bcf2b95`;
//!    RSDS `FaultRep.pdb` `B44CEF1CEC2243F18019BDBAFA7579811`):
//!    - `ReportHang` (ord `#12`, RVA `0x4c90`): Win64 2-argument ABI
//!      `NTSTATUS WINAPI ReportHang(HWND hwnd, DWORD dwFlags)`.
//!      Forwards `(hwnd, NULL, 0, _, dwFlags, NULL)` to
//!      `?ReportHangInternal@@YAJPEAUHWND__@@PEAKKKKPEBG@Z` (RVA `0x48c8`).
//!    - `ReportHangInternal` (`0x48c8`): validates non-NULL `hwnd`, resolves
//!      owning thread/process via `GetWindowThreadProcessId`
//!      (`STATUS_INVALID_PARAMETER` `0xC000000D` on NULL or invalid `hwnd`),
//!      validates `dwFlags` high reserved bits (`0xFFFE0000` ->
//!      `STATUS_INVALID_PARAMETER`), falls back to `L"Unknown"` (`0x36bf8`) if
//!      process image lookup fails, and returns `STATUS_SUCCESS` (`0`) or a
//!      negative `NTSTATUS` (`STATUS_UNSUCCESSFUL` `0xC0000001` fallback).
//!    - `ReportFaultToQueue` and `ReportFaultFromQueue` are **absent** from the
//!      export table (16 exports total).
//!
//! 2. **Windows 10 (`10.0.19041.329`, MSDL `BE4A5AA97a000`, ord `#14`, RVA
//!    `0xb320`)**, **Windows 11 22H2 (`10.0.22621.317`, MSDL `640DEC3581000`,
//!    ord `#15`, RVA `0xb3c0`)**, and **Windows 11 24H2 (`10.0.26100.712`,
//!    MSDL `58A7566684000`, SHA-256
//!    `192af50c249e1b856c112b75bcdbce0c83928d0d7506a4273eb864357478b1ca`; RSDS
//!    `FaultRep.pdb` `1D3F56723B37F03EA6FFF41621D5B4A71`, ord `#14`, RVA
//!    `0xf2f0`)**:
//!    - Confirm identical 2-argument Win64 ABI `ReportHang(HWND, DWORD) ->
//!      NTSTATUS`, explicitly zeroing `r9d`/`r8d`/`rdx`/`[rsp+0x28]` and
//!      forwarding `edx` as `dwFlags` to `ReportHangInternal` (`0xe72c` in
//!      `26100`), which rejects reserved flag bits `dwFlags & 0xFFE00000 != 0`
//!      with `STATUS_INVALID_PARAMETER` (`0xC000000D`).
//!    - Confirm `ReportFaultToQueue` and `ReportFaultFromQueue` are **absent**
//!      from all modern x64 retail `faultrep.dll` builds (also absent in
//!      Windows 8 `6.2`).
//!
//! 3. **Downstream Windows WER hang report schema (`werui.dll` `10.0.10240.18215`,
//!    MSDL `5CCBDF7474000`, RSDS `WerUi.pdb` `05E0BD73F02F434CB1E5946AF2E4B5EB1`;
//!    `wersvc.dll` `10.0.10240.18366`, MSDL `5D913B1B27000`, RSDS `WerSvc.pdb`
//!    `D1EC27CFCE9645B18359A2000E2B44671`)**:
//!    - `CHangReport::Create` (`werui.dll` `0xe248..0xe90c`): calls
//!      `WerReportCreate` with `repType = WER_REPORT_APPLICATION_HANG` (`3`).
//!    - `CUserHangSignature::SetWerReportSignature` (`werui.dll` `0x122b8`):
//!      uses event type `L"AppHangB1"` (`0x12382`) and populates application
//!      name, version, PE timestamp (`%08x`), and hang type signature
//!      parameters.
//!
//! The older Server 2003 PCHealth queue uses a separate format in `local460`.
//! `ReportFaultFromQueue` still requires the external reporting client.
//!
//! # Scope and limits
//! - Strictly guest-local: validates a live guest `HWND` belonging to the
//!   current guest process, checks guest WER disabled/excluded policies
//!   (`WerpIsDisabled` and `HKLM\Software\Microsoft\PCHealth\ErrorReporting\ExclusionList`),
//!   and queues a real UTF-16LE `Report.wer` entry in
//!   `%ALLUSERSPROFILE%\Microsoft\Windows\WER\ReportQueue` consumable by
//!   `wer.dll` (`WerpOpenMachineQueue`, `WerpEnumerateStoreStart/Next`,
//!   `WerpLoadReport`, `WerpArchiveReport`, `WerpDeleteReport`).
//! - Zero host OS calls, zero network uploads, zero UI dialogs, zero process
//!   termination, and zero invented telemetry fields.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::file::{
    CreateDirectoryW, CreateFileW, DeleteFileW, GetFileAttributesW, ReadFile, RemoveDirectoryW,
    WriteFile, INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::process::{
    ExpandEnvironmentStringsW, GetCurrentProcess, GetCurrentProcessId, QueryFullProcessImageNameW,
};
use crate::kernel32::threads::CloseHandle;
use crate::kernel32::time::GetSystemTimeAsFileTime;
use crate::misc::wer::{
    WerReportCloseHandle, WerReportCreate, WerpIsDisabled, WER_CONSENT_NOT_ASKED,
    WER_REPORT_APPLICATION_HANG, WER_REPORT_INFORMATION,
};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::err::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS};
use crate::types::{
    BOOL, DWORD, FALSE, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, NTSTATUS, S_OK,
};
use crate::user32::window::{GetDesktopWindow, GetWindowThreadProcessId};

use super::{EXCLUSION_LIST, HKLM, REG_DWORD};

/// `STATUS_SUCCESS` (`0x00000000`).
pub const STATUS_SUCCESS: NTSTATUS = 0;
/// `STATUS_UNSUCCESSFUL` (`0xC0000001`).
pub const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001u32 as i32;
/// `STATUS_INVALID_PARAMETER` (`0xC000000D`).
pub const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as i32;
/// `STATUS_ACCESS_DENIED` (`0xC0000022`).
pub const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022u32 as i32;

/// High reserved `dwFlags` bits rejected with `STATUS_INVALID_PARAMETER` in
/// retail Windows 11 24H2 `faultrep.dll` (`10.0.26100.712` RVA `0xe85c`:
/// `testl $0xffe00000, %edi`).
const INVALID_HANG_FLAGS_MASK: u32 = 0xFFE0_0000;

const KEY_READ: u32 = 0x0002_0019;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const CREATE_NEW: u32 = 1;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

const MAX_WIDE_PATH: usize = 32_768;
const MAX_PE_HEADER_READ: usize = 4096;
const MAX_KEY_APP_CHARS: usize = 40;
const MAX_DIR_ATTEMPTS: u32 = 64;

const EVENT_TYPE_APP_HANG: &str = "AppHangB1";
const FRIENDLY_EVENT_NAME: &str = "Stopped responding and was closed";
const REPORT_DESCRIPTION: &str =
    "A problem caused this program to stop interacting with Windows.";

static NEXT_HANG_SEQ: AtomicU32 = AtomicU32::new(1);

struct ReportHandleGuard(HANDLE);

impl Drop for ReportHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WerReportCloseHandle(self.0);
            }
        }
    }
}

struct QueuedDirGuard {
    dir_z: Vec<u16>,
    file_z: Option<Vec<u16>>,
    committed: bool,
}

impl QueuedDirGuard {
    fn new(dir_z: Vec<u16>) -> Self {
        Self {
            dir_z,
            file_z: None,
            committed: false,
        }
    }

    fn track_file(&mut self, file_z: Vec<u16>) {
        self.file_z = Some(file_z);
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for QueuedDirGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        unsafe {
            if let Some(ref f) = self.file_z {
                let _ = DeleteFileW(f.as_ptr());
            }
            let _ = RemoveDirectoryW(self.dir_z.as_ptr());
        }
    }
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

fn copy_wide_str_trunc(dst: &mut [u16], src: &str) {
    dst.fill(0);
    if dst.is_empty() {
        return;
    }
    let mut written = 0usize;
    let max_units = dst.len() - 1;
    for u in src.encode_utf16() {
        if written >= max_units {
            break;
        }
        dst[written] = u;
        written += 1;
    }
    dst[written] = 0;
}

fn sanitize_wer_value(s: &str) -> String {
    s.chars()
        .filter(|&c| c >= ' ' && c != '\u{007f}')
        .collect()
}

fn sanitize_key_component(app_name: &str) -> String {
    let mut out = String::new();
    for ch in app_name.chars() {
        if out.len() >= MAX_KEY_APP_CHARS {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('.');
    if trimmed.is_empty() {
        "Unknown".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn fnv1a_64(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for &b in *part {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn is_path_sep(u: u16) -> bool {
    u == b'\\' as u16 || u == b'/' as u16
}

fn trim_trailing_seps(units: &[u16]) -> &[u16] {
    let mut end = units.len();
    while end > 0 && is_path_sep(units[end - 1]) {
        end -= 1;
    }
    &units[..end]
}

fn has_unsafe_root_path(units: &[u16]) -> bool {
    if units.len() < 3 || !matches!(units[0], 65..=90 | 97..=122)
        || units[1] != b':' as u16 || !is_path_sep(units[2])
        || units[2..].contains(&(b':' as u16)) || units.contains(&(b'%' as u16)) {
        return true;
    }
    let mut i = 2;
    while i < units.len() {
        while i < units.len() && is_path_sep(units[i]) {
            i += 1;
        }
        if i >= units.len() {
            break;
        }
        let seg_start = i;
        while i < units.len() && !is_path_sep(units[i]) {
            if units[i] < 0x20 {
                return true;
            }
            i += 1;
        }
        let seg = &units[seg_start..i];
        if seg == [b'.' as u16] || seg == [b'.' as u16, b'.' as u16] {
            return true;
        }
    }
    false
}

fn units_to_vec_z(units: &[u16]) -> Vec<u16> {
    let mut v = Vec::with_capacity(units.len() + 1);
    v.extend_from_slice(units);
    v.push(0);
    v
}

fn join_path_units(dir: &[u16], child: &[u16]) -> Vec<u16> {
    let dir = trim_trailing_seps(dir);
    let mut out = Vec::with_capacity(dir.len() + 1 + child.len());
    out.extend_from_slice(dir);
    out.push(b'\\' as u16);
    out.extend_from_slice(child);
    out
}

unsafe fn query_current_guest_image() -> (String, String) {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    if QueryFullProcessImageNameW(GetCurrentProcess(), 0, buf.as_mut_ptr(), &mut len) != FALSE
        && len > 0
        && (len as usize) < buf.len()
    {
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let base = full
            .rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown")
            .to_owned();
        return (full, base);
    }
    // Retail `faultrep.dll` (`10.0.10240.17533` RVA `0x49bc`) falls back to `L"Unknown"`.
    (String::new(), "Unknown".to_owned())
}

/// Reads real PE COFF `TimeDateStamp` and OptionalHeader image version directly
/// from the guest executable file via guest `CreateFileW`/`ReadFile`.
/// Returns `(0, 0, 0)` when unavailable or not a valid PE file.
unsafe fn read_guest_pe_metadata(app_path: &str) -> (u32, u16, u16) {
    if app_path.is_empty() {
        return (0, 0, 0);
    }
    let path_z = to_wide_z(app_path);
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
        return (0, 0, 0);
    }
    let mut buf = vec![0u8; MAX_PE_HEADER_READ];
    let mut got: u32 = 0;
    let ok = ReadFile(
        fh,
        buf.as_mut_ptr().cast(),
        buf.len() as u32,
        &mut got,
        ptr::null_mut(),
    );
    let _ = CloseHandle(fh);
    if ok == FALSE || (got as usize) < 0x40 {
        return (0, 0, 0);
    }
    let raw = &buf[..got as usize];
    if &raw[0..2] != b"MZ" {
        return (0, 0, 0);
    }
    let e_lfanew = u32::from_le_bytes([raw[0x3c], raw[0x3d], raw[0x3e], raw[0x3f]]) as usize;
    if e_lfanew.checked_add(24).is_none_or(|end| end > raw.len()) {
        return (0, 0, 0);
    }
    if &raw[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return (0, 0, 0);
    }
    let ts_off = e_lfanew + 8;
    let timestamp = u32::from_le_bytes([
        raw[ts_off],
        raw[ts_off + 1],
        raw[ts_off + 2],
        raw[ts_off + 3],
    ]);
    let opt_size = u16::from_le_bytes([raw[e_lfanew + 20], raw[e_lfanew + 21]]) as usize;
    let opt_off = e_lfanew + 24;
    if opt_size >= 48 && opt_off.checked_add(48).is_some_and(|end| end <= raw.len()) {
        let magic = u16::from_le_bytes([raw[opt_off], raw[opt_off + 1]]);
        if magic == 0x010B || magic == 0x020B {
            let maj = u16::from_le_bytes([raw[opt_off + 44], raw[opt_off + 45]]);
            let min = u16::from_le_bytes([raw[opt_off + 46], raw[opt_off + 47]]);
            return (timestamp, maj, min);
        }
    }
    (timestamp, 0, 0)
}

unsafe fn is_pchealth_excluded(app_name: &str) -> bool {
    if app_name.is_empty() {
        return false;
    }
    let mut key: HANDLE = ptr::null_mut();
    let sub_z = to_wide_z(EXCLUSION_LIST);
    if RegOpenKeyExW(HKLM, sub_z.as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
        return false;
    }
    let val_z = to_wide_z(app_name);
    let mut ty: u32 = 0;
    let mut data = [0u8; 4];
    let mut len: u32 = 4;
    let status = RegQueryValueExW(
        key,
        val_z.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        data.as_mut_ptr(),
        &mut len,
    );
    let _ = RegCloseKey(key);
    status == ERROR_SUCCESS && ty == REG_DWORD && len == 4 && u32::from_le_bytes(data) != 0
}

unsafe fn is_hang_reporting_disabled(app_name: &str, app_path: &str, hwnd: HWND) -> bool {
    if is_pchealth_excluded(app_name) {
        return true;
    }
    let mut info = WER_REPORT_INFORMATION {
        dwSize: std::mem::size_of::<WER_REPORT_INFORMATION>() as u32,
        hProcess: GetCurrentProcess(),
        wzConsentKey: [0; 64],
        wzFriendlyEventName: [0; 128],
        wzApplicationName: [0; 128],
        wzApplicationPath: [0; 260],
        wzDescription: [0; 512],
        hwndParent: hwnd,
    };
    copy_wide_str_trunc(&mut info.wzConsentKey, EVENT_TYPE_APP_HANG);
    copy_wide_str_trunc(&mut info.wzFriendlyEventName, FRIENDLY_EVENT_NAME);
    copy_wide_str_trunc(&mut info.wzApplicationName, app_name);
    copy_wide_str_trunc(&mut info.wzApplicationPath, app_path);
    copy_wide_str_trunc(&mut info.wzDescription, REPORT_DESCRIPTION);

    let event_z = to_wide_z(EVENT_TYPE_APP_HANG);
    let mut h_report: HANDLE = ptr::null_mut();
    if WerReportCreate(
        event_z.as_ptr(),
        WER_REPORT_APPLICATION_HANG,
        &info,
        &mut h_report,
    ) != S_OK
    {
        return true;
    }
    let _guard = ReportHandleGuard(h_report);
    let mut disabled: BOOL = FALSE;
    if WerpIsDisabled(h_report, &mut disabled) != S_OK {
        return true;
    }
    disabled != FALSE
}

unsafe fn ensure_guest_dir(dir_units: &[u16]) -> bool {
    let dir_z = units_to_vec_z(dir_units);
    let attrs = GetFileAttributesW(dir_z.as_ptr());
    if attrs != INVALID_FILE_ATTRIBUTES {
        return (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0
            && (attrs & FILE_ATTRIBUTE_REPARSE_POINT) == 0;
    }
    if CreateDirectoryW(dir_z.as_ptr(), ptr::null_mut()) == FALSE {
        let err = current_last_error_or(0);
        if err != ERROR_ALREADY_EXISTS {
            return false;
        }
    }
    let attrs = GetFileAttributesW(dir_z.as_ptr());
    attrs != INVALID_FILE_ATTRIBUTES
        && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0
        && (attrs & FILE_ATTRIBUTE_REPARSE_POINT) == 0
}

unsafe fn resolve_and_prepare_machine_queue_root() -> Option<Vec<u16>> {
    let tmpl_z = to_wide_z("%ALLUSERSPROFILE%");
    let needed = ExpandEnvironmentStringsW(tmpl_z.as_ptr(), ptr::null_mut(), 0);
    if needed == 0 || (needed as usize) > MAX_WIDE_PATH {
        return None;
    }
    let mut buf = vec![0u16; needed as usize];
    let written = ExpandEnvironmentStringsW(tmpl_z.as_ptr(), buf.as_mut_ptr(), needed);
    if written == 0 || written > needed {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    buf.truncate(len);
    let root = trim_trailing_seps(&buf).to_vec();
    if has_unsafe_root_path(&root) {
        return None;
    }

    // Require the guest `%ALLUSERSPROFILE%` base directory itself to already exist
    // as a real directory (not a file or reparse point).
    let root_z = units_to_vec_z(&root);
    let root_attrs = GetFileAttributesW(root_z.as_ptr());
    if root_attrs == INVALID_FILE_ATTRIBUTES
        || (root_attrs & FILE_ATTRIBUTE_DIRECTORY) == 0
        || (root_attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return None;
    }

    let mut cur = root;
    for comp in ["Microsoft", "Windows", "WER", "ReportQueue"] {
        let comp_u: Vec<u16> = comp.encode_utf16().collect();
        cur = join_path_units(&cur, &comp_u);
        if !ensure_guest_dir(&cur) {
            return None;
        }
    }
    Some(cur)
}

fn encode_utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + text.len() * 2);
    out.extend_from_slice(&0xFEFFu16.to_le_bytes());
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

unsafe fn write_new_file_all(path_z: Vec<u16>, bytes: &[u8], guard: &mut QueuedDirGuard) -> bool {
    let fh = CreateFileW(
        path_z.as_ptr(),
        GENERIC_WRITE,
        0,
        ptr::null_mut(),
        CREATE_NEW,
        FILE_ATTRIBUTE_NORMAL,
        ptr::null_mut(),
    );
    if fh == INVALID_HANDLE_VALUE {
        return false;
    }
    // Only roll back files that this call created.
    guard.track_file(path_z);
    let mut off = 0usize;
    let mut ok = true;
    while off < bytes.len() {
        let chunk = (bytes.len() - off).min(u32::MAX as usize) as u32;
        let mut written: u32 = 0;
        if WriteFile(
            fh,
            bytes[off..].as_ptr().cast(),
            chunk,
            &mut written,
            ptr::null_mut(),
        ) == FALSE
            || written == 0
        {
            ok = false;
            break;
        }
        off += written as usize;
    }
    if CloseHandle(fh) == FALSE {
        ok = false;
    }
    ok
}

/// `faultrep!ReportHang` (`10.0.10240.17533` ord `#12` RVA `0x4c90`,
/// `10.0.19041.329` ord `#14` RVA `0xb320`, `10.0.22621.317` ord `#15` RVA
/// `0xb3c0`, `10.0.26100.712` ord `#14` RVA `0xf2f0`).
///
/// Validates `hwnd` and `dwFlags`, verifies guest WER / PCHealth reporting is
/// enabled for the application, and persists a genuine UTF-16LE `AppHangB1`
/// `Report.wer` entry in the guest-local WER machine queue
/// (`%ALLUSERSPROFILE%\Microsoft\Windows\WER\ReportQueue`). No UI dialogs,
/// process termination, host mutations, or network uploads are performed.
pub unsafe extern "win64" fn ReportHang(hwnd: HWND, dwFlags: DWORD) -> NTSTATUS {
    if hwnd.is_null() || hwnd == GetDesktopWindow() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut pid: u32 = 0;
    let tid = GetWindowThreadProcessId(hwnd, &mut pid);
    if tid == 0 || pid == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if (dwFlags & INVALID_HANG_FLAGS_MASK) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if pid != GetCurrentProcessId() {
        return STATUS_ACCESS_DENIED;
    }

    let (raw_app_path, raw_app_name) = query_current_guest_image();
    let app_name = sanitize_wer_value(&raw_app_name);
    let app_name = if app_name.is_empty() {
        "Unknown".to_owned()
    } else {
        app_name
    };
    let app_path = sanitize_wer_value(&raw_app_path);

    if is_hang_reporting_disabled(&app_name, &app_path, hwnd) {
        return STATUS_UNSUCCESSFUL;
    }

    let Some(queue_root) = resolve_and_prepare_machine_queue_root() else {
        return STATUS_UNSUCCESSFUL;
    };

    let (pe_timestamp, ver_major, ver_minor) = read_guest_pe_metadata(&raw_app_path);
    let app_version = format!("{ver_major}.{ver_minor}.0.0");
    let app_timestamp = format!("{pe_timestamp:08x}");

    let mut ft = FILETIME::default();
    GetSystemTimeAsFileTime(&mut ft);
    let event_time = ft.to_u64();

    let hwnd_usize = hwnd as usize;
    let hash = fnv1a_64(&[
        app_name.as_bytes(),
        app_path.as_bytes(),
        app_timestamp.as_bytes(),
        &pid.to_le_bytes(),
        &tid.to_le_bytes(),
        &hwnd_usize.to_le_bytes(),
        &dwFlags.to_le_bytes(),
        &event_time.to_le_bytes(),
    ]);
    let safe_app = sanitize_key_component(&app_name);

    let mut created_dir: Option<(Vec<u16>, Vec<u16>)> = None;
    for _ in 0..MAX_DIR_ATTEMPTS {
        let seq = NEXT_HANG_SEQ.fetch_add(1, Ordering::Relaxed);
        let key = format!("AppHang_{safe_app}_{hash:016x}_00000000_{seq:08x}");
        let key_u: Vec<u16> = key.encode_utf16().collect();
        let cand_dir = join_path_units(&queue_root, &key_u);
        let cand_z = units_to_vec_z(&cand_dir);
        if CreateDirectoryW(cand_z.as_ptr(), ptr::null_mut()) != FALSE {
            let attrs = GetFileAttributesW(cand_z.as_ptr());
            if attrs != INVALID_FILE_ATTRIBUTES
                && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0
                && (attrs & FILE_ATTRIBUTE_REPARSE_POINT) == 0
            {
                created_dir = Some((cand_dir, cand_z));
                break;
            }
            let _ = RemoveDirectoryW(cand_z.as_ptr());
            return STATUS_UNSUCCESSFUL;
        }
        let err = current_last_error_or(ERROR_ALREADY_EXISTS);
        if err != ERROR_ALREADY_EXISTS {
            return STATUS_UNSUCCESSFUL;
        }
    }
    let Some((report_dir, report_dir_z)) = created_dir else {
        return STATUS_UNSUCCESSFUL;
    };

    let mut dir_guard = QueuedDirGuard::new(report_dir_z);
    let wer_leaf: Vec<u16> = "Report.wer".encode_utf16().collect();
    let report_wer_z = units_to_vec_z(&join_path_units(&report_dir, &wer_leaf));

    let mut wer_text = String::with_capacity(768);
    wer_text.push_str("Version=1\r\n");
    wer_text.push_str(&format!("EventType={EVENT_TYPE_APP_HANG}\r\n"));
    wer_text.push_str(&format!("EventTime={event_time}\r\n"));
    wer_text.push_str(&format!("ReportType={WER_REPORT_APPLICATION_HANG}\r\n"));
    wer_text.push_str(&format!("Consent={WER_CONSENT_NOT_ASKED}\r\n"));
    wer_text.push_str(&format!("ConsentKey={EVENT_TYPE_APP_HANG}\r\n"));
    wer_text.push_str("ReportFlags=0\r\n");
    wer_text.push_str(&format!("FriendlyEventName={FRIENDLY_EVENT_NAME}\r\n"));
    wer_text.push_str(&format!("AppName={app_name}\r\n"));
    if !app_path.is_empty() {
        wer_text.push_str(&format!("AppPath={app_path}\r\n"));
    }
    wer_text.push_str(&format!("ReportDescription={REPORT_DESCRIPTION}\r\n"));
    wer_text.push_str("Sig[0].Name=Application Name\r\n");
    wer_text.push_str(&format!("Sig[0].Value={app_name}\r\n"));
    wer_text.push_str("Sig[1].Name=Application Version\r\n");
    wer_text.push_str(&format!("Sig[1].Value={app_version}\r\n"));
    wer_text.push_str("Sig[2].Name=Application Timestamp\r\n");
    wer_text.push_str(&format!("Sig[2].Value={app_timestamp}\r\n"));
    // Request flags are not a measured hang classification. Retain them
    // as report state without claiming to have computed a hang signature.
    wer_text.push_str("State[0].Key=ProcessId\r\n");
    wer_text.push_str(&format!("State[0].Value={pid}\r\n"));
    wer_text.push_str("State[1].Key=ThreadId\r\n");
    wer_text.push_str(&format!("State[1].Value={tid}\r\n"));
    wer_text.push_str("State[2].Key=WindowHandle\r\n");
    wer_text.push_str(&format!("State[2].Value=0x{hwnd_usize:x}\r\n"));
    wer_text.push_str("State[3].Key=HangFlags\r\n");
    wer_text.push_str(&format!("State[3].Value=0x{dwFlags:x}\r\n"));

    let wer_bytes = encode_utf16le_with_bom(&wer_text);
    let Ok(owned) = crate::misc::wer::MachineReport::create(&report_dir, || {
        write_new_file_all(report_wer_z, &wer_bytes, &mut dir_guard)
    }) else {
        return STATUS_UNSUCCESSFUL;
    };

    dir_guard.commit();
    if let Some(report) = owned {
        report.publish();
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::misc::wer::{
        WerAddExcludedApplication, WerRemoveExcludedApplication, WerpArchiveReport,
        WerpCloseStore, WerpDeleteReport, WerpDestroyWerString, WerpEnumerateStoreNext,
        WerpEnumerateStoreStart, WerpGetEventType, WerpGetNumSigParams,
        WerpGetReportFinalConsent, WerpGetReportInformation, WerpGetReportTime,
        WerpGetReportType, WerpGetSigParamByIndex, WerpGetStoreLocation, WerpGetStoreType,
        WerpGetTextFromReport, WerpGetWerStringData, WerpLoadReport, WerpOpenMachineArchive,
        WerpOpenMachineQueue, E_STORE_MACHINE_QUEUE,
    };
    use crate::strings::from_wide;
    use crate::types::{HRESULT, LPCWSTR, TRUE};
    use crate::user32::window::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

    const HR_NO_MORE_FILES: HRESULT = 0x8007_0012u32 as i32;

    const KEY_SET_VALUE: u32 = 2;
    const WER_SETTINGS_SUBKEY: &str = r"Software\Microsoft\Windows\Windows Error Reporting";

    struct AllUsersEnvGuard(Option<String>);

    impl AllUsersEnvGuard {
        fn set(val: Option<&str>) -> Self {
            let prev = crate::process::get_env("ALLUSERSPROFILE");
            crate::process::set_env("ALLUSERSPROFILE", val);
            Self(prev)
        }
    }

    impl Drop for AllUsersEnvGuard {
        fn drop(&mut self) {
            crate::process::set_env("ALLUSERSPROFILE", self.0.as_deref());
        }
    }

    struct MessageWindowGuard(HWND);

    impl MessageWindowGuard {
        unsafe fn new() -> Self {
            let cls = to_wide_z("STATIC");
            let title = to_wide_z("faultrep_queue271_test");
            let hwnd = CreateWindowExW(
                0,
                cls.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                16,
                16,
                HWND_MESSAGE as HWND,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            assert!(!hwnd.is_null(), "CreateWindowExW(HWND_MESSAGE) failed");
            Self(hwnd)
        }
    }

    impl Drop for MessageWindowGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
    }

    struct RegValueGuard {
        root: HANDLE,
        subkey: String,
        value_name: String,
    }

    impl RegValueGuard {
        unsafe fn set_dword(root: HANDLE, subkey: &str, value_name: &str, val: u32) -> Self {
            let mut key: HANDLE = ptr::null_mut();
            let sub_z = to_wide_z(subkey);
            assert_eq!(
                RegCreateKeyExW(
                    root,
                    sub_z.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_SET_VALUE,
                    ptr::null_mut(),
                    &mut key,
                    ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let name_z = to_wide_z(value_name);
            let bytes = val.to_le_bytes();
            assert_eq!(
                RegSetValueExW(key, name_z.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            Self {
                root,
                subkey: subkey.to_owned(),
                value_name: value_name.to_owned(),
            }
        }
    }

    impl Drop for RegValueGuard {
        fn drop(&mut self) {
            unsafe {
                let mut key: HANDLE = ptr::null_mut();
                let sub_z = to_wide_z(&self.subkey);
                if RegOpenKeyExW(self.root, sub_z.as_ptr(), 0, KEY_SET_VALUE, &mut key)
                    == ERROR_SUCCESS
                {
                    let name_z = to_wide_z(&self.value_name);
                    let _ = RegDeleteValueW(key, name_z.as_ptr());
                    let _ = RegCloseKey(key);
                }
            }
        }
    }

    unsafe fn make_isolated_allusers(tag: &str) -> (String, crate::path::tests::TempMount) {
        let mount = crate::path::tests::temp_mount("Q:\\");
        let root = format!("Q:\\{tag}");
        let root_z = to_wide_z(&root);
        assert_eq!(CreateDirectoryW(root_z.as_ptr(), ptr::null_mut()), TRUE);
        (root, mount)
    }

    #[test]
    fn local_queues_exported_but_external_submission_withheld() {
        for name in ["ReportHang", "ReportFaultToQueue", "ReportEREvent"] {
            assert!(!crate::is_wine_stub(crate::lookup("faultrep.dll", name).unwrap()));
        }
        assert!(crate::is_wine_stub(crate::lookup("faultrep.dll", "ReportFaultFromQueue").unwrap()));
    }

    #[test]
    fn report_hang_validates_window_and_flags() {
        unsafe {
            let (root, _mount) = make_isolated_allusers("rh_neg");
            let _env = AllUsersEnvGuard::set(Some(&root));
            let win = MessageWindowGuard::new();

            assert_eq!(ReportHang(ptr::null_mut(), 0), STATUS_INVALID_PARAMETER);
            assert_eq!(ReportHang(GetDesktopWindow(), 0), STATUS_INVALID_PARAMETER);
            assert_eq!(
                ReportHang(0xDEAD_BEEFusize as HWND, 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(ReportHang(win.0, 0x0020_0000), STATUS_INVALID_PARAMETER);
            assert_eq!(ReportHang(win.0, 0x8000_0000), STATUS_INVALID_PARAMETER);
            assert_eq!(ReportHang(win.0, 0xFFFF_FFFF), STATUS_INVALID_PARAMETER);

            // Destroyed window must be rejected.
            let cls = to_wide_z("STATIC");
            let temp_hwnd = CreateWindowExW(
                0,
                cls.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                8,
                8,
                HWND_MESSAGE as HWND,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            assert!(!temp_hwnd.is_null());
            assert_eq!(DestroyWindow(temp_hwnd), TRUE);
            assert_eq!(ReportHang(temp_hwnd, 0), STATUS_INVALID_PARAMETER);
        }
    }

    #[test]
    fn machine_cleanup_requires_an_unchanged_exclusive_report() {
        unsafe {
            let (root, mount) = make_isolated_allusers("rh_purge");
            let _env = AllUsersEnvGuard::set(Some(&root));
            let win = MessageWindowGuard::new();
            let queue = mount.root.join("rh_purge/Microsoft/Windows/WER/ReportQueue");
            let new_report = || {
                let before: Vec<_> = std::fs::read_dir(&queue).into_iter().flatten()
                    .map(|e| e.unwrap().path()).collect();
                assert_eq!(ReportHang(win.0, 0), STATUS_SUCCESS);
                std::fs::read_dir(&queue).unwrap().map(|e| e.unwrap().path())
                    .find(|p| !before.contains(p)).unwrap()
            };
            let replaced = new_report();
            let file = replaced.join("Report.wer");
            let bytes = std::fs::read(&file).unwrap();
            std::fs::rename(&file, mount.root.join("original")).unwrap();
            std::fs::write(&file, &bytes).unwrap();
            let extra = new_report();
            std::fs::write(extra.join("unrelated"), b"keep").unwrap();
            let locked = new_report();
            let guest = format!(r"{}\Microsoft\Windows\WER\ReportQueue\{}\Report.wer",
                root, locked.file_name().unwrap().to_str().unwrap());
            let handle = CreateFileW(to_wide_z(&guest).as_ptr(), GENERIC_READ, FILE_SHARE_READ,
                ptr::null_mut(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, ptr::null_mut());
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let clean = new_report();
            crate::misc::wer::purge_owned_machine_reports();
            assert!(!clean.exists());
            assert!(locked.join("Report.wer").exists());
            assert_eq!(CloseHandle(handle), TRUE);
            crate::misc::wer::purge_owned_machine_reports();
            assert!(!locked.exists());
            assert_eq!(std::fs::read(file).unwrap(), bytes);
            assert!(extra.join("Report.wer").exists());
            assert_eq!(std::fs::read(extra.join("unrelated")).unwrap(), b"keep");
        }
    }

    #[test]
    fn report_hang_queues_wer_report_consumable_by_wer_store_and_archive() {
        unsafe {
            let (root, _mount) = make_isolated_allusers("rh_pos");
            let _env = AllUsersEnvGuard::set(Some(&root));
            let win = MessageWindowGuard::new();

            let expected_pid = GetCurrentProcessId();
            let expected_tid = GetCurrentThreadId();
            let flags = 0x0000_0023u32;

            assert_eq!(ReportHang(win.0, flags), STATUS_SUCCESS);

            // Open the guest-local WER machine queue and enumerate the queued report.
            let mut h_store: HANDLE = ptr::null_mut();
            assert_eq!(WerpOpenMachineQueue(&mut h_store), S_OK);
            assert!(!h_store.is_null());
            assert_eq!(WerpEnumerateStoreStart(h_store), S_OK);

            let mut h_key: HANDLE = ptr::null_mut();
            assert_eq!(WerpEnumerateStoreNext(h_store, &mut h_key), S_OK);
            assert!(!h_key.is_null());
            let key_ptr = WerpGetWerStringData(h_key);
            assert!(!key_ptr.is_null());
            let key_str = from_wide(key_ptr);
            assert!(
                key_str.contains("AppHang_"),
                "unexpected queue key: {key_str}"
            );

            // Only one report was queued.
            assert_eq!(
                WerpEnumerateStoreNext(h_store, ptr::null_mut()),
                HR_NO_MORE_FILES
            );

            // Load the queued report via wer.dll and verify all metadata & state text.
            let mut h_rep: HANDLE = ptr::null_mut();
            assert_eq!(WerpLoadReport(h_store, key_ptr, &mut h_rep, 0, FALSE), S_OK);
            assert!(!h_rep.is_null());

            let mut ev_ptr: LPCWSTR = ptr::null();
            assert_eq!(WerpGetEventType(h_rep, &mut ev_ptr), S_OK);
            assert_eq!(from_wide(ev_ptr), EVENT_TYPE_APP_HANG);

            let mut rep_type: u32 = 0;
            assert_eq!(WerpGetReportType(h_rep, &mut rep_type), S_OK);
            assert_eq!(rep_type, WER_REPORT_APPLICATION_HANG);

            let mut consent: u32 = 0;
            assert_eq!(WerpGetReportFinalConsent(h_rep, &mut consent), S_OK);
            assert_eq!(consent, WER_CONSENT_NOT_ASKED);

            let mut store_type: u32 = 0;
            assert_eq!(WerpGetStoreType(h_rep, &mut store_type), S_OK);
            assert_eq!(store_type, E_STORE_MACHINE_QUEUE);

            let mut loc_buf = [0u16; 512];
            let mut loc_cch: u32 = loc_buf.len() as u32;
            assert_eq!(
                WerpGetStoreLocation(h_rep, loc_buf.as_mut_ptr(), &mut loc_cch),
                S_OK
            );
            assert!(from_wide(loc_buf.as_ptr()).contains("ReportQueue"));

            let mut rep_time = FILETIME::default();
            assert_eq!(WerpGetReportTime(h_rep, &mut rep_time), S_OK);
            assert_ne!(rep_time.to_u64(), 0);

            let mut info_ptr: *mut WER_REPORT_INFORMATION = ptr::null_mut();
            assert_eq!(WerpGetReportInformation(h_rep, &mut info_ptr), S_OK);
            assert!(!info_ptr.is_null());
            let info = ptr::read_unaligned(info_ptr);
            assert_eq!(from_wide(info.wzConsentKey.as_ptr()), EVENT_TYPE_APP_HANG);
            assert_eq!(from_wide(info.wzApplicationName.as_ptr()), "Unknown");

            let mut num_sigs: u32 = 0;
            assert_eq!(WerpGetNumSigParams(h_rep, &mut num_sigs), S_OK);
            assert_eq!(num_sigs, 3);

            let mut v0: LPCWSTR = ptr::null();
            let mut n0: LPCWSTR = ptr::null();
            assert_eq!(WerpGetSigParamByIndex(h_rep, 0, &mut v0, &mut n0), S_OK);
            assert_eq!(from_wide(n0), "Application Name");
            assert_eq!(from_wide(v0), "Unknown");

            let mut pid_val: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetTextFromReport(h_rep, to_wide_z("ProcessId").as_ptr(), &mut pid_val),
                S_OK
            );
            assert_eq!(from_wide(pid_val), expected_pid.to_string());

            let mut tid_val: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetTextFromReport(h_rep, to_wide_z("ThreadId").as_ptr(), &mut tid_val),
                S_OK
            );
            assert_eq!(from_wide(tid_val), expected_tid.to_string());

            let mut hwnd_val: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetTextFromReport(h_rep, to_wide_z("WindowHandle").as_ptr(), &mut hwnd_val),
                S_OK
            );
            assert_eq!(from_wide(hwnd_val), format!("0x{:x}", win.0 as usize));

            let mut flags_val: LPCWSTR = ptr::null();
            assert_eq!(
                WerpGetTextFromReport(h_rep, to_wide_z("HangFlags").as_ptr(), &mut flags_val),
                S_OK
            );
            assert_eq!(from_wide(flags_val), format!("0x{flags:x}"));

            assert_eq!(WerReportCloseHandle(h_rep), S_OK);

            // Archive the queued hang report into ReportArchive via wer.dll.
            let mut h_arch_key: HANDLE = ptr::null_mut();
            let mut archived: BOOL = FALSE;
            assert_eq!(
                WerpArchiveReport(h_store, key_ptr, FALSE, &mut h_arch_key, &mut archived),
                S_OK
            );
            assert_eq!(archived, TRUE);
            assert!(!h_arch_key.is_null());

            // Verify queue is now empty and archive contains the report.
            assert_eq!(WerpEnumerateStoreStart(h_store), S_OK);
            assert_eq!(
                WerpEnumerateStoreNext(h_store, ptr::null_mut()),
                HR_NO_MORE_FILES
            );

            let mut h_arch_store: HANDLE = ptr::null_mut();
            assert_eq!(WerpOpenMachineArchive(&mut h_arch_store), S_OK);
            let arch_key_ptr = WerpGetWerStringData(h_arch_key);
            assert!(!arch_key_ptr.is_null());
            let mut h_arch_rep: HANDLE = ptr::null_mut();
            assert_eq!(
                WerpLoadReport(h_arch_store, arch_key_ptr, &mut h_arch_rep, 0, FALSE),
                S_OK
            );
            let mut arch_store_type: u32 = 0;
            assert_eq!(WerpGetStoreType(h_arch_rep, &mut arch_store_type), 0x8007139fu32 as i32);
            let mut archived_event = ptr::null();
            assert_eq!(WerpGetEventType(h_arch_rep, &mut archived_event), S_OK);
            assert_eq!(from_wide(archived_event), EVENT_TYPE_APP_HANG);
            assert_eq!(WerReportCloseHandle(h_arch_rep), S_OK);
            assert_eq!(WerpDeleteReport(h_arch_store, arch_key_ptr), S_OK);

            WerpDestroyWerString(&mut h_arch_key);
            WerpDestroyWerString(&mut h_key);
            WerpCloseStore(h_arch_store);
            WerpCloseStore(h_store);
        }
    }

    #[test]
    fn report_hang_respects_wer_disabled_and_exclusions_and_missing_profile() {
        unsafe {
            let (root, _mount) = make_isolated_allusers("rh_pol");
            let _env = AllUsersEnvGuard::set(Some(&root));
            let win = MessageWindowGuard::new();

            // 1. Global WER Disabled = 1 blocks queueing.
            {
                let _disabled = RegValueGuard::set_dword(HKLM, WER_SETTINGS_SUBKEY, "Disabled", 1);
                assert_eq!(ReportHang(win.0, 0), STATUS_UNSUCCESSFUL);
            }

            // 2. WER ExcludedApplications blocks queueing.
            let unk_z = to_wide_z("Unknown");
            assert_eq!(WerAddExcludedApplication(unk_z.as_ptr(), TRUE), S_OK);
            assert_eq!(ReportHang(win.0, 0), STATUS_UNSUCCESSFUL);
            assert_eq!(WerRemoveExcludedApplication(unk_z.as_ptr(), TRUE), S_OK);

            // 3. Legacy PCHealth ExclusionList blocks queueing.
            {
                let _excl = RegValueGuard::set_dword(HKLM, EXCLUSION_LIST, "Unknown", 1);
                assert_eq!(ReportHang(win.0, 0), STATUS_UNSUCCESSFUL);
            }

            // 4. Missing/invalid ALLUSERSPROFILE directory fails cleanly without inventing a root.
            {
                let _bad = AllUsersEnvGuard::set(Some("Q:\\nonexistent_allusers_dir"));
                assert_eq!(ReportHang(win.0, 0), STATUS_UNSUCCESSFUL);
            }

            // 5. After clearing exclusions and restoring ALLUSERSPROFILE, ReportHang succeeds.
            assert_eq!(ReportHang(win.0, 0), STATUS_SUCCESS);
        }
    }

    #[test]
    fn read_guest_pe_metadata_parses_pe64_and_falls_back_cleanly() {
        unsafe {
            let (_root, _mount) = make_isolated_allusers("rh_pe");
            let mut pe = vec![0u8; 512];
            pe[0] = b'M';
            pe[1] = b'Z';
            pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
            pe[0x80..0x84].copy_from_slice(b"PE\0\0");
            pe[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
            pe[0x88..0x8c].copy_from_slice(&0x6543_210Fu32.to_le_bytes());
            pe[0x94..0x96].copy_from_slice(&0x00F0u16.to_le_bytes());
            pe[0x98..0x9a].copy_from_slice(&0x020Bu16.to_le_bytes());
            pe[0x98 + 44..0x98 + 46].copy_from_slice(&10u16.to_le_bytes());
            pe[0x98 + 46..0x98 + 48].copy_from_slice(&2u16.to_le_bytes());

            let pe_path = "Q:\\rh_pe\\sample.exe";
            let mut guard = QueuedDirGuard::new(to_wide_z(&_root));
            assert!(write_new_file_all(to_wide_z(pe_path), &pe, &mut guard));
            assert_eq!(read_guest_pe_metadata(pe_path), (0x6543_210F, 10, 2));

            let bad_path = "Q:\\rh_pe\\not_pe.bin";
            let mut other = QueuedDirGuard::new(to_wide_z(&_root));
            assert!(write_new_file_all(to_wide_z(bad_path), b"not a pe image", &mut other));
            assert_eq!(read_guest_pe_metadata(bad_path), (0, 0, 0));
            assert_eq!(read_guest_pe_metadata("Q:\\rh_pe\\missing.exe"), (0, 0, 0));
            assert_eq!(read_guest_pe_metadata(""), (0, 0, 0));
        }
    }
}
