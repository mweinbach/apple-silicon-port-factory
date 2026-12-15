//! Guest-local `wer.dll` report consent policy, disabled-state queries,
//! response URL metadata reader, and local store archiving.
//!
//! # Static ABI & behavioral evidence
//! Verified via read-only PE/CodeView/PDB symbol mapping and
//! `llvm-objdump -d --no-show-raw-insn --print-imm-hex` against official
//! Microsoft x64 retail `wer.dll` binaries and matching public `Wer.pdb` files:
//!
//! 1. **Windows 10 RTM (`10.0.10240.16384`) x64 `wer.dll`** (MSDL key
//!    `559F39229e000`, SHA-256
//!    `1968e163cc16e0929fb13cb1079f199dfcf48b6bec9ef943c21ce1355b7f3dd4`;
//!    RSDS `Wer.pdb` `12AA57E03C254504B6D2F890DDCA30D71`):
//!    - `WerpGetReportConsent` (ord `#120`, RVA `0x08b60`) ->
//!      `CSettings::LoadSettings` (`0x63994`), 4-tier registry precedence
//!      (`HKLM\Policies`, `HKLM`, `HKCU\Policies`, `HKCU`) for
//!      `Consent\DefaultConsent`, `Consent\DefaultOverrideBehavior`,
//!      `Consent\<wzConsentKey>`, `NewUserDefaultConsent` fallback, and
//!      consent resolution (`0x640a1..0x64183`).
//!    - `WerpIsDisabled` (ord `#122`, RVA `0x0a840`) ->
//!      `CReport::IsReportDisabled` (`0x188f8`), `CSettings::GetValue`
//!      (`0x637fc`), `WerpIsSysprepLocked` (`0x0af78`).
//!    - `WerpGetResponseUrl` (ord `#43`, RVA `0x072d0`,
//!      `?WerpGetResponseUrl@@YAJPEAXPEAPEBG@Z`) -> reads `CResponse`
//!      `Response.AutoLaunch` (`CReport+0x60`) falling back to `Response.Str`
//!      (`CReport+0x40`) populated by `CResponse::ReadFromIniParser` (`0x1d98c`).
//!    - `WerpArchiveReport` (ord `#8`, RVA `0x0a450`,
//!      `?WerpArchiveReport@@YAJPEAXPEBGHPEAPEAXPEAH@Z`) ->
//!      `WerpLoadReportInternal`, `CReportManager::AddReportToArchive`
//!      (`0x2e8b0`), `CReportArchive::GetArchiveSetting` (`0x1a88c`),
//!      `CReportStore::DeleteReportFromStore`, `WerpInitWerString`.
//!
//! 2. **Windows 10/11 reference x64 `wer.dll`** (SHA-256
//!    `c1c0dfb490790a1dd40af49c757cdb36a18a7b3cfaeaf1598267ecae84f60456`;
//!    RSDS `Wer.pdb` `3AC55CE2441D7EDF58D0DC5BB29D06881`):
//!    - Confirms identical ABI and semantics for `WerpGetReportConsent`
//!      (`0x53a40`), `WerpIsDisabled` (`0x54c70`), and `WerpArchiveReport`
//!      (`0x51f90`).
//!
//! # Scope and withheld exports
//! - Strictly guest-local: operates only on live `HREPORT` handles, guest
//!   virtual registry keys (`HKLM`/`HKCU`), guest `%ALLUSERSPROFILE%`, and
//!   guest virtual filesystem paths.
//! - Report callbacks and AppCompat data are handled by `recovery466` and `werr187`.
//! - Historical Vista/Win7/Win8 exports absent from Windows 10 RTM (`10240`)
//!   (`WerpAddSecondaryParameter`, `WerpGetNumSecParams`,
//!   `WerpGetSecParamByIndex`, `WerpAddTextToReport`), ABI-divergent
//!   `WerpCreateMachineStore`, and network/UI/service
//!   exports remain withheld.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::{HashMap, HashSet};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::file::{
    CopyFileW, CreateDirectoryW, CreateFileW, DeleteFileW, FindClose, FindFirstFileW,
    FindNextFileW, GetFileAttributesW, GetFileSizeEx, MoveFileExW, ReadFile, RemoveDirectoryW,
    INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::process::{ExpandEnvironmentStringsW, GetCurrentProcessId};
use crate::kernel32::threads::CloseHandle;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::err::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_DIR_NOT_EMPTY, ERROR_FILE_NOT_FOUND,
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES,
    ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, ERROR_SUCCESS,
};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, FALSE, HANDLE, HRESULT, INVALID_HANDLE_VALUE,
    LPCWSTR, S_FALSE, S_OK, TRUE,
};

use super::{
    hresult_from_win32, wer_state, WerReportCloseHandle, WerpDestroyWerString,
    WerpGetFilePathByIndex, WerpGetNumFiles, WerpGetReportFlags, WerpGetReportInformation,
    WerpGetStoreLocation, WerpGetWerStringData, WerpLoadReport, WER_CONSENT_ALWAYS_PROMPT,
    WER_CONSENT_APPROVED, WER_CONSENT_DENIED, WER_CONSENT_MAX, WER_CONSENT_NOT_ASKED,
    WER_REPORT_INFORMATION,
};

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_DWORD: u32 = 4;

const DELETE_ACCESS: u32 = 0x0001_0000;
const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_SHARE_DELETE: u32 = 0x0000_0004;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_READONLY: u32 = 0x0000_0001;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

const WER_REPORT_FLAG_NO_ARCHIVE: u32 = 0x0000_0100;

const MAX_WIDE_SCAN: usize = 32768;
const MAX_REPORT_WER_BYTES: usize = 4 * 1024 * 1024;
const MAX_REPORT_FILES: usize = 1024;
const MAX_ARCHIVE_COLLISIONS: u32 = 50;
const MAX_STAGE_ATTEMPTS: u32 = 128;
const WIN32_FIND_DATAW_SIZE: usize = 592;

// Forbidden report-key / flat-entry characters matching store58.rs (`wer.dll` 0x68579..0x6859c).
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

const WER_POLICY_ROOT: &str = "Software\\Policies\\Microsoft\\Windows\\Windows Error Reporting";
const WER_SETTINGS_ROOT: &str = "Software\\Microsoft\\Windows\\Windows Error Reporting";
const WER_LEGACY_EXCLUDED: &str =
    "Software\\Microsoft\\Windows Error Reporting\\ExcludedApplications";
const WER_SYSPREP_LOCK: &str =
    "Software\\Microsoft\\Windows\\Windows Error Reporting\\SysprepLock";

const POLICY_TIERS: [(HANDLE, &str); 4] = [
    (HKEY_LOCAL_MACHINE, WER_POLICY_ROOT),
    (HKEY_LOCAL_MACHINE, WER_SETTINGS_ROOT),
    (HKEY_CURRENT_USER, WER_POLICY_ROOT),
    (HKEY_CURRENT_USER, WER_SETTINGS_ROOT),
];

const MACHINE_TIERS: [(HANDLE, &str); 2] = [
    (HKEY_LOCAL_MACHINE, WER_POLICY_ROOT),
    (HKEY_LOCAL_MACHINE, WER_SETTINGS_ROOT),
];

static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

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

struct FindHandleGuard(HANDLE);

impl Drop for FindHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = FindClose(self.0);
            }
        }
    }
}

/// Manages output ownership and rollback of `phArchiveKey` (`WER_STRING_HANDLE *`).
///
/// - `out == NULL`: optional output, no-op.
/// - `*out == NULL`: allocates a new `WER_STRING_HANDLE` when staged and destroys
///   it back to `NULL` if rolled back.
/// - `*out != NULL`: verifies upfront that `*out` is an existing live
///   `WER_STRING_HANDLE` owned by `wer52`, snapshots its prior contents, reuses
///   the handle on commit, and restores its prior contents on rollback.
struct ArchiveKeyGuard {
    out: *mut HANDLE,
    was_null: bool,
    prev_units: Option<Vec<u16>>,
    touched: bool,
    committed: bool,
}

impl ArchiveKeyGuard {
    unsafe fn prepare(out: *mut HANDLE) -> Result<Self, HRESULT> {
        if out.is_null() {
            return Ok(Self {
                out,
                was_null: false,
                prev_units: None,
                touched: false,
                committed: false,
            });
        }
        let existing = ptr::read_unaligned(out);
        if existing.is_null() {
            return Ok(Self {
                out,
                was_null: true,
                prev_units: None,
                touched: false,
                committed: false,
            });
        }
        let prev_ptr = WerpGetWerStringData(existing);
        if prev_ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        let prev_units = wide_units(prev_ptr, MAX_WIDE_SCAN).ok_or(E_INVALIDARG)?;
        Ok(Self {
            out,
            was_null: false,
            prev_units: Some(prev_units),
            touched: false,
            committed: false,
        })
    }

    unsafe fn stage(&mut self, wide: Box<[u16]>) -> Result<(), HRESULT> {
        if self.out.is_null() {
            return Ok(());
        }
        let hr = super::wer52::set_wer_string(self.out, wide);
        if hr < 0 {
            return Err(hr);
        }
        self.touched = true;
        Ok(())
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for ArchiveKeyGuard {
    fn drop(&mut self) {
        if self.committed || !self.touched || self.out.is_null() {
            return;
        }
        unsafe {
            if self.was_null {
                WerpDestroyWerString(self.out);
            } else if let Some(prev) = self.prev_units.as_deref() {
                let _ = super::wer52::set_wer_string(self.out, units_to_boxed_z(prev));
            }
        }
    }
}

/// Cleans up a newly created archive directory and any copied files on rollback.
struct ArchiveDirGuard {
    dst_dir_z: Vec<u16>,
    copied_files: Vec<Vec<u16>>,
    committed: bool,
}

impl ArchiveDirGuard {
    fn new(dst_dir_z: Vec<u16>) -> Self {
        Self {
            dst_dir_z,
            copied_files: Vec::new(),
            committed: false,
        }
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for ArchiveDirGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        unsafe {
            for cf in self.copied_files.iter().rev() {
                let _ = DeleteFileW(cf.as_ptr());
            }
            let _ = RemoveDirectoryW(self.dst_dir_z.as_ptr());
        }
    }
}

/// Stages queue files into a temporary sibling directory via same-volume renames
/// so any partial failure during queue deletion restores every file back into the
/// original queue report directory with zero data loss.
struct QueueStageGuard {
    stage_dir_z: Vec<u16>,
    moved: Vec<(Vec<u16>, Vec<u16>)>, // (orig_queue_file_z, staged_file_z)
    committed: bool,
}

impl QueueStageGuard {
    fn new(stage_dir_z: Vec<u16>) -> Self {
        Self {
            stage_dir_z,
            moved: Vec::new(),
            committed: false,
        }
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for QueueStageGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.committed {
                for (orig_z, staged_z) in self.moved.iter().rev() {
                    let _ = MoveFileExW(staged_z.as_ptr(), orig_z.as_ptr(), 0);
                }
            } else {
                for (_, staged_z) in &self.moved {
                    let _ = DeleteFileW(staged_z.as_ptr());
                }
            }
            let _ = RemoveDirectoryW(self.stage_dir_z.as_ptr());
        }
    }
}

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, std::mem::size_of::<T>(), true).is_none()
}

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    let a_end = a.saturating_add(a_len);
    let b_end = b.saturating_add(b_len);
    a < b_end && b < a_end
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

fn units_to_vec_z(units: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len() + 1);
    out.extend_from_slice(units);
    out.push(0);
    out
}

fn units_to_boxed_z(units: &[u16]) -> Box<[u16]> {
    units_to_vec_z(units).into_boxed_slice()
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

fn is_path_sep(c: u16) -> bool {
    matches!(c, 0x005C | 0x002F)
}

fn trim_trailing_seps(units: &[u16]) -> &[u16] {
    let mut end = units.len();
    while end > 0 && is_path_sep(units[end - 1]) {
        end -= 1;
    }
    &units[..end]
}

fn extract_basename_units(units: &[u16]) -> &[u16] {
    match units
        .iter()
        .rposition(|&c| is_path_sep(c) || c == b':' as u16)
    {
        Some(pos) => &units[pos + 1..],
        None => units,
    }
}

fn parent_dir_units(dir: &[u16]) -> Option<(&[u16], &[u16])> {
    let trimmed = trim_trailing_seps(dir);
    let pos = trimmed.iter().rposition(|&c| is_path_sep(c))?;
    let parent = &trimmed[..pos];
    let base = &trimmed[pos + 1..];
    if parent.is_empty() || base.is_empty() {
        return None;
    }
    Some((parent, base))
}

fn join_path_units(dir: &[u16], child: &[u16]) -> Vec<u16> {
    let dir = trim_trailing_seps(dir);
    let mut out = Vec::with_capacity(dir.len() + 1 + child.len());
    out.extend_from_slice(dir);
    out.push(b'\\' as u16);
    out.extend_from_slice(child);
    out
}

fn is_dot_or_dotdot(units: &[u16]) -> bool {
    units == [b'.' as u16] || units == [b'.' as u16, b'.' as u16]
}

fn has_traversal_or_special_prefix(units: &[u16]) -> bool {
    if units.is_empty() || units.contains(&0) {
        return true;
    }
    if units.len() >= 2 && is_path_sep(units[0]) && is_path_sep(units[1]) {
        return true;
    }
    let start = if units.len() >= 2 && units[1] == b':' as u16 {
        2
    } else {
        0
    };
    let mut i = start;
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
        if is_dot_or_dotdot(seg) {
            return true;
        }
    }
    false
}

fn is_safe_flat_filename(units: &[u16]) -> bool {
    if units.is_empty() || units.iter().all(|&c| c == b'.' as u16) {
        return false;
    }
    !units.iter().any(|&c| {
        c < 0x20
            || matches!(
                c,
                0x005C // '\'
                | 0x002F // '/'
                | 0x003A // ':'
                | 0x003C // '<'
                | 0x003E // '>'
                | 0x0022 // '"'
                | 0x007C // '|'
                | 0x002A // '*'
                | 0x003F // '?'
            )
    })
}

fn is_safe_report_key_name(units: &[u16]) -> bool {
    is_safe_flat_filename(units) && !units.iter().any(|c| FORBIDDEN_KEY_CHARS.contains(c))
}

fn is_same_or_child_path_ci(path: &[u16], ancestor: &[u16]) -> bool {
    let p = trim_trailing_seps(path);
    let a = trim_trailing_seps(ancestor);
    if p.len() < a.len() || !eq_wide_ascii_ci(&p[..a.len()], a) {
        return false;
    }
    p.len() == a.len() || is_path_sep(p[a.len()])
}

fn find_data_attrs(buf: &[u8; WIN32_FIND_DATAW_SIZE]) -> u32 {
    u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]])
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

fn report_live_and_final_consent(handle: HANDLE) -> Option<u32> {
    if handle.is_null() {
        return None;
    }
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    st.reports
        .get(&(handle as usize))
        .map(|r| r.submission.final_consent)
}

unsafe fn read_live_report_metadata(handle: HANDLE) -> Option<(Vec<u16>, Vec<u16>, u32)> {
    let final_consent = report_live_and_final_consent(handle)?;
    let mut info_ptr: *mut WER_REPORT_INFORMATION = ptr::null_mut();
    if WerpGetReportInformation(handle, &mut info_ptr) < 0 || info_ptr.is_null() {
        return None;
    }
    let consent_arr = ptr::read_unaligned(ptr::addr_of!((*info_ptr).wzConsentKey));
    let app_arr = ptr::read_unaligned(ptr::addr_of!((*info_ptr).wzApplicationName));
    let consent_len = consent_arr
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(consent_arr.len());
    let app_len = app_arr.iter().position(|&c| c == 0).unwrap_or(app_arr.len());
    Some((
        consent_arr[..consent_len].to_vec(),
        app_arr[..app_len].to_vec(),
        final_consent,
    ))
}

// ---------------------------------------------------------------------------
// Guest registry policy evaluation (CSettings::LoadSettings / GetValue)
// ---------------------------------------------------------------------------

unsafe fn reg_query_dword_raw(root: HANDLE, subkey: &str, value_z: &[u16]) -> Option<u32> {
    let sub_z = to_wide_z(subkey);
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(root, sub_z.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return None;
    }
    let mut ty: u32 = 0;
    let mut data = [0u8; 4];
    let mut len: u32 = 4;
    let res = RegQueryValueExW(
        hkey,
        value_z.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        data.as_mut_ptr(),
        &mut len,
    );
    RegCloseKey(hkey);
    if res == ERROR_SUCCESS && ty == REG_DWORD && len == 4 {
        Some(u32::from_le_bytes(data))
    } else {
        None
    }
}

unsafe fn reg_query_tier_dword(
    tiers: &[(HANDLE, &str)],
    subpath: Option<&str>,
    value_z: &[u16],
) -> Option<u32> {
    for &(root, base) in tiers {
        let key = match subpath {
            Some(sub) => format!("{base}\\{sub}"),
            None => base.to_owned(),
        };
        if let Some(val) = reg_query_dword_raw(root, &key, value_z) {
            return Some(val);
        }
    }
    None
}

pub(super) unsafe fn is_sysprep_locked() -> bool {
    let sub_z = to_wide_z(WER_SYSPREP_LOCK);
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        sub_z.as_ptr(),
        0,
        0x101, // KEY_QUERY_VALUE | KEY_WOW64_64KEY (WerpIsSysprepLocked)
        &mut hkey,
    ) == ERROR_SUCCESS
    {
        RegCloseKey(hkey);
        true
    } else {
        false
    }
}

/// Evaluates `CSettings::LoadSettings` consent resolution verified at
/// `wer.dll` `10.0.10240.16384` RVA `0x63994..0x64183`.
unsafe fn resolve_report_consent(consent_key: &[u16], requested_consent: u32) -> u32 {
    // 0x640bb..0x640d8: explicit Denied -> 0, explicit AlwaysPrompt -> 1.
    if requested_consent == WER_CONSENT_DENIED {
        return 0;
    }
    if requested_consent == WER_CONSENT_ALWAYS_PROMPT {
        return 1;
    }

    let default_consent_name = to_wide_z("DefaultConsent");
    let override_behavior_name = to_wide_z("DefaultOverrideBehavior");

    // 0x63b77..0x63c85: if HKCU\...\Consent\DefaultConsent is absent,
    // HKLM\...\Consent\NewUserDefaultConsent provides the user fallback.
    let mut default_setting =
        reg_query_tier_dword(&POLICY_TIERS, Some("Consent"), &default_consent_name);
    if default_setting.is_none() {
        let new_user_name = to_wide_z("NewUserDefaultConsent");
        let hklm_consent = format!("{WER_SETTINGS_ROOT}\\Consent");
        default_setting = reg_query_dword_raw(HKEY_LOCAL_MACHINE, &hklm_consent, &new_user_name);
    }

    let default_is_set = default_setting.is_some();
    let default_clamped = match default_setting {
        Some(v) if (1..=4).contains(&v) => v,
        _ => 1,
    };

    let override_raw =
        reg_query_tier_dword(&POLICY_TIERS, Some("Consent"), &override_behavior_name).unwrap_or(0);
    let override_behavior = if override_raw >= 2 { 0 } else { override_raw };

    let per_key_setting = if consent_key.is_empty() {
        None
    } else {
        let key_z = units_to_vec_z(consent_key);
        reg_query_tier_dword(&POLICY_TIERS, Some("Consent"), &key_z)
    };

    let mut effective = match per_key_setting {
        None => default_clamped,
        Some(raw) => {
            let key_clamped = if raw >= 5 { 1 } else { raw };
            if !default_is_set || override_behavior == 0 {
                key_clamped
            } else {
                default_clamped
            }
        }
    };

    // 0x64155..0x6416b: WerConsentApproved (2) raises effective consent to at least 2.
    if requested_consent == WER_CONSENT_APPROVED && effective < 2 {
        effective = 2;
    }
    effective
}

unsafe fn is_globally_disabled() -> bool {
    let disabled_name = to_wide_z("Disabled");
    let disabled_val = reg_query_tier_dword(&POLICY_TIERS, None, &disabled_name).unwrap_or(0);
    disabled_val == 1 || is_sysprep_locked()
}

unsafe fn is_application_excluded(app_name: &[u16]) -> bool {
    let tail = extract_basename_units(app_name);
    if tail.is_empty() {
        return false;
    }
    let val_z = units_to_vec_z(tail);
    if reg_query_tier_dword(&POLICY_TIERS, Some("ExcludedApplications"), &val_z).is_some() {
        return true;
    }
    // Also honor legacy `WerAddExcludedApplication` path (`wer.rs`).
    reg_query_dword_raw(HKEY_LOCAL_MACHINE, WER_LEGACY_EXCLUDED, &val_z).is_some()
        || reg_query_dword_raw(HKEY_CURRENT_USER, WER_LEGACY_EXCLUDED, &val_z).is_some()
}

/// Evaluates `CReportArchive::GetArchiveSetting` (`10.0.10240.16384` RVA `0x1a88c`)
/// for machine stores: returns `0` (disabled), `1` (Report.wer only), or `2` (all data).
unsafe fn get_machine_archive_setting() -> u32 {
    let disable_name = to_wide_z("DisableArchive");
    if reg_query_tier_dword(&MACHINE_TIERS, None, &disable_name) == Some(1) {
        return 0;
    }
    let cfg_name = to_wide_z("ConfigureArchive");
    match reg_query_tier_dword(&MACHINE_TIERS, None, &cfg_name) {
        Some(v @ 1..=2) => v,
        _ => 1,
    }
}

// ---------------------------------------------------------------------------
// Guest VFS & Report.wer helpers
// ---------------------------------------------------------------------------

unsafe fn read_guest_wer_file_strict(path_z: &[u16]) -> Result<Vec<u8>, HRESULT> {
    let attrs = GetFileAttributesW(path_z.as_ptr());
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_FILE_NOT_FOUND,
        )));
    }
    if (attrs & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) != 0 {
        return Err(E_INVALIDARG);
    }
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
        let mut chunk = 0u32;
        let rem = (target_len - total) as u32;
        if ReadFile(
            fh,
            buf[total..].as_mut_ptr().cast(),
            rem,
            &mut chunk,
            ptr::null_mut(),
        ) == FALSE
        {
            let err = current_last_error_or(ERROR_INVALID_DATA);
            CloseHandle(fh);
            return Err(hresult_from_win32(err));
        }
        if chunk == 0 {
            break;
        }
        total += chunk as usize;
    }
    CloseHandle(fh);
    if total != target_len {
        return Err(hresult_from_win32(ERROR_INVALID_DATA));
    }
    Ok(buf)
}

fn parse_wer_kv_bytes(raw: &[u8]) -> Option<HashMap<String, Vec<u16>>> {
    if raw.is_empty() || raw.len() % 2 != 0 || raw.len() > MAX_REPORT_WER_BYTES {
        return None;
    }
    let mut units = Vec::with_capacity(raw.len() / 2);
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
        let k_start = i;
        while i < n
            && slice[i] != b'=' as u16
            && slice[i] != b'\r' as u16
            && slice[i] != b'\n' as u16
        {
            i += 1;
        }
        if i >= n {
            break;
        }
        if slice[i] != b'=' as u16 {
            continue;
        }
        let key_u = &slice[k_start..i];
        i += 1;
        let v_start = i;
        while i < n && slice[i] != b'\r' as u16 && slice[i] != b'\n' as u16 {
            i += 1;
        }
        let val_u = &slice[v_start..i];
        if !key_u.is_empty() {
            map.insert(
                String::from_utf16_lossy(key_u).to_ascii_lowercase(),
                val_u.to_vec(),
            );
        }
    }
    Some(map)
}

unsafe fn query_report_store_dir(handle: HANDLE) -> Result<Option<Vec<u16>>, HRESULT> {
    let mut needed: u32 = 0;
    let hr = WerpGetStoreLocation(handle, ptr::null_mut(), &mut needed);
    if hr == S_FALSE {
        return Ok(None);
    }
    if hr != hresult_from_win32(ERROR_INSUFFICIENT_BUFFER) || needed <= 1 {
        return if hr < 0 { Err(hr) } else { Ok(None) };
    }
    let mut buf = vec![0u16; needed as usize];
    let mut cap = needed;
    let hr2 = WerpGetStoreLocation(handle, buf.as_mut_ptr(), &mut cap);
    if hr2 < 0 {
        return Err(hr2);
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    buf.truncate(len);
    Ok(Some(trim_trailing_seps(&buf).to_vec()))
}

unsafe fn resolve_machine_archive_root() -> Result<Vec<u16>, HRESULT> {
    let tmpl_z = to_wide_z("%ALLUSERSPROFILE%\\Microsoft\\Windows\\WER\\ReportArchive");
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
    if trimmed.is_empty()
        || trimmed.contains(&(b'%' as u16))
        || has_traversal_or_special_prefix(&trimmed)
    {
        return Err(E_INVALIDARG);
    }
    Ok(trimmed)
}

unsafe fn ensure_guest_dir_chain(dir: &[u16]) -> Result<(), HRESULT> {
    let trimmed = trim_trailing_seps(dir);
    if trimmed.is_empty() || has_traversal_or_special_prefix(trimmed) {
        return Err(E_INVALIDARG);
    }
    let mut idx = 0usize;
    // Skip drive root `X:\`
    if trimmed.len() >= 2 && trimmed[1] == b':' as u16 {
        idx = 2;
        while idx < trimmed.len() && is_path_sep(trimmed[idx]) {
            idx += 1;
        }
    }
    while idx < trimmed.len() {
        while idx < trimmed.len() && is_path_sep(trimmed[idx]) {
            idx += 1;
        }
        if idx >= trimmed.len() {
            break;
        }
        while idx < trimmed.len() && !is_path_sep(trimmed[idx]) {
            idx += 1;
        }
        let prefix_z = units_to_vec_z(&trimmed[..idx]);
        if CreateDirectoryW(prefix_z.as_ptr(), ptr::null_mut()) == FALSE {
            let err = current_last_error_or(ERROR_PATH_NOT_FOUND);
            let attrs = GetFileAttributesW(prefix_z.as_ptr());
            if attrs == INVALID_FILE_ATTRIBUTES
                || (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0
                || (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                return Err(if err == ERROR_ALREADY_EXISTS {
                    E_INVALIDARG
                } else {
                    hresult_from_win32(err)
                });
            }
        } else {
            let attrs = GetFileAttributesW(prefix_z.as_ptr());
            if attrs == INVALID_FILE_ATTRIBUTES
                || (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0
                || (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                return Err(E_INVALIDARG);
            }
        }
    }
    Ok(())
}

/// Validates a flat queue report directory before any archive write or queue
/// mutation: verifies non-reparse directory & `Report.wer`, rejects unexpected
/// files/subdirectories/reparse points/read-only files, and probes `DELETE`
/// sharing access on every file so locked files fail cleanly with zero loss.
///
/// Returns `(parent_dir, file_names_with_report_wer_last)`.
unsafe fn preflight_queue_report_dir(src_dir: &[u16]) -> Result<(Vec<u16>, Vec<Vec<u16>>), HRESULT> {
    if has_traversal_or_special_prefix(src_dir) {
        return Err(E_INVALIDARG);
    }
    let (src_parent, src_base) = parent_dir_units(src_dir).ok_or(E_INVALIDARG)?;
    if !is_safe_report_key_name(src_base) {
        return Err(E_INVALIDARG);
    }

    let dir_z = units_to_vec_z(src_dir);
    let dir_attrs = GetFileAttributesW(dir_z.as_ptr());
    if dir_attrs == INVALID_FILE_ATTRIBUTES {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_PATH_NOT_FOUND,
        )));
    }
    if (dir_attrs & FILE_ATTRIBUTE_DIRECTORY) == 0
        || (dir_attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(hresult_from_win32(ERROR_PATH_NOT_FOUND));
    }

    let wer_name: Vec<u16> = "Report.wer".encode_utf16().collect();
    let src_wer_z = units_to_vec_z(&join_path_units(src_dir, &wer_name));
    let wer_attrs = GetFileAttributesW(src_wer_z.as_ptr());
    if wer_attrs == INVALID_FILE_ATTRIBUTES {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_FILE_NOT_FOUND,
        )));
    }
    if (wer_attrs & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) != 0 {
        return Err(E_INVALIDARG);
    }
    if (wer_attrs & FILE_ATTRIBUTE_READONLY) != 0 {
        return Err(hresult_from_win32(ERROR_ACCESS_DENIED));
    }

    let raw = read_guest_wer_file_strict(&src_wer_z)?;
    let kv = parse_wer_kv_bytes(&raw).ok_or_else(|| hresult_from_win32(ERROR_INVALID_DATA))?;
    if !kv.contains_key("eventtype") {
        return Err(hresult_from_win32(ERROR_INVALID_DATA));
    }

    let mut allowed = HashSet::new();
    for i in 0..MAX_REPORT_FILES {
        if let Some(path) = kv.get(&format!("file[{i}].path")) {
            let base = extract_basename_units(path);
            if !base.is_empty() {
                allowed.insert(String::from_utf16_lossy(base).to_ascii_lowercase());
            }
        }
    }

    let search_z = units_to_vec_z(&join_path_units(src_dir, &[b'*' as u16]));
    let mut buf = [0u8; WIN32_FIND_DATAW_SIZE];
    let hfind = FindFirstFileW(search_z.as_ptr(), buf.as_mut_ptr());
    if hfind == INVALID_HANDLE_VALUE {
        return Err(hresult_from_win32(current_last_error_or(
            ERROR_FILE_NOT_FOUND,
        )));
    }
    let _find_guard = FindHandleGuard(hfind);

    let mut attachments: Vec<Vec<u16>> = Vec::new();
    let mut wer_entry: Option<Vec<u16>> = None;

    loop {
        let name = find_data_name_units(&buf);
        if !name.is_empty() && !is_dot_or_dotdot(&name) {
            let eattrs = find_data_attrs(&buf);
            if (eattrs & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) != 0 {
                return Err(E_INVALIDARG);
            }
            if !is_safe_report_key_name(&name) {
                return Err(E_INVALIDARG);
            }
            if (eattrs & FILE_ATTRIBUTE_READONLY) != 0 {
                return Err(hresult_from_win32(ERROR_ACCESS_DENIED));
            }
            let lc = String::from_utf16_lossy(&name).to_ascii_lowercase();
            if lc == "report.wer" {
                wer_entry = Some(name.clone());
            } else {
                if !allowed.remove(&lc) {
                    return Err(E_INVALIDARG);
                }
                attachments.push(name.clone());
            }

            // Probe DELETE sharing lease before any archive write or staging move.
            let file_z = units_to_vec_z(&join_path_units(src_dir, &name));
            let fh = CreateFileW(
                file_z.as_ptr(),
                DELETE_ACCESS,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            );
            if fh == INVALID_HANDLE_VALUE {
                return Err(hresult_from_win32(current_last_error_or(
                    ERROR_SHARING_VIOLATION,
                )));
            }
            CloseHandle(fh);
        }

        if FindNextFileW(hfind, buf.as_mut_ptr()) == FALSE {
            let err = current_last_error_or(ERROR_NO_MORE_FILES);
            if err != ERROR_NO_MORE_FILES {
                return Err(hresult_from_win32(err));
            }
            break;
        }
    }

    let Some(wer_name_entry) = wer_entry else {
        return Err(hresult_from_win32(ERROR_FILE_NOT_FOUND));
    };
    attachments.push(wer_name_entry);
    Ok((src_parent.to_vec(), attachments))
}

unsafe fn create_stage_dir(src_parent: &[u16]) -> Result<Vec<u16>, HRESULT> {
    let pid = GetCurrentProcessId();
    for _ in 0..MAX_STAGE_ATTEMPTS {
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        // Zero underscores so store enumeration (`*_*_*_*_*`) never matches a stage dir.
        let name: Vec<u16> = format!(".werstage-{pid:04X}-{seq:04X}")
            .encode_utf16()
            .collect();
        let cand = join_path_units(src_parent, &name);
        let cand_z = units_to_vec_z(&cand);
        if CreateDirectoryW(cand_z.as_ptr(), ptr::null_mut()) != FALSE {
            return Ok(cand);
        }
        let err = current_last_error_or(ERROR_ALREADY_EXISTS);
        if err != ERROR_ALREADY_EXISTS {
            return Err(hresult_from_win32(err));
        }
    }
    Err(E_FAIL)
}

fn ensure_five_segment_archive_name(base: &[u16]) -> Vec<u16> {
    let underscores = base.iter().filter(|&&c| c == b'_' as u16).count();
    if underscores >= 4 {
        base.to_vec()
    } else {
        let mut out: Vec<u16> = "Report_0_0_0_".encode_utf16().collect();
        out.extend_from_slice(base);
        out
    }
}

fn eq_wide_ascii_ci(a: &[u16], b: &[u16]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(&x, &y)| {
        let lx = if x <= 0x7F {
            (x as u8).to_ascii_lowercase() as u16
        } else {
            x
        };
        let ly = if y <= 0x7F {
            (y as u8).to_ascii_lowercase() as u16
        } else {
            y
        };
        lx == ly
    })
}

// ---------------------------------------------------------------------------
// Exported guest-local WER policy, metadata & archive APIs
// ---------------------------------------------------------------------------

/// `WerpGetReportConsent` (`wer.dll` `10.0.10240.16384` RVA `0x08b60`,
/// Win10/11 RVA `0x53a40`).
///
/// Computes the effective consent setting (`0..=4`) for a live report handle
/// from guest registry WER consent policies (`HKLM\Policies`, `HKLM`,
/// `HKCU\Policies`, `HKCU`) combined with the caller's `dwConsent` (`0..=4`).
pub unsafe extern "win64" fn WerpGetReportConsent(
    hReportHandle: HANDLE,
    dwConsent: u32,
    pConsent: *mut u32,
) -> HRESULT {
    if !pConsent.is_null() && !writable(pConsent) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || pConsent.is_null() || dwConsent >= WER_CONSENT_MAX {
        return E_INVALIDARG;
    }
    let Some((consent_key, _app_name, _final_consent)) = read_live_report_metadata(hReportHandle)
    else {
        return E_INVALIDARG;
    };
    let effective = resolve_report_consent(&consent_key, dwConsent);
    ptr::write_unaligned(pConsent, effective);
    S_OK
}

/// `WerpIsDisabled` (`wer.dll` `10.0.10240.16384` RVA `0x0a840`,
/// Win10/11 RVA `0x54c70`).
///
/// Queries whether WER is disabled globally (`hReportHandle == NULL`) or for
/// a specific live report (`hReportHandle != NULL`, checking excluded
/// applications, global `Disabled` policy, denied consent, and `SysprepLock`).
/// Matches retail `wer.dll`: NULL/unwritable `pbDisabled` returns `E_INVALIDARG`;
/// non-NULL invalid/closed `hReportHandle` returns `E_FAIL`.
pub unsafe extern "win64" fn WerpIsDisabled(
    hReportHandle: HANDLE,
    pbDisabled: *mut BOOL,
) -> HRESULT {
    if !writable(pbDisabled) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() {
        let disabled = if is_globally_disabled() { TRUE } else { FALSE };
        ptr::write_unaligned(pbDisabled, disabled);
        return S_OK;
    }
    let Some((consent_key, app_name, final_consent)) = read_live_report_metadata(hReportHandle)
    else {
        return E_FAIL;
    };
    let effective_consent = resolve_report_consent(&consent_key, WER_CONSENT_NOT_ASKED);
    let disabled = is_application_excluded(&app_name)
        || is_globally_disabled()
        || effective_consent == 0
        || final_consent == WER_CONSENT_DENIED;
    ptr::write_unaligned(pbDisabled, if disabled { TRUE } else { FALSE });
    S_OK
}

/// `WerpGetResponseUrl` (`wer.dll` `10.0.10240.16384` RVA `0x072d0`,
/// `?WerpGetResponseUrl@@YAJPEAXPEAPEBG@Z`).
///
/// Reads the report's response URL (`Response.AutoLaunch`, falling back to
/// `Response.Str` from the loaded `Report.wer`). Writes `NULL` and returns
/// `S_OK` when the report has no response URL. Returned non-NULL pointers are
/// borrowed from report-scoped storage and remain stable until the report
/// handle is closed.
pub unsafe extern "win64" fn WerpGetResponseUrl(
    hReportHandle: HANDLE,
    ppwzResponseUrl: *mut LPCWSTR,
) -> HRESULT {
    if !ppwzResponseUrl.is_null() && !writable(ppwzResponseUrl) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || ppwzResponseUrl.is_null() {
        return E_INVALIDARG;
    }
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    ppwzResponseUrl.write_unaligned(report.store.response_url.as_ref().map_or(ptr::null(), |s| s.as_ptr()));
    S_OK
}

/// `WerpArchiveReport` (`wer.dll` `10.0.10240.16384` RVA `0x0a450`,
/// Win10/11 RVA `0x51f90`, `?WerpArchiveReport@@YAJPEAXPEBGHPEAPEAXPEAH@Z`).
///
/// Loads a queued report from `hReportStore`, archives `Report.wer` (and
/// declared attachments when `ConfigureArchive == 2`) into guest
/// `%ALLUSERSPROFILE%\Microsoft\Windows\WER\ReportArchive`, removes the source
/// queue entry transactionally (restoring all queue files on any partial
/// failure), and optionally returns the archive report key via
/// `WER_STRING_HANDLE` in `*phArchiveKey` and status in `*pbArchived`.
pub unsafe extern "win64" fn WerpArchiveReport(
    hReportStore: HANDLE,
    pwzReportKey: LPCWSTR,
    _bWaitForLock: BOOL,
    phArchiveKey: *mut HANDLE,
    pbArchived: *mut BOOL,
) -> HRESULT {
    if !phArchiveKey.is_null() && !writable(phArchiveKey) {
        return E_INVALIDARG;
    }
    if !pbArchived.is_null() && !writable(pbArchived) {
        return E_INVALIDARG;
    }
    if !phArchiveKey.is_null()
        && !pbArchived.is_null()
        && ranges_overlap(
            phArchiveKey as usize,
            std::mem::size_of::<HANDLE>(),
            pbArchived as usize,
            std::mem::size_of::<BOOL>(),
        )
    {
        return E_INVALIDARG;
    }
    if !pbArchived.is_null() {
        ptr::write_unaligned(pbArchived, FALSE);
    }
    if hReportStore.is_null() || hReportStore == INVALID_HANDLE_VALUE || pwzReportKey.is_null() {
        return E_FAIL;
    }
    let Some(key_units) = wide_units(pwzReportKey, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };
    if key_units.is_empty() {
        return E_INVALIDARG;
    }

    let mut archive_key_guard = match ArchiveKeyGuard::prepare(phArchiveKey) {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    let key_z = units_to_vec_z(&key_units);
    let mut h_report: HANDLE = ptr::null_mut();
    let hr = WerpLoadReport(hReportStore, key_z.as_ptr(), &mut h_report, 0, FALSE);
    if hr < 0 {
        return hr;
    }
    let _guard = ReportHandleGuard(h_report);

    let mut report_flags: u32 = 0;
    let flags_hr = WerpGetReportFlags(h_report, &mut report_flags);
    if flags_hr < 0 {
        return flags_hr;
    }
    let archive_setting = get_machine_archive_setting();

    let src_dir = match query_report_store_dir(h_report) {
        Ok(Some(dir)) => dir,
        Ok(None) => {
            // Already archived (no queue store location): match CReportManager 0x2e9a6.
            if let Err(ws_hr) = archive_key_guard.stage(vec![0u16].into_boxed_slice()) {
                return ws_hr;
            }
            archive_key_guard.commit();
            return S_OK;
        }
        Err(e) => return e,
    };

    if (report_flags & WER_REPORT_FLAG_NO_ARCHIVE) != 0 || archive_setting == 0 {
        if let Err(ws_hr) = archive_key_guard.stage(vec![0u16].into_boxed_slice()) {
            return ws_hr;
        }
        archive_key_guard.commit();
        return S_OK;
    }

    // Preflight queue directory and probe delete access before creating any
    // archive directory or mutating any queue files.
    let (src_parent, src_file_names) = match preflight_queue_report_dir(&src_dir) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let archive_root = match resolve_machine_archive_root() {
        Ok(p) => p,
        Err(e) => return e,
    };
    if is_same_or_child_path_ci(&src_dir, &archive_root)
        || is_same_or_child_path_ci(&archive_root, &src_dir)
    {
        return E_INVALIDARG;
    }
    if let Err(e) = ensure_guest_dir_chain(&archive_root) {
        return e;
    }

    let base_name = ensure_five_segment_archive_name(extract_basename_units(&src_dir));
    if !is_safe_report_key_name(&base_name) {
        return E_INVALIDARG;
    }

    let mut dst_dir: Option<Vec<u16>> = None;
    for attempt in 0..=MAX_ARCHIVE_COLLISIONS {
        let mut cand_name = base_name.clone();
        if attempt > 0 {
            cand_name.push(b'_' as u16);
            for b in attempt.to_string().bytes() {
                cand_name.push(b as u16);
            }
        }
        let cand_dir = join_path_units(&archive_root, &cand_name);
        if eq_wide_ascii_ci(&cand_dir, &src_dir) {
            continue;
        }
        let cand_z = units_to_vec_z(&cand_dir);
        if CreateDirectoryW(cand_z.as_ptr(), ptr::null_mut()) != FALSE {
            let attrs = GetFileAttributesW(cand_z.as_ptr());
            if attrs == INVALID_FILE_ATTRIBUTES
                || (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0
                || (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                let _ = RemoveDirectoryW(cand_z.as_ptr());
                return E_INVALIDARG;
            }
            dst_dir = Some(cand_dir);
            break;
        }
        let err = current_last_error_or(ERROR_ALREADY_EXISTS);
        if err != ERROR_ALREADY_EXISTS {
            return hresult_from_win32(err);
        }
    }
    let Some(dst_dir) = dst_dir else {
        return E_FAIL;
    };

    let dst_dir_z = units_to_vec_z(&dst_dir);
    let mut archive_dir_guard = ArchiveDirGuard::new(dst_dir_z);

    let wer_name: Vec<u16> = "Report.wer".encode_utf16().collect();
    let src_wer_z = units_to_vec_z(&join_path_units(&src_dir, &wer_name));
    let dst_wer_z = units_to_vec_z(&join_path_units(&dst_dir, &wer_name));
    let owned = match super::MachineReport::create(&dst_dir, || {
        CopyFileW(src_wer_z.as_ptr(), dst_wer_z.as_ptr(), TRUE) != FALSE
    }) {
        Ok(report) => report,
        Err(0) => return hresult_from_win32(ERROR_FILE_NOT_FOUND),
        Err(code) => return hresult_from_win32(code),
    };
    archive_dir_guard.copied_files.push(dst_wer_z);

    if archive_setting == 2 {
        let mut num_files: u32 = 0;
        let nf_hr = WerpGetNumFiles(h_report, &mut num_files);
        if nf_hr < 0 {
            return nf_hr;
        }
        let mut copied_names: HashSet<String> = HashSet::new();
        copied_names.insert("report.wer".to_owned());

        for idx in 0..num_files {
            let mut fpath_ptr: LPCWSTR = ptr::null();
            let fp_hr = WerpGetFilePathByIndex(h_report, idx, &mut fpath_ptr);
            if fp_hr < 0 {
                return fp_hr;
            }
            if fpath_ptr.is_null() {
                continue;
            }
            let Some(fpath_u) = wide_units(fpath_ptr, MAX_WIDE_SCAN) else {
                return E_INVALIDARG;
            };
            if fpath_u.len() <= src_dir.len() + 1 {
                continue;
            }
            if !eq_wide_ascii_ci(&fpath_u[..src_dir.len()], &src_dir)
                || !is_path_sep(fpath_u[src_dir.len()])
            {
                // Attachment path lives outside the queue directory; do not copy.
                continue;
            }
            let rel = &fpath_u[src_dir.len() + 1..];
            // Enforce strict single-segment flat filename inside src_dir (no `..` or subdirs).
            if !is_safe_flat_filename(rel) {
                return E_INVALIDARG;
            }
            let rel_lc = String::from_utf16_lossy(rel).to_ascii_lowercase();
            if !copied_names.insert(rel_lc) {
                continue;
            }
            let src_f_z = units_to_vec_z(&join_path_units(&src_dir, rel));
            let fattrs = GetFileAttributesW(src_f_z.as_ptr());
            if fattrs == INVALID_FILE_ATTRIBUTES {
                let err = current_last_error_or(ERROR_FILE_NOT_FOUND);
                if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
                    continue;
                }
                return hresult_from_win32(err);
            }
            if (fattrs & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) != 0 {
                return E_INVALIDARG;
            }
            let dst_f_z = units_to_vec_z(&join_path_units(&dst_dir, rel));
            if CopyFileW(src_f_z.as_ptr(), dst_f_z.as_ptr(), TRUE) == FALSE {
                let err = current_last_error_or(ERROR_FILE_NOT_FOUND);
                return hresult_from_win32(err);
            }
            archive_dir_guard.copied_files.push(dst_f_z);
        }
    }

    // Reserve/populate output WER_STRING_HANDLE before mutating the queue so
    // handle allocation or ownership errors never remove queue files.
    if let Err(ws_hr) = archive_key_guard.stage(units_to_boxed_z(&dst_dir)) {
        return ws_hr;
    }

    // Transactionally remove source queue files via same-volume staging renames.
    // On any partial failure, QueueStageGuard moves every file back into src_dir
    // and ArchiveDirGuard / ArchiveKeyGuard roll back cleanly.
    let stage_dir = match create_stage_dir(&src_parent) {
        Ok(d) => d,
        Err(e) => return e,
    };
    let mut stage_guard = QueueStageGuard::new(units_to_vec_z(&stage_dir));

    for name in &src_file_names {
        let orig_z = units_to_vec_z(&join_path_units(&src_dir, name));
        let staged_z = units_to_vec_z(&join_path_units(&stage_dir, name));
        if MoveFileExW(orig_z.as_ptr(), staged_z.as_ptr(), 0) == FALSE {
            let err = current_last_error_or(ERROR_ACCESS_DENIED);
            return hresult_from_win32(err);
        }
        stage_guard.moved.push((orig_z, staged_z));
    }

    let src_dir_z = units_to_vec_z(&src_dir);
    if RemoveDirectoryW(src_dir_z.as_ptr()) == FALSE {
        let err = current_last_error_or(ERROR_DIR_NOT_EMPTY);
        return hresult_from_win32(err);
    }

    // Commit point passed: source queue entry is removed and archive is complete.
    archive_dir_guard.commit();
    archive_key_guard.commit();
    stage_guard.commit();
    if archive_dir_guard.copied_files.len() == 1 {
        if let Some(report) = owned {
            report.publish();
        }
    }
    if !pbArchived.is_null() {
        ptr::write_unaligned(pbArchived, TRUE);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::{
        WerAddExcludedApplication, WerRemoveExcludedApplication, WerReportCreate, WerReportSubmit,
        WerpCloseStore, WerpDeleteReport, WerpEnumerateStoreNext, WerpEnumerateStoreStart,
        WerpGetBucketId, WerpOpenMachineArchive, WerpOpenMachineQueue,
        WER_REPORT_APPLICATION_CRASH,
    };
    use super::*;
    use crate::advapi32::{
        RegCreateKeyExW, RegDeleteKeyW, RegDeleteTreeW, RegDeleteValueW, RegOverridePredefKey,
        RegSetValueExW,
    };
    use crate::kernel32::file::{SetFileAttributesW, WriteFile};
    use crate::strings::from_wide;

    const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;

    struct EnvGuard {
        name: &'static str,
        prev: Option<String>,
    }

    impl EnvGuard {
        fn set(name: &'static str, val: &str) -> Self {
            let prev = crate::process::get_env(name);
            crate::process::set_env(name, Some(val));
            Self { name, prev }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            crate::process::set_env(self.name, self.prev.as_deref());
        }
    }

    /// Isolates a predefined root (`HKLM` / `HKCU`) onto a fresh private subtree
    /// under `HKU` via `RegOverridePredefKey`, restoring and deleting only the
    /// test-owned subtree on drop (even on panic).
    struct IsolatedHive {
        root: HANDLE,
        name: Vec<u16>,
    }

    impl IsolatedHive {
        unsafe fn new(root: HANDLE) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let name = to_wide_z(&format!("Wer110TestHive_{:x}_{pid}_{seq}", root as usize));
            let mut key: HANDLE = ptr::null_mut();
            let mut disp: u32 = 0;
            // Non-volatile root so APIs like WerAddExcludedApplication (options=0)
            // can create subkeys inside the isolated hive.
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_USERS,
                    name.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    ptr::null_mut(),
                    &mut key,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(disp, 1); // REG_CREATED_NEW_KEY
            let guard = Self { root, name };
            assert_eq!(RegOverridePredefKey(root, key), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
            guard
        }
    }

    impl Drop for IsolatedHive {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(self.root, ptr::null_mut());
                let _ = RegDeleteTreeW(HKEY_USERS, self.name.as_ptr());
            }
        }
    }

    unsafe fn set_reg_dword(root: HANDLE, subkey: &str, value: &str, val: u32) {
        let sub_z = to_wide_z(subkey);
        let val_z = to_wide_z(value);
        let mut hkey: HANDLE = ptr::null_mut();
        assert_eq!(
            RegCreateKeyExW(
                root,
                sub_z.as_ptr(),
                0,
                ptr::null_mut(),
                0,
                KEY_ALL_ACCESS,
                ptr::null_mut(),
                &mut hkey,
                ptr::null_mut(),
            ),
            ERROR_SUCCESS
        );
        let bytes = val.to_le_bytes();
        assert_eq!(
            RegSetValueExW(hkey, val_z.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
            ERROR_SUCCESS
        );
        RegCloseKey(hkey);
    }

    unsafe fn del_reg_value(root: HANDLE, subkey: &str, value: &str) {
        let sub_z = to_wide_z(subkey);
        let val_z = to_wide_z(value);
        let mut hkey: HANDLE = ptr::null_mut();
        if RegOpenKeyExW(root, sub_z.as_ptr(), 0, KEY_ALL_ACCESS, &mut hkey) == ERROR_SUCCESS {
            let _ = RegDeleteValueW(hkey, val_z.as_ptr());
            RegCloseKey(hkey);
        }
    }

    unsafe fn make_temp_root(tag: &str) -> (Vec<u16>, crate::path::tests::TempMount) {
        // The archive walk validates every ancestor, including the first
        // directory below the drive root. Mount the whole test drive.
        let mount = crate::path::tests::temp_mount(r"W:\");
        let root_str = format!(r"W:\{tag}");
        let root_u: Vec<u16> = root_str.encode_utf16().collect();
        ensure_guest_dir_chain(&root_u).unwrap();
        (root_u, mount)
    }

    fn copy_wide_arr<const N: usize>(dst: &mut [u16; N], text: &str) {
        dst.fill(0);
        for (i, u) in text.encode_utf16().take(N - 1).enumerate() {
            dst[i] = u;
        }
    }

    fn utf16le_bom(text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + text.len() * 2);
        out.extend_from_slice(&0xFEFFu16.to_le_bytes());
        for u in text.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    unsafe fn write_bytes(path_z: &[u16], data: &[u8]) {
        let fh = CreateFileW(
            path_z.as_ptr(),
            GENERIC_WRITE,
            0,
            ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        assert_ne!(fh, INVALID_HANDLE_VALUE);
        let mut w = 0u32;
        assert_ne!(
            WriteFile(
                fh,
                data.as_ptr().cast(),
                data.len() as u32,
                &mut w,
                ptr::null_mut()
            ),
            FALSE
        );
        assert_eq!(w as usize, data.len());
        CloseHandle(fh);
    }

    unsafe fn count_store_entries(dir: &[u16]) -> usize {
        let search_z = units_to_vec_z(&join_path_units(dir, &[b'*' as u16]));
        let mut buf = [0u8; WIN32_FIND_DATAW_SIZE];
        let hfind = FindFirstFileW(search_z.as_ptr(), buf.as_mut_ptr());
        if hfind == INVALID_HANDLE_VALUE {
            return 0;
        }
        let _guard = FindHandleGuard(hfind);
        let mut count = 0usize;
        loop {
            let name = find_data_name_units(&buf);
            if !name.is_empty() && !is_dot_or_dotdot(&name) {
                count += 1;
            }
            if FindNextFileW(hfind, buf.as_mut_ptr()) == FALSE {
                break;
            }
        }
        count
    }

    #[test]
    fn consent_and_disabled_policy_precedence() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);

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
            copy_wide_arr(&mut info.wzConsentKey, "UnitKey110");
            copy_wide_arr(&mut info.wzApplicationName, "C:\\Apps\\unit_wer110.exe");

            let ev = to_wide_z("APPCRASH");
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(
                WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, &info, &mut h),
                S_OK
            );

            let pol_c = format!("{WER_POLICY_ROOT}\\Consent");
            let set_c = format!("{WER_SETTINGS_ROOT}\\Consent");

            // Invalid args & boundary checks.
            let mut consent = 99u32;
            assert_eq!(
                WerpGetReportConsent(ptr::null_mut(), 1, &mut consent),
                E_INVALIDARG
            );
            assert_eq!(WerpGetReportConsent(h, 1, ptr::null_mut()), E_INVALIDARG);
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_MAX, &mut consent),
                E_INVALIDARG
            );

            // Clean defaults: NotAsked->1, Approved->2, Denied->0, AlwaysPrompt->1.
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 1);
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_APPROVED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 2);
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_DENIED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 0);
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_ALWAYS_PROMPT, &mut consent),
                S_OK
            );
            assert_eq!(consent, 1);

            // NewUserDefaultConsent fallback & 4-tier DefaultConsent precedence.
            set_reg_dword(HKEY_LOCAL_MACHINE, &set_c, "NewUserDefaultConsent", 2);
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 2);
            del_reg_value(HKEY_LOCAL_MACHINE, &set_c, "NewUserDefaultConsent");

            set_reg_dword(HKEY_CURRENT_USER, &set_c, "DefaultConsent", 3);
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 3);

            set_reg_dword(HKEY_LOCAL_MACHINE, &set_c, "DefaultConsent", 2);
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 2);

            set_reg_dword(HKEY_LOCAL_MACHINE, &pol_c, "DefaultConsent", 4);
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 4);

            // Per-key consent vs DefaultOverrideBehavior.
            set_reg_dword(HKEY_LOCAL_MACHINE, &pol_c, "DefaultConsent", 3);
            set_reg_dword(HKEY_CURRENT_USER, &set_c, "UnitKey110", 4);
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 4);

            set_reg_dword(HKEY_LOCAL_MACHINE, &pol_c, "DefaultOverrideBehavior", 1);
            assert_eq!(
                WerpGetReportConsent(h, WER_CONSENT_NOT_ASKED, &mut consent),
                S_OK
            );
            assert_eq!(consent, 3);

            del_reg_value(HKEY_CURRENT_USER, &set_c, "UnitKey110");
            del_reg_value(HKEY_LOCAL_MACHINE, &pol_c, "DefaultOverrideBehavior");
            del_reg_value(HKEY_LOCAL_MACHINE, &pol_c, "DefaultConsent");
            del_reg_value(HKEY_LOCAL_MACHINE, &set_c, "DefaultConsent");
            del_reg_value(HKEY_CURRENT_USER, &set_c, "DefaultConsent");

            // WerpIsDisabled: global + report + excluded app + SysprepLock + invalid handle.
            let mut dis: BOOL = TRUE;
            assert_eq!(
                WerpIsDisabled(ptr::null_mut(), ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(WerpIsDisabled(0x1234usize as HANDLE, &mut dis), E_FAIL);
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut dis), S_OK);
            assert_eq!(dis, FALSE);
            assert_eq!(WerpIsDisabled(h, &mut dis), S_OK);
            assert_eq!(dis, FALSE);

            set_reg_dword(HKEY_LOCAL_MACHINE, WER_POLICY_ROOT, "Disabled", 1);
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut dis), S_OK);
            assert_eq!(dis, TRUE);
            assert_eq!(WerpIsDisabled(h, &mut dis), S_OK);
            assert_eq!(dis, TRUE);
            del_reg_value(HKEY_LOCAL_MACHINE, WER_POLICY_ROOT, "Disabled");

            // Excluded application disables report handle but not global query.
            let app_w = to_wide_z("C:\\Apps\\unit_wer110.exe");
            assert_eq!(WerAddExcludedApplication(app_w.as_ptr(), FALSE), S_OK);
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut dis), S_OK);
            assert_eq!(dis, FALSE);
            assert_eq!(WerpIsDisabled(h, &mut dis), S_OK);
            assert_eq!(dis, TRUE);
            assert_eq!(WerRemoveExcludedApplication(app_w.as_ptr(), FALSE), S_OK);
            assert_eq!(WerpIsDisabled(h, &mut dis), S_OK);
            assert_eq!(dis, FALSE);

            // SysprepLock disables both global and report queries.
            let lock_z = to_wide_z(WER_SYSPREP_LOCK);
            let mut hkey: HANDLE = ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    lock_z.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    ptr::null_mut(),
                    &mut hkey,
                    ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            RegCloseKey(hkey);
            assert_eq!(WerpIsDisabled(ptr::null_mut(), &mut dis), S_OK);
            assert_eq!(dis, TRUE);
            assert_eq!(WerpIsDisabled(h, &mut dis), S_OK);
            assert_eq!(dis, TRUE);
            assert_eq!(
                RegDeleteKeyW(HKEY_LOCAL_MACHINE, lock_z.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(WerpIsDisabled(h, &mut dis), S_OK);
            assert_eq!(dis, FALSE);

            // Submit with denied consent marks report disabled.
            let mut sub_res = 0u32;
            assert_eq!(WerReportSubmit(h, WER_CONSENT_DENIED, 0, &mut sub_res), S_OK);
            assert_eq!(WerpIsDisabled(h, &mut dis), S_OK);
            assert_eq!(dis, TRUE);

            assert_eq!(WerReportCloseHandle(h), S_OK);
            assert_eq!(WerpGetReportConsent(h, 1, &mut consent), E_INVALIDARG);
            assert_eq!(WerpIsDisabled(h, &mut dis), E_FAIL);
        }
    }

    #[test]
    fn response_url_and_archive_roundtrip() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);
            let (base_dir, _mount) = make_temp_root("wer110_roundtrip");

            let q_root = join_path_units(
                &base_dir,
                &"Microsoft\\Windows\\WER\\ReportQueue"
                    .encode_utf16()
                    .collect::<Vec<_>>(),
            );
            let q_dir = join_path_units(
                &q_root,
                &"AppCrash_u_1_2_3".encode_utf16().collect::<Vec<_>>(),
            );
            assert!(ensure_guest_dir_chain(&q_dir).is_ok());

            let att_z = units_to_vec_z(&join_path_units(
                &q_dir,
                &"note.txt".encode_utf16().collect::<Vec<_>>(),
            ));
            write_bytes(&att_z, b"hello-wer110");

            let wer_text = concat!(
                "Version=1\r\n",
                "EventType=APPCRASH\r\n",
                "ReportType=2\r\n",
                "AppName=unit.exe\r\n",
                "Response.Str=https://example.invalid/str\r\n",
                "Response.AutoLaunch=https://example.invalid/auto\r\n",
                "File[0].Path=note.txt\r\n",
                "File[0].Type=5\r\n",
                "File[0].Flags=0\r\n",
                "File[1].Path=NOTE.TXT\r\n",
                "File[1].Type=5\r\n",
                "File[1].Flags=0\r\n",
            );
            let wer_z = units_to_vec_z(&join_path_units(
                &q_dir,
                &"Report.wer".encode_utf16().collect::<Vec<_>>(),
            ));
            write_bytes(&wer_z, &utf16le_bom(wer_text));

            let _env = EnvGuard::set("ALLUSERSPROFILE", &String::from_utf16_lossy(&base_dir));
            set_reg_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_ROOT, "ConfigureArchive", 2);

            let mut hq: HANDLE = ptr::null_mut();
            assert_eq!(WerpOpenMachineQueue(&mut hq), S_OK);
            let mut key_ws: HANDLE = ptr::null_mut();
            assert_eq!(WerpEnumerateStoreStart(hq), S_OK);
            assert_eq!(WerpEnumerateStoreNext(hq, &mut key_ws), S_OK);
            let key_ptr = WerpGetWerStringData(key_ws);
            assert!(!key_ptr.is_null());

            // Load from queue and verify WerpGetResponseUrl prefers Response.AutoLaunch
            // and returns a stable borrowed pointer on repeated queries.
            let mut hrpt: HANDLE = ptr::null_mut();
            assert_eq!(WerpLoadReport(hq, key_ptr, &mut hrpt, 0, FALSE), S_OK);
            let mut url_ptr1: LPCWSTR = ptr::null();
            let mut url_ptr2: LPCWSTR = ptr::null();
            assert_eq!(WerpGetResponseUrl(hrpt, &mut url_ptr1), S_OK);
            assert_eq!(WerpGetResponseUrl(hrpt, &mut url_ptr2), S_OK);
            assert!(!url_ptr1.is_null());
            assert_eq!(url_ptr1, url_ptr2);
            assert_eq!(from_wide(url_ptr1), "https://example.invalid/auto");
            assert_eq!(WerReportCloseHandle(hrpt), S_OK);
            assert_eq!(WerpGetResponseUrl(hrpt, &mut url_ptr1), E_INVALIDARG);

            // Archive from queue to archive store (handles duplicate File[] entries cleanly).
            let mut arch_ws: HANDLE = ptr::null_mut();
            let mut archived: BOOL = FALSE;
            assert_eq!(
                WerpArchiveReport(ptr::null_mut(), key_ptr, FALSE, &mut arch_ws, &mut archived),
                E_FAIL
            );
            assert_eq!(archived, FALSE);
            assert!(arch_ws.is_null());

            assert_eq!(
                WerpArchiveReport(hq, key_ptr, FALSE, &mut arch_ws, &mut archived),
                S_OK
            );
            assert_eq!(archived, TRUE);
            let arch_key = WerpGetWerStringData(arch_ws);
            assert!(!arch_key.is_null());
            let arch_str = from_wide(arch_key);
            assert!(arch_str.contains("ReportArchive"));
            assert_eq!(count_store_entries(&q_root), 0);

            // Archived directory contains Report.wer and note.txt.
            let arch_u: Vec<u16> = arch_str.encode_utf16().collect();
            let arch_note_z = units_to_vec_z(&join_path_units(
                &arch_u,
                &"note.txt".encode_utf16().collect::<Vec<_>>(),
            ));
            assert_ne!(
                GetFileAttributesW(arch_note_z.as_ptr()),
                INVALID_FILE_ATTRIBUTES
            );

            // Archiving an already-archived report via MachineArchive is a no-op S_OK.
            let mut ha: HANDLE = ptr::null_mut();
            assert_eq!(WerpOpenMachineArchive(&mut ha), S_OK);
            assert_eq!(WerpEnumerateStoreStart(ha), S_OK);
            let mut enum_ws: HANDLE = ptr::null_mut();
            assert_eq!(WerpEnumerateStoreNext(ha, &mut enum_ws), S_OK);
            let enum_ptr = WerpGetWerStringData(enum_ws);

            let mut noop_ws: HANDLE = ptr::null_mut();
            let mut noop_archived: BOOL = TRUE;
            assert_eq!(
                WerpArchiveReport(ha, enum_ptr, FALSE, &mut noop_ws, &mut noop_archived),
                S_OK
            );
            assert_eq!(noop_archived, FALSE);
            assert!(!noop_ws.is_null());
            assert_eq!(from_wide(WerpGetWerStringData(noop_ws)), "");
            assert_eq!(WerpDeleteReport(ha, enum_ptr), S_OK);

            WerpDestroyWerString(&mut noop_ws);
            WerpDestroyWerString(&mut enum_ws);
            WerpDestroyWerString(&mut arch_ws);
            WerpDestroyWerString(&mut key_ws);
            WerpCloseStore(ha);
            WerpCloseStore(hq);
        }
    }

    #[test]
    fn archive_rollback_path_safety_and_output_ownership() {
        unsafe {
            let _hklm = IsolatedHive::new(HKEY_LOCAL_MACHINE);
            let _hkcu = IsolatedHive::new(HKEY_CURRENT_USER);
            let (base_dir, _mount) = make_temp_root("wer110_hardened");
            let _env = EnvGuard::set("ALLUSERSPROFILE", &String::from_utf16_lossy(&base_dir));

            let q_root = join_path_units(
                &base_dir,
                &"Microsoft\\Windows\\WER\\ReportQueue"
                    .encode_utf16()
                    .collect::<Vec<_>>(),
            );
            let a_root = join_path_units(
                &base_dir,
                &"Microsoft\\Windows\\WER\\ReportArchive"
                    .encode_utf16()
                    .collect::<Vec<_>>(),
            );
            let q_dir = join_path_units(
                &q_root,
                &"AppCrash_rb_1_2_3".encode_utf16().collect::<Vec<_>>(),
            );
            assert!(ensure_guest_dir_chain(&q_dir).is_ok());

            let n1_z = units_to_vec_z(&join_path_units(
                &q_dir,
                &"note1.txt".encode_utf16().collect::<Vec<_>>(),
            ));
            let n2_z = units_to_vec_z(&join_path_units(
                &q_dir,
                &"note2.txt".encode_utf16().collect::<Vec<_>>(),
            ));
            let wer_z = units_to_vec_z(&join_path_units(
                &q_dir,
                &"Report.wer".encode_utf16().collect::<Vec<_>>(),
            ));
            write_bytes(&n1_z, b"first-attachment");
            write_bytes(&n2_z, b"second-attachment");
            write_bytes(
                &wer_z,
                &utf16le_bom(concat!(
                    "Version=1\r\n",
                    "EventType=APPCRASH\r\n",
                    "ReportType=2\r\n",
                    "AppName=rb.exe\r\n",
                    "File[0].Path=note1.txt\r\n",
                    "File[0].Type=5\r\n",
                    "File[0].Flags=0\r\n",
                    "File[1].Path=note2.txt\r\n",
                    "File[1].Type=5\r\n",
                    "File[1].Flags=0\r\n",
                )),
            );

            let mut hq: HANDLE = ptr::null_mut();
            assert_eq!(WerpOpenMachineQueue(&mut hq), S_OK);
            let q_key_z = units_to_vec_z(&q_dir);

            // 1. Output ownership: foreign non-NULL *phArchiveKey rejected upfront without side effects.
            {
                let mut bogus_ws: HANDLE = 0xDEAD_BEEFusize as HANDLE;
                let mut archived: BOOL = TRUE;
                assert_eq!(
                    WerpArchiveReport(hq, q_key_z.as_ptr(), FALSE, &mut bogus_ws, &mut archived),
                    E_INVALIDARG
                );
                assert_eq!(archived, FALSE);
                assert_eq!(bogus_ws, 0xDEAD_BEEFusize as HANDLE);
                assert_ne!(GetFileAttributesW(wer_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_ne!(GetFileAttributesW(n1_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_ne!(GetFileAttributesW(n2_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_eq!(count_store_entries(&a_root), 0);
            }

            // 2. Output aliasing: overlapping phArchiveKey and pbArchived rejected upfront.
            {
                let mut overlap_buf = [0u8; 16];
                let ph = overlap_buf.as_mut_ptr().cast::<HANDLE>();
                let pb = overlap_buf.as_mut_ptr().add(4).cast::<BOOL>();
                assert_eq!(
                    WerpArchiveReport(hq, q_key_z.as_ptr(), FALSE, ph, pb),
                    E_INVALIDARG
                );
                assert_ne!(GetFileAttributesW(wer_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_eq!(count_store_entries(&a_root), 0);
            }

            // 3. Locked attachment (no FILE_SHARE_DELETE): fails under BOTH ConfigureArchive=1
            //    and ConfigureArchive=2, preserves ALL queue files, leaves zero archive/stage
            //    dirs, and preserves an existing caller-owned WER_STRING_HANDLE's content.
            {
                // Create a caller-owned WER_STRING_HANDLE with known non-empty content via bucket ID.
                let ev = to_wide_z("APPCRASH");
                let mut hrep: HANDLE = ptr::null_mut();
                assert_eq!(
                    WerReportCreate(
                        ev.as_ptr(),
                        WER_REPORT_APPLICATION_CRASH,
                        ptr::null(),
                        &mut hrep
                    ),
                    S_OK
                );
                let mut owned_ws: HANDLE = ptr::null_mut();
                assert_eq!(WerpGetBucketId(hrep, &mut owned_ws), S_OK);
                assert_eq!(WerReportCloseHandle(hrep), S_OK);
                let orig_ws_handle = owned_ws;
                assert_eq!(
                    super::super::wer52::set_wer_string(
                        &mut owned_ws,
                        to_wide_z("preserve-me").into_boxed_slice(),
                    ),
                    S_OK
                );

                // Hold note2.txt open without FILE_SHARE_DELETE.
                let lock_h = CreateFileW(
                    n2_z.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ,
                    ptr::null_mut(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    ptr::null_mut(),
                );
                assert_ne!(lock_h, INVALID_HANDLE_VALUE);

                for cfg in [1u32, 2u32] {
                    set_reg_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_ROOT, "ConfigureArchive", cfg);
                    let mut null_ws: HANDLE = ptr::null_mut();
                    let mut archived: BOOL = TRUE;
                    assert!(
                        WerpArchiveReport(hq, q_key_z.as_ptr(), FALSE, &mut null_ws, &mut archived)
                            < 0
                    );
                    assert_eq!(archived, FALSE);
                    assert!(null_ws.is_null());

                    archived = TRUE;
                    assert!(
                        WerpArchiveReport(
                            hq,
                            q_key_z.as_ptr(),
                            FALSE,
                            &mut owned_ws,
                            &mut archived
                        ) < 0
                    );
                    assert_eq!(archived, FALSE);
                    assert_eq!(owned_ws, orig_ws_handle);
                    assert_eq!(from_wide(WerpGetWerStringData(owned_ws)), "preserve-me");

                    // All queue files remain intact and no archive/stage leftovers exist.
                    assert_ne!(GetFileAttributesW(wer_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                    assert_ne!(GetFileAttributesW(n1_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                    assert_ne!(GetFileAttributesW(n2_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                    assert_eq!(count_store_entries(&a_root), 0);
                    assert_eq!(count_store_entries(&q_root), 1);
                }

                CloseHandle(lock_h);
                WerpDestroyWerString(&mut owned_ws);
                assert!(owned_ws.is_null());
            }

            // 4. Read-only attachment fails without losing queue files.
            {
                assert_ne!(SetFileAttributesW(n2_z.as_ptr(), FILE_ATTRIBUTE_READONLY), FALSE);
                let mut arch_ws: HANDLE = ptr::null_mut();
                let mut archived: BOOL = TRUE;
                assert_eq!(
                    WerpArchiveReport(hq, q_key_z.as_ptr(), FALSE, &mut arch_ws, &mut archived),
                    hresult_from_win32(ERROR_ACCESS_DENIED)
                );
                assert_eq!(archived, FALSE);
                assert!(arch_ws.is_null());
                assert_ne!(GetFileAttributesW(wer_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_ne!(GetFileAttributesW(n1_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_ne!(GetFileAttributesW(n2_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_eq!(count_store_entries(&a_root), 0);
                assert_ne!(SetFileAttributesW(n2_z.as_ptr(), FILE_ATTRIBUTE_NORMAL), FALSE);
            }

            // 5. Undeclared extra file in queue dir rejected without losing any queue files.
            {
                let extra_z = units_to_vec_z(&join_path_units(
                    &q_dir,
                    &"extra.bin".encode_utf16().collect::<Vec<_>>(),
                ));
                write_bytes(&extra_z, b"undeclared");
                let mut arch_ws: HANDLE = ptr::null_mut();
                let mut archived: BOOL = TRUE;
                assert_eq!(
                    WerpArchiveReport(hq, q_key_z.as_ptr(), FALSE, &mut arch_ws, &mut archived),
                    E_INVALIDARG
                );
                assert_eq!(archived, FALSE);
                assert!(arch_ws.is_null());
                assert_ne!(GetFileAttributesW(wer_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_ne!(GetFileAttributesW(n1_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_ne!(GetFileAttributesW(n2_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_ne!(GetFileAttributesW(extra_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_eq!(count_store_entries(&a_root), 0);
                assert_ne!(DeleteFileW(extra_z.as_ptr()), FALSE);
            }

            // 6. Path safety: traversal in ALLUSERSPROFILE rejected without touching queue.
            {
                let bad_root = format!("{}\\..\\escape_root", String::from_utf16_lossy(&base_dir));
                let _bad_env = EnvGuard::set("ALLUSERSPROFILE", &bad_root);
                let mut arch_ws: HANDLE = ptr::null_mut();
                let mut archived: BOOL = TRUE;
                assert_eq!(
                    WerpArchiveReport(hq, q_key_z.as_ptr(), FALSE, &mut arch_ws, &mut archived),
                    E_INVALIDARG
                );
                assert_eq!(archived, FALSE);
                assert!(arch_ws.is_null());
                assert_ne!(GetFileAttributesW(wer_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_ne!(GetFileAttributesW(n1_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_ne!(GetFileAttributesW(n2_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
            }

            // 7. Path safety: symlink (reparse point) inside queue dir rejected.
            #[cfg(unix)]
            {
                let outside_host = _mount.root.join("outside_secret.txt");
                std::fs::write(&outside_host, b"secret").unwrap();
                let host_q_dir = _mount
                    .root
                    .join("wer110_hardened")
                    .join("Microsoft")
                    .join("Windows")
                    .join("WER")
                    .join("ReportQueue")
                    .join("AppCrash_rb_1_2_3");
                let link_path = host_q_dir.join("note1.txt");
                std::fs::remove_file(&link_path).unwrap();
                std::os::unix::fs::symlink(&outside_host, &link_path).unwrap();

                let mut arch_ws: HANDLE = ptr::null_mut();
                let mut archived: BOOL = TRUE;
                assert_eq!(
                    WerpArchiveReport(hq, q_key_z.as_ptr(), FALSE, &mut arch_ws, &mut archived),
                    E_INVALIDARG
                );
                assert_eq!(archived, FALSE);
                assert!(arch_ws.is_null());
                assert_eq!(count_store_entries(&a_root), 0);

                std::fs::remove_file(&link_path).unwrap();
                write_bytes(&n1_z, b"first-attachment");
            }

            // 8. Path safety: attachment path traversal (`File[0].Flags=0x08100000` with `..\`)
            //    rejected under ConfigureArchive=2 without copying outside file or losing queue.
            {
                let q_trav = join_path_units(
                    &q_root,
                    &"AppCrash_trav_1_2_3".encode_utf16().collect::<Vec<_>>(),
                );
                assert!(ensure_guest_dir_chain(&q_trav).is_ok());
                let outside_z = units_to_vec_z(&join_path_units(
                    &q_root,
                    &"escape.txt".encode_utf16().collect::<Vec<_>>(),
                ));
                write_bytes(&outside_z, b"do-not-copy");
                let trav_wer_z = units_to_vec_z(&join_path_units(
                    &q_trav,
                    &"Report.wer".encode_utf16().collect::<Vec<_>>(),
                ));
                let trav_path = format!("{}\\..\\escape.txt", String::from_utf16_lossy(&q_trav));
                let trav_wer = format!(
                    "Version=1\r\nEventType=APPCRASH\r\nReportType=2\r\n\
                     File[0].Path={trav_path}\r\nFile[0].Type=5\r\nFile[0].Flags=135266304\r\n"
                );
                write_bytes(&trav_wer_z, &utf16le_bom(&trav_wer));

                set_reg_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_ROOT, "ConfigureArchive", 2);
                let trav_key_z = units_to_vec_z(&q_trav);
                let mut arch_ws: HANDLE = ptr::null_mut();
                let mut archived: BOOL = TRUE;
                assert_eq!(
                    WerpArchiveReport(hq, trav_key_z.as_ptr(), FALSE, &mut arch_ws, &mut archived),
                    E_INVALIDARG
                );
                assert_eq!(archived, FALSE);
                assert!(arch_ws.is_null());
                assert_ne!(
                    GetFileAttributesW(trav_wer_z.as_ptr()),
                    INVALID_FILE_ATTRIBUTES
                );
                assert_eq!(count_store_entries(&a_root), 0);
                assert_eq!(WerpDeleteReport(hq, trav_key_z.as_ptr()), S_OK);
                let _ = DeleteFileW(outside_z.as_ptr());
            }

            // 9. Mid-staging rollback proof: QueueStageGuard restores all moved files
            //    back into q_dir on Drop without commit, and ArchiveKeyGuard rolls back
            //    both newly allocated and reused WER_STRING handles after stage().
            {
                let stage_dir = create_stage_dir(&q_root).unwrap();
                let staged_n1_z = units_to_vec_z(&join_path_units(
                    &stage_dir,
                    &"note1.txt".encode_utf16().collect::<Vec<_>>(),
                ));
                let staged_wer_z = units_to_vec_z(&join_path_units(
                    &stage_dir,
                    &"Report.wer".encode_utf16().collect::<Vec<_>>(),
                ));
                let mut new_ws: HANDLE = ptr::null_mut();
                let ev = to_wide_z("APPCRASH");
                let mut hrep: HANDLE = ptr::null_mut();
                assert_eq!(
                    WerReportCreate(
                        ev.as_ptr(),
                        WER_REPORT_APPLICATION_CRASH,
                        ptr::null(),
                        &mut hrep
                    ),
                    S_OK
                );
                let mut existing_ws: HANDLE = ptr::null_mut();
                assert_eq!(WerpGetBucketId(hrep, &mut existing_ws), S_OK);
                assert_eq!(WerReportCloseHandle(hrep), S_OK);
                assert_eq!(
                    super::super::wer52::set_wer_string(
                        &mut existing_ws,
                        to_wide_z("prior-key").into_boxed_slice(),
                    ),
                    S_OK
                );
                let saved_existing_h = existing_ws;

                {
                    let mut new_key_guard = ArchiveKeyGuard::prepare(&mut new_ws).unwrap();
                    let mut reuse_key_guard = ArchiveKeyGuard::prepare(&mut existing_ws).unwrap();
                    assert!(new_key_guard
                        .stage(to_wide_z("C:\\staged\\new").into_boxed_slice())
                        .is_ok());
                    assert!(reuse_key_guard
                        .stage(to_wide_z("C:\\staged\\reused").into_boxed_slice())
                        .is_ok());

                    let mut stage_guard = QueueStageGuard::new(units_to_vec_z(&stage_dir));
                    assert_ne!(MoveFileExW(n1_z.as_ptr(), staged_n1_z.as_ptr(), 0), FALSE);
                    stage_guard.moved.push((n1_z.clone(), staged_n1_z.clone()));
                    assert_ne!(MoveFileExW(wer_z.as_ptr(), staged_wer_z.as_ptr(), 0), FALSE);
                    stage_guard.moved.push((wer_z.clone(), staged_wer_z.clone()));
                    // Drop all guards without committing to exercise full partial-failure rollback.
                }

                // Queue files restored in place and staging directory removed.
                assert_ne!(GetFileAttributesW(n1_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_ne!(GetFileAttributesW(wer_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_eq!(
                    GetFileAttributesW(units_to_vec_z(&stage_dir).as_ptr()),
                    INVALID_FILE_ATTRIBUTES
                );
                // Output handles rolled back cleanly.
                assert!(new_ws.is_null());
                assert_eq!(existing_ws, saved_existing_h);
                assert_eq!(from_wide(WerpGetWerStringData(existing_ws)), "prior-key");
                WerpDestroyWerString(&mut existing_ws);
                assert!(existing_ws.is_null());
            }

            // 10. After clearing all hazards, archiving succeeds and reuses a valid caller handle.
            {
                let ev = to_wide_z("APPCRASH");
                let mut hrep: HANDLE = ptr::null_mut();
                assert_eq!(
                    WerReportCreate(
                        ev.as_ptr(),
                        WER_REPORT_APPLICATION_CRASH,
                        ptr::null(),
                        &mut hrep
                    ),
                    S_OK
                );
                let mut reuse_ws: HANDLE = ptr::null_mut();
                assert_eq!(WerpGetBucketId(hrep, &mut reuse_ws), S_OK);
                assert_eq!(WerReportCloseHandle(hrep), S_OK);
                let expected_handle = reuse_ws;

                set_reg_dword(HKEY_LOCAL_MACHINE, WER_SETTINGS_ROOT, "ConfigureArchive", 2);
                let mut archived: BOOL = FALSE;
                assert_eq!(
                    WerpArchiveReport(hq, q_key_z.as_ptr(), FALSE, &mut reuse_ws, &mut archived),
                    S_OK
                );
                assert_eq!(archived, TRUE);
                assert_eq!(reuse_ws, expected_handle);
                assert!(from_wide(WerpGetWerStringData(reuse_ws)).contains("ReportArchive"));
                assert_eq!(GetFileAttributesW(q_key_z.as_ptr()), INVALID_FILE_ATTRIBUTES);
                assert_eq!(count_store_entries(&q_root), 0);
                assert_eq!(count_store_entries(&a_root), 1);

                WerpDestroyWerString(&mut reuse_ws);
                assert!(reuse_ws.is_null());
            }

            WerpCloseStore(hq);
        }
    }
}
