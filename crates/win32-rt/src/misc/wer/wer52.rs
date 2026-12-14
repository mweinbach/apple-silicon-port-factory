//! Additional guest-local `wer.dll` report metadata, cancellation,
//! string-handle, registered-data, and file-extraction helpers.
//!
//! Verified via read-only `llvm-objdump -p` and `-d --no-show-raw-insn` against
//! the Microsoft x64 `wer.dll` reference binary (12 exports):
//! - Report metadata & `WER_STRING` handles: `WerpGetReportFinalConsent`,
//!   `WerpGetUploadTime`, `WerpGetResponseId`, `WerpGetBucketId`,
//!   `WerpGetWerStringData`, `WerpDestroyWerString`.
//! - Report events and token/memory registration:
//!   `WerpReportCancel`, `WerpCancelUpload`, `WerpAddMemoryBlock`,
//!   `WerpAddRegisteredDataToReport`, `WerpSetReportUploadContextToken`.
//! - Guest-local report file extraction: `WerpExtractReportFiles`.
//!
//! Scope and limits:
//! - Operates strictly on guest-local `HREPORT` handles created by
//!   `WerReportCreate`, guest process handles (`is_self`), guest kernel handles,
//!   and the guest virtual filesystem.
//! - Zero host reporting, network transport, store enumeration/archiving/load,
//!   consent policy/registry probing, UI dialogs, process restarts, or sysprep.
//! - Unproven, removed, failure-only, or external/host-only `wer.dll` Wine 12
//!   entries remain withheld.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ptr;
use std::sync::{Mutex, OnceLock};

use crate::kernel32::file::{CopyFileW, GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::process::{is_self, GetCurrentProcess, GetCurrentProcessId};
use crate::kernel32::threads::{CloseHandle, DuplicateHandle, WaitForSingleObject};
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::err::{
    ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INVALID_HANDLE, ERROR_NOT_FOUND,
};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, FALSE, FILETIME, HANDLE, HRESULT, LPCWSTR, LPVOID,
    S_OK, TRUE, WAIT_OBJECT_0,
};

use super::{
    hresult_from_win32, wer_state, WerpAddFile, WER_CONSENT_NOT_ASKED, WER_MAX_MEM_BLOCK_SIZE,
    WER_REG_FILE_TYPE_USER_DOCUMENT,
};

const E_ABORT: HRESULT = 0x8000_4004u32 as i32;
const DUPLICATE_SAME_ACCESS: u32 = 2;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;

const WER_FILE_TYPE_USER_DOCUMENT_I32: i32 = 4;
const WER_FILE_TYPE_OTHER_I32: i32 = 5;
const WER_FILE_FLAG_SKIP_EXTRACT: u32 = 0x0800_0000;
const WER_REG_FILE_BASE_FLAGS: u32 = 0x0180_0000;
const WER_REG_FILE_CLEAR_BIT24: u32 = 0x0100_0000;
const WER_REG_MEM_BLOCK_FLAG: u32 = 0x0100_0000;

const MAX_WIDE_SCAN: usize = 32768;
const MAX_EXTRACT_COLLISIONS: u32 = 50;
const MAX_MEMORY_BLOCKS: usize = 4096;
const MAX_WER_STRINGS: usize = 4096;

/// Layout-compatible `WER_STRING` header (`*(LPCWSTR *)hString` yields the
/// NUL-terminated UTF-16 buffer pointer, matching `WerpGetWerStringData` at
/// `wer.dll` RVA `0x310e0`).
#[repr(C)]
struct WerStringBox {
    data_addr: usize,
}
const _: () = assert!(std::mem::size_of::<WerStringBox>() == std::mem::size_of::<LPCWSTR>());

struct WerStringSlot {
    boxed: Box<WerStringBox>,
    wide: Box<[u16]>,
}

pub(super) struct Submission {
    pub(super) final_consent: u32,
    pub(super) upload_time: FILETIME,
    response_id: u32,
    pub(super) bucket_id: String,
    pub(super) cancelled: bool,
    pub(super) memory_blocks: Vec<(u32, usize, u32, u32)>,
    pub(super) excluded_memory_blocks: Vec<(u32, usize, u32, u32)>,
    upload_context_token: Option<usize>,
}

impl Default for Submission {
    fn default() -> Self {
        Self {
            final_consent: WER_CONSENT_NOT_ASKED,
            upload_time: FILETIME::default(),
            response_id: 0,
            bucket_id: String::new(),
            cancelled: false,
            memory_blocks: Vec::new(),
            excluded_memory_blocks: Vec::new(),
            upload_context_token: None,
        }
    }
}

#[derive(Default)]
struct Wer52State {
    wer_strings: HashMap<usize, WerStringSlot>,
}

fn wer52_state() -> &'static Mutex<Wer52State> {
    static STATE: OnceLock<Mutex<Wer52State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(Wer52State::default()))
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

fn current_last_error_or(fallback: u32) -> u32 {
    if !teb::current_raw().is_null() {
        let err = teb::last_error();
        if err != 0 {
            return err;
        }
    }
    fallback
}

impl Drop for Submission {
    fn drop(&mut self) {
        if let Some(token) = self.upload_context_token.take() {
            unsafe {
                CloseHandle(token as HANDLE);
            }
        }
    }
}

fn submission<T>(handle: HANDLE, f: impl FnOnce(&mut Submission) -> T) -> Option<T> {
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    st.reports
        .get_mut(&(handle as usize))
        .map(|report| f(&mut report.submission))
}

fn extract_safe_basename_units(units: &[u16]) -> Option<Vec<u16>> {
    let start = units
        .iter()
        .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16)
        .map(|pos| pos + 1)
        .unwrap_or(0);
    let base = &units[start..];
    if base.is_empty()
        || base == [b'.' as u16]
        || base == [b'.' as u16, b'.' as u16]
        || base.contains(&0)
    {
        return None;
    }
    Some(base.to_vec())
}

fn trim_trailing_seps(mut units: Vec<u16>) -> Vec<u16> {
    while matches!(units.last().copied(), Some(c) if c == b'\\' as u16 || c == b'/' as u16) {
        units.pop();
    }
    units
}

fn join_dest_candidate(dest_dir: &[u16], collision_idx: u32, base: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(dest_dir.len() + base.len() + 16);
    out.extend_from_slice(dest_dir);
    out.push(b'\\' as u16);
    if collision_idx > 0 {
        for b in collision_idx.to_string().bytes() {
            out.push(b as u16);
        }
        out.push(b'_' as u16);
    }
    out.extend_from_slice(base);
    out.push(0);
    out
}

unsafe fn is_cancel_signaled(h_cancel: HANDLE) -> bool {
    !h_cancel.is_null() && WaitForSingleObject(h_cancel, 0) == WAIT_OBJECT_0
}

// ---------------------------------------------------------------------------
// Exported guest-local report metadata, string, event & file APIs
// ---------------------------------------------------------------------------

/// `WerpGetReportFinalConsent` (`wer.dll` RVA `0x53c00`).
///
/// Reads the report's final consent state (initialized to
/// `WER_CONSENT_NOT_ASKED = 1` on `WerReportCreate`).
pub unsafe extern "win64" fn WerpGetReportFinalConsent(
    hReportHandle: HANDLE,
    pConsent: *mut u32,
) -> HRESULT {
    if !pConsent.is_null() && !writable(pConsent) {
        return E_INVALIDARG;
    }
    if pConsent.is_null() {
        return E_INVALIDARG;
    }
    let Some(consent) = submission(hReportHandle, |s| s.final_consent) else {
        return E_INVALIDARG;
    };
    ptr::write_unaligned(pConsent, consent);
    S_OK
}

/// `WerpGetUploadTime` (`wer.dll` RVA `0x54750`).
///
/// Reads the report's upload timestamp (`FILETIME`, initialized to `{0, 0}`).
pub unsafe extern "win64" fn WerpGetUploadTime(
    hReportHandle: HANDLE,
    pTime: *mut FILETIME,
) -> HRESULT {
    if !pTime.is_null() && !writable(pTime) {
        return E_INVALIDARG;
    }
    if pTime.is_null() {
        return E_INVALIDARG;
    }
    let Some(time) = submission(hReportHandle, |s| s.upload_time) else {
        return E_INVALIDARG;
    };
    ptr::write_unaligned(pTime, time);
    S_OK
}

/// `WerpGetResponseId` (`wer.dll` RVA `0x54020`).
///
/// Writes the report's response ID (`0` on newly created local reports) and,
/// when `pbIsResponseIdValid` is non-NULL, writes `TRUE` (`1`).
pub unsafe extern "win64" fn WerpGetResponseId(
    hReportHandle: HANDLE,
    pdwResponseId: *mut u32,
    pbIsResponseIdValid: *mut BOOL,
) -> HRESULT {
    if !pdwResponseId.is_null() && !writable(pdwResponseId)
        || !pbIsResponseIdValid.is_null() && !writable(pbIsResponseIdValid)
    {
        return E_INVALIDARG;
    }
    if pdwResponseId.is_null() {
        return E_INVALIDARG;
    }
    let Some(response_id) = submission(hReportHandle, |s| s.response_id) else {
        return E_INVALIDARG;
    };
    ptr::write_unaligned(pdwResponseId, response_id);
    if !pbIsResponseIdValid.is_null() {
        ptr::write_unaligned(pbIsResponseIdValid, TRUE);
    }
    S_OK
}

/// `WerpGetBucketId` (`wer.dll` RVA `0x52e60`).
///
/// Allocates or reuses a `WER_STRING_HANDLE` in `*phBucketId` containing the
/// report's bucket ID wide string (`L""` for local non-uploaded reports).
/// Matches reference `wer.dll`: NULL arguments return `E_INVALIDARG`; non-NULL
/// invalid/closed report handles return `E_FAIL`.
pub unsafe extern "win64" fn WerpGetBucketId(
    hReportHandle: HANDLE,
    phBucketId: *mut HANDLE,
) -> HRESULT {
    if !phBucketId.is_null() && !writable(phBucketId) {
        return E_INVALIDARG;
    }
    if hReportHandle.is_null() || phBucketId.is_null() {
        return E_INVALIDARG;
    }
    let Some(wide) = submission(hReportHandle, |s| {
        to_wide_z(&s.bucket_id).into_boxed_slice()
    }) else {
        return E_FAIL;
    };
    set_wer_string(phBucketId, wide)
}

pub(super) unsafe fn set_wer_string(out: *mut HANDLE, wide: Box<[u16]>) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    let existing = ptr::read_unaligned(out);
    let mut s2 = wer52_state().lock().unwrap_or_else(|e| e.into_inner());
    if existing.is_null() {
        if s2.wer_strings.len() >= MAX_WER_STRINGS {
            return E_OUTOFMEMORY;
        }
        let data_addr = wide.as_ptr() as usize;
        let boxed = Box::new(WerStringBox { data_addr });
        let handle_addr = (&*boxed as *const WerStringBox) as usize;
        s2.wer_strings
            .insert(handle_addr, WerStringSlot { boxed, wide });
        drop(s2);
        ptr::write_unaligned(out, handle_addr as HANDLE);
        S_OK
    } else {
        let Some(slot) = s2.wer_strings.get_mut(&(existing as usize)) else {
            return E_INVALIDARG;
        };
        slot.wide = wide;
        slot.boxed.data_addr = slot.wide.as_ptr() as usize;
        S_OK
    }
}

/// `WerpGetWerStringData` (`wer.dll` RVA `0x310e0`).
///
/// Returns the NUL-terminated UTF-16 string pointer owned by a live
/// `WER_STRING_HANDLE`, or `NULL` for `NULL` or unknown/destroyed handles.
pub unsafe extern "win64" fn WerpGetWerStringData(hString: HANDLE) -> LPCWSTR {
    if hString.is_null() {
        return ptr::null();
    }
    let s2 = wer52_state().lock().unwrap_or_else(|e| e.into_inner());
    match s2.wer_strings.get(&(hString as usize)) {
        Some(slot) => slot.wide.as_ptr(),
        None => ptr::null(),
    }
}

/// `WerpDestroyWerString` (`wer.dll` RVA `0x52890`).
///
/// Frees a live `WER_STRING_HANDLE` pointed to by `phString` and writes `NULL`
/// back to `*phString`. Safely ignores `NULL`, unwritable, or untracked values.
pub unsafe extern "win64" fn WerpDestroyWerString(phString: *mut HANDLE) {
    if phString.is_null() || !writable(phString) {
        return;
    }
    let h = ptr::read_unaligned(phString);
    if h.is_null() {
        return;
    }
    let removed = {
        let mut s2 = wer52_state().lock().unwrap_or_else(|e| e.into_inner());
        s2.wer_strings.remove(&(h as usize))
    };
    if removed.is_some() {
        ptr::write_unaligned(phString, ptr::null_mut());
    }
}

/// `WerpReportCancel` (`wer.dll` RVA `0x55470`).
///
/// Marks the guest-local report handle as cancelled.
pub unsafe extern "win64" fn WerpReportCancel(hReportHandle: HANDLE) -> HRESULT {
    submission(hReportHandle, |s| {
        s.cancelled = true;
        S_OK
    })
    .unwrap_or(E_INVALIDARG)
}

/// `WerpCancelUpload` (`wer.dll` RVA `0x52270`).
///
/// Cancels report upload/submission state on `hReportHandle` (delegates to the
/// same report cancellation state as `WerpReportCancel`).
pub unsafe extern "win64" fn WerpCancelUpload(hReportHandle: HANDLE) -> HRESULT {
    WerpReportCancel(hReportHandle)
}

/// `WerpAddMemoryBlock` (`wer.dll` RVA `0x519e0`).
///
/// Records a `(dwProcessId, pvAddress, dwSize, dwFlags)` memory-block metadata
/// entry on `hReportHandle`.
pub unsafe extern "win64" fn WerpAddMemoryBlock(
    hReportHandle: HANDLE,
    dwProcessId: u32,
    pvAddress: LPVOID,
    dwSize: u32,
    dwFlags: u32,
) -> HRESULT {
    if dwProcessId != GetCurrentProcessId()
        || dwSize == 0
        || dwSize > WER_MAX_MEM_BLOCK_SIZE
        || pvAddress.is_null()
        || (pvAddress as usize).checked_add(dwSize as usize).is_none()
    {
        return E_INVALIDARG;
    }
    submission(hReportHandle, |s| {
        if s.memory_blocks.len() >= MAX_MEMORY_BLOCKS {
            return E_OUTOFMEMORY;
        }
        s.memory_blocks
            .push((dwProcessId, pvAddress as usize, dwSize, dwFlags));
        S_OK
    })
    .unwrap_or(E_INVALIDARG)
}

/// `WerpAddRegisteredDataToReport` (`wer.dll` RVA `0x51aa0`).
///
/// Attaches files, memory blocks, and excluded memory blocks registered on the
/// current guest process (`WerRegisterFile`, `WerRegisterMemoryBlock`,
/// `WerRegisterExcludedMemoryBlock`) to `hReportHandle`.
/// Returns `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)` when the process has no
/// registered WER items.
pub unsafe extern "win64" fn WerpAddRegisteredDataToReport(
    hReportHandle: HANDLE,
    hProcess: HANDLE,
) -> HRESULT {
    if hReportHandle.is_null() || hProcess.is_null() {
        return E_INVALIDARG;
    }
    if !is_self(hProcess) {
        return hresult_from_win32(ERROR_INVALID_HANDLE);
    }
    let id = hReportHandle as usize;
    let (mut reg_files, mut reg_mem, mut reg_excl) = {
        let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.reports.contains_key(&id) {
            return E_INVALIDARG;
        }
        let files: Vec<(String, u32, u32)> = st
            .registered_files
            .iter()
            .map(|(p, &(ty, fl))| (p.clone(), ty, fl))
            .collect();
        let mem: Vec<(usize, u32)> = st.memory_blocks.iter().map(|(&a, &s)| (a, s)).collect();
        let excl: Vec<(usize, u32)> = st
            .excluded_memory_blocks
            .iter()
            .map(|(&a, &s)| (a, s))
            .collect();
        (files, mem, excl)
    };

    if reg_files.is_empty() && reg_mem.is_empty() && reg_excl.is_empty() {
        return hresult_from_win32(ERROR_NOT_FOUND);
    }

    reg_files.sort_by(|a, b| a.0.cmp(&b.0));
    reg_mem.sort_by_key(|&(a, _)| a);
    reg_excl.sort_by_key(|&(a, _)| a);

    for (path, reg_type, reg_flags) in reg_files {
        let rep_file_type = if reg_type == WER_REG_FILE_TYPE_USER_DOCUMENT {
            WER_FILE_TYPE_USER_DOCUMENT_I32
        } else {
            WER_FILE_TYPE_OTHER_I32
        };
        let mut file_flags = (reg_flags & 0x7FFF) | WER_REG_FILE_BASE_FLAGS;
        if (reg_flags & 0x2) != 0 {
            file_flags &= !WER_REG_FILE_CLEAR_BIT24;
        }
        let path_w = to_wide_z(&path);
        let hr = WerpAddFile(
            hReportHandle,
            path_w.as_ptr(),
            rep_file_type,
            file_flags,
            ptr::null(),
            ptr::null(),
        );
        if hr < 0 {
            return hr;
        }
    }

    let pid = GetCurrentProcessId();
    submission(hReportHandle, |s| {
        if s.memory_blocks.len() + reg_mem.len() > MAX_MEMORY_BLOCKS
            || s.excluded_memory_blocks.len() + reg_excl.len() > MAX_MEMORY_BLOCKS
        {
            return E_OUTOFMEMORY;
        }
        let entry = |(addr, size)| (pid, addr, size, WER_REG_MEM_BLOCK_FLAG);
        s.memory_blocks.extend(reg_mem.into_iter().map(entry));
        s.excluded_memory_blocks
            .extend(reg_excl.into_iter().map(entry));
        S_OK
    })
    .unwrap_or(E_INVALIDARG)
}

/// `WerpExtractReportFiles` (`wer.dll` RVA `0x529f0`).
///
/// Extracts non-excluded guest files attached to `hReportHandle` into the
/// existing guest directory `pwzDestDir`, resolving filename collisions with
/// `1_<name>`..`50_<name>` and aborting with `E_ABORT` when `hCancelEvent` is
/// signaled.
pub unsafe extern "win64" fn WerpExtractReportFiles(
    hReportHandle: HANDLE,
    pwzDestDir: LPCWSTR,
    hCancelEvent: HANDLE,
) -> HRESULT {
    if hReportHandle.is_null() || pwzDestDir.is_null() {
        return E_INVALIDARG;
    }
    let Some(dest_units_raw) = wide_units(pwzDestDir, MAX_WIDE_SCAN) else {
        return E_INVALIDARG;
    };
    if dest_units_raw.is_empty() {
        return E_INVALIDARG;
    }
    let files = match super::retail::extraction_files(hReportHandle) {
        Ok(files) => files,
        Err(hr) => return hr,
    };
    let mut dest_check_z = dest_units_raw.clone();
    dest_check_z.push(0);
    let attrs = GetFileAttributesW(dest_check_z.as_ptr());
    if attrs == INVALID_FILE_ATTRIBUTES || (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 {
        return E_INVALIDARG;
    }

    let dest_dir = trim_trailing_seps(dest_units_raw);
    if dest_dir.is_empty() {
        return E_INVALIDARG;
    }

    for (fflags, disp, src_path) in files {
        if (fflags & WER_FILE_FLAG_SKIP_EXTRACT) != 0 {
            continue;
        }
        if is_cancel_signaled(hCancelEvent) {
            return E_ABORT;
        }
        let base_src = if disp.is_empty() { &src_path } else { &disp };
        let Some(base_name) = extract_safe_basename_units(base_src) else {
            return E_INVALIDARG;
        };
        if src_path.is_empty() {
            return E_INVALIDARG;
        }

        let mut chosen_dst: Option<Vec<u16>> = None;
        for attempt in 0..=MAX_EXTRACT_COLLISIONS {
            let cand = join_dest_candidate(&dest_dir, attempt, &base_name);
            if GetFileAttributesW(cand.as_ptr()) == INVALID_FILE_ATTRIBUTES {
                chosen_dst = Some(cand);
                break;
            }
        }
        let Some(dst_z) = chosen_dst else {
            return hresult_from_win32(ERROR_FILE_EXISTS);
        };

        let mut src_z = src_path;
        src_z.push(0);
        if CopyFileW(src_z.as_ptr(), dst_z.as_ptr(), TRUE) == FALSE {
            return hresult_from_win32(current_last_error_or(ERROR_FILE_NOT_FOUND));
        }

        if is_cancel_signaled(hCancelEvent) {
            return E_ABORT;
        }
    }

    S_OK
}

/// `WerpSetReportUploadContextToken` (`wer.dll` RVA `0x56ab0`).
///
/// Replaces the report's duplicated upload context token handle (`NULL` clears
/// any stored handle). Matches reference `wer.dll`: invalid/NULL report handles
/// return `E_FAIL`.
pub unsafe extern "win64" fn WerpSetReportUploadContextToken(
    hReportHandle: HANDLE,
    hToken: HANDLE,
) -> HRESULT {
    let Some(prev) = submission(hReportHandle, |s| s.upload_context_token.take()) else {
        return E_FAIL;
    };
    if let Some(old) = prev {
        CloseHandle(old as HANDLE);
    }
    if hToken.is_null() {
        return S_OK;
    }
    if let Err(code) = crate::advapi32::token_modified_id(hToken) {
        return hresult_from_win32(code);
    }
    let self_proc = GetCurrentProcess();
    let mut dup: HANDLE = ptr::null_mut();
    if DuplicateHandle(
        self_proc,
        hToken,
        self_proc,
        &mut dup,
        0,
        FALSE,
        DUPLICATE_SAME_ACCESS,
    ) == FALSE
    {
        return hresult_from_win32(current_last_error_or(ERROR_INVALID_HANDLE));
    }

    let Some(raced_prev) = submission(hReportHandle, |s| {
        s.upload_context_token.replace(dup as usize)
    }) else {
        CloseHandle(dup);
        return E_FAIL;
    };
    if let Some(old_tok) = raced_prev {
        let _ = CloseHandle(old_tok as HANDLE);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::{
        WerRegisterExcludedMemoryBlock, WerRegisterFile, WerRegisterMemoryBlock, WerReportAddFile,
        WerReportCloseHandle, WerReportCreate, WerUnregisterExcludedMemoryBlock, WerUnregisterFile,
        WerUnregisterMemoryBlock, WerpGetFileByIndex, WerpGetNumFiles, WER_FILE_TYPE_OTHER,
        WER_FILE_TYPE_USER_DOCUMENT, WER_REG_FILE_TYPE_OTHER, WER_REPORT_APPLICATION_CRASH,
    };
    use super::*;
    use crate::advapi32::OpenProcessToken;
    use crate::kernel32::file::{
        CreateDirectoryW, CreateFileW, DeleteFileW, GetTempPathW, ReadFile, RemoveDirectoryW,
        WriteFile,
    };
    use crate::kernel32::threads::{CreateEventW, SetEvent};
    use crate::strings::from_wide;
    use crate::types::INVALID_HANDLE_VALUE;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const TOKEN_QUERY: u32 = 0x0008;

    unsafe fn write_temp_file(path_w: &[u16], body: &[u8]) {
        let fh = CreateFileW(
            path_w.as_ptr(),
            GENERIC_WRITE,
            0,
            ptr::null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        assert_ne!(fh, INVALID_HANDLE_VALUE);
        let mut written = 0u32;
        assert_ne!(
            WriteFile(
                fh,
                body.as_ptr().cast(),
                body.len() as u32,
                &mut written,
                ptr::null_mut()
            ),
            FALSE
        );
        assert_eq!(written as usize, body.len());
        assert_ne!(CloseHandle(fh), FALSE);
    }

    unsafe fn read_temp_file(path_w: &[u16]) -> Vec<u8> {
        let fh = CreateFileW(
            path_w.as_ptr(),
            GENERIC_READ,
            1,
            ptr::null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        );
        assert_ne!(fh, INVALID_HANDLE_VALUE);
        let mut buf = vec![0u8; 256];
        let mut read = 0u32;
        assert_ne!(
            ReadFile(
                fh,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut read,
                ptr::null_mut()
            ),
            FALSE
        );
        assert_ne!(CloseHandle(fh), FALSE);
        buf.truncate(read as usize);
        buf
    }

    #[test]
    fn metadata_getters_and_wer_string_lifecycle() {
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

            // Final consent defaults to WER_CONSENT_NOT_ASKED (1).
            let mut consent_raw = [0xAAu8; 6];
            assert_eq!(
                WerpGetReportFinalConsent(h, consent_raw.as_mut_ptr().add(1).cast()),
                S_OK
            );
            let consent = ptr::read_unaligned(consent_raw.as_ptr().add(1).cast::<u32>());
            assert_eq!(consent, WER_CONSENT_NOT_ASKED);
            assert_eq!(WerpGetReportFinalConsent(h, ptr::null_mut()), E_INVALIDARG);

            // Upload time defaults to {0, 0}.
            let mut ft_raw = [0x55u8; 10];
            assert_eq!(
                WerpGetUploadTime(h, ft_raw.as_mut_ptr().add(1).cast()),
                S_OK
            );
            let ft = ptr::read_unaligned(ft_raw.as_ptr().add(1).cast::<FILETIME>());
            assert_eq!(ft.to_u64(), 0);
            assert_eq!(WerpGetUploadTime(h, ptr::null_mut()), E_INVALIDARG);

            // Response ID defaults to 0 with valid = TRUE; 3rd arg optional.
            let mut resp_id = 0xDEAD_BEEFu32;
            let mut resp_valid: BOOL = FALSE;
            assert_eq!(WerpGetResponseId(h, &mut resp_id, &mut resp_valid), S_OK);
            assert_eq!(resp_id, 0);
            assert_eq!(resp_valid, TRUE);
            resp_id = 0x1234;
            assert_eq!(WerpGetResponseId(h, &mut resp_id, ptr::null_mut()), S_OK);
            assert_eq!(resp_id, 0);
            assert_eq!(
                WerpGetResponseId(h, ptr::null_mut(), &mut resp_valid),
                E_INVALIDARG
            );

            // Bucket ID allocates a WER_STRING_HANDLE, reuses it, and destroys it cleanly.
            let mut ws_raw = [0u8; std::mem::size_of::<HANDLE>() + 2];
            assert_eq!(WerpGetBucketId(h, ws_raw.as_mut_ptr().add(1).cast()), S_OK);
            let ws1 = ptr::read_unaligned(ws_raw.as_ptr().add(1).cast::<HANDLE>());
            assert!(!ws1.is_null());
            let data1 = WerpGetWerStringData(ws1);
            assert!(!data1.is_null());
            assert_eq!(from_wide(data1), "");

            // Second call with existing handle reuses same handle.
            assert_eq!(WerpGetBucketId(h, ws_raw.as_mut_ptr().add(1).cast()), S_OK);
            let ws2 = ptr::read_unaligned(ws_raw.as_ptr().add(1).cast::<HANDLE>());
            assert_eq!(ws2, ws1);

            // Destroy clears handle slot to NULL and makes old handle return NULL data.
            WerpDestroyWerString(ws_raw.as_mut_ptr().add(1).cast());
            let ws_after = ptr::read_unaligned(ws_raw.as_ptr().add(1).cast::<HANDLE>());
            assert!(ws_after.is_null());
            assert!(WerpGetWerStringData(ws1).is_null());
            assert!(WerpGetWerStringData(ptr::null_mut()).is_null());
            WerpDestroyWerString(ptr::null_mut());
            WerpDestroyWerString(ws_raw.as_mut_ptr().add(1).cast());

            // Invalid/closed handle rejection.
            let mut ws: HANDLE = ptr::null_mut();
            assert_eq!(WerpGetBucketId(ptr::null_mut(), &mut ws), E_INVALIDARG);
            assert_eq!(WerpGetBucketId(h, ptr::null_mut()), E_INVALIDARG);
            assert_eq!(WerReportCloseHandle(h), S_OK);
            assert_eq!(WerpGetReportFinalConsent(h, &mut resp_id), E_INVALIDARG);
            assert_eq!(
                WerpGetUploadTime(h, ft_raw.as_mut_ptr().cast()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpGetResponseId(h, &mut resp_id, &mut resp_valid),
                E_INVALIDARG
            );
            assert_eq!(WerpGetBucketId(h, &mut ws), E_FAIL);
        }
    }

    #[test]
    fn cancel_memory_block_and_upload_token() {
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

            assert_eq!(WerpReportCancel(h), S_OK);
            assert_eq!(WerpCancelUpload(h), S_OK);
            let mut result = 0;
            assert_eq!(super::super::WerReportSubmit(h, 2, 0, &mut result), S_OK);
            assert_eq!(result, super::super::WER_REPORT_CANCELLED);
            let mut consent = 0;
            assert_eq!(WerpGetReportFinalConsent(h, &mut consent), S_OK);
            assert_eq!(consent, 2);

            // Memory block recording.
            let mut block = [0u8; 64];
            assert_eq!(
                WerpAddMemoryBlock(
                    h,
                    GetCurrentProcessId(),
                    block.as_mut_ptr().cast(),
                    block.len() as u32,
                    0x0100_0000
                ),
                S_OK
            );
            {
                let blocks = submission(h, |s| s.memory_blocks.clone()).unwrap();
                assert_eq!(blocks.len(), 1);
                assert_eq!(blocks[0].1, block.as_ptr() as usize);
                assert_eq!(blocks[0].2, 64);
                assert_eq!(blocks[0].3, 0x0100_0000);
            }

            // Upload context token duplication & clear.
            let mut tok: HANDLE = ptr::null_mut();
            assert_ne!(
                OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok),
                FALSE
            );
            assert!(!tok.is_null());
            assert_eq!(WerpSetReportUploadContextToken(h, tok), S_OK);
            assert_ne!(CloseHandle(tok), FALSE);
            assert_eq!(WerpSetReportUploadContextToken(h, ptr::null_mut()), S_OK);
            assert_eq!(
                WerpSetReportUploadContextToken(h, 0x1234usize as HANDLE),
                hresult_from_win32(ERROR_INVALID_HANDLE)
            );
            assert_eq!(
                WerpSetReportUploadContextToken(ptr::null_mut(), ptr::null_mut()),
                E_FAIL
            );

            assert_eq!(WerReportCloseHandle(h), S_OK);
            assert_eq!(WerpReportCancel(h), E_INVALIDARG);
            assert_eq!(WerpCancelUpload(h), E_INVALIDARG);
            assert_eq!(
                WerpAddMemoryBlock(h, 1, block.as_mut_ptr().cast(), 16, 0),
                E_INVALIDARG
            );
            assert_eq!(WerpSetReportUploadContextToken(h, ptr::null_mut()), E_FAIL);
        }
    }

    #[test]
    fn registered_data_attach_and_extract_files_guest_local() {
        unsafe {
            let mut tmp_dir = [0u16; 260];
            let tlen = GetTempPathW(tmp_dir.len() as u32, tmp_dir.as_mut_ptr());
            assert!(tlen > 0 && (tlen as usize) < tmp_dir.len());
            let dir_str = from_wide(tmp_dir.as_ptr());
            let _mount = crate::path::tests::temp_mount(&dir_str);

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

            // Empty process registrations -> ERROR_NOT_FOUND; bad process -> ERROR_INVALID_HANDLE.
            assert_eq!(
                WerpAddRegisteredDataToReport(ptr::null_mut(), GetCurrentProcess()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddRegisteredDataToReport(h, ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpAddRegisteredDataToReport(h, 0x1234usize as HANDLE),
                hresult_from_win32(ERROR_INVALID_HANDLE)
            );
            assert_eq!(
                WerpAddRegisteredDataToReport(h, GetCurrentProcess()),
                hresult_from_win32(ERROR_NOT_FOUND)
            );

            // Create two temp files and register one as UserDocument, one as Other.
            let f1_str = format!("{dir_str}wer52_u_doc.txt");
            let f2_str = format!("{dir_str}wer52_u_oth.txt");
            let f1_w = to_wide_z(&f1_str);
            let f2_w = to_wide_z(&f2_str);
            write_temp_file(&f1_w, b"WER52-DOC");
            write_temp_file(&f2_w, b"WER52-OTH");

            let mut mem_buf = [0x42u8; 32];
            let excl_buf = [0x99u8; 16];
            assert_eq!(
                WerRegisterFile(f1_w.as_ptr(), WER_REG_FILE_TYPE_USER_DOCUMENT, 0x0001),
                S_OK
            );
            assert_eq!(
                WerRegisterFile(f2_w.as_ptr(), WER_REG_FILE_TYPE_OTHER, 0x0002),
                S_OK
            );
            assert_eq!(
                WerRegisterMemoryBlock(mem_buf.as_mut_ptr().cast(), 32),
                S_OK
            );
            assert_eq!(
                WerRegisterExcludedMemoryBlock(excl_buf.as_ptr().cast(), 16),
                S_OK
            );

            assert_eq!(WerpAddRegisteredDataToReport(h, GetCurrentProcess()), S_OK);

            let mut nfiles = 0u32;
            assert_eq!(WerpGetNumFiles(h, &mut nfiles), S_OK);
            assert_eq!(nfiles, 2);
            let (mut ft0, mut fl0) = (0u32, 0u32);
            let (mut ft1, mut fl1) = (0u32, 0u32);
            assert_eq!(
                WerpGetFileByIndex(
                    h,
                    0,
                    &mut ft0,
                    &mut fl0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                S_OK
            );
            assert_eq!(
                WerpGetFileByIndex(
                    h,
                    1,
                    &mut ft1,
                    &mut fl1,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut()
                ),
                S_OK
            );
            assert_eq!(ft0, WER_FILE_TYPE_USER_DOCUMENT);
            assert_eq!(fl0, 0x0180_0001);
            assert_eq!(ft1, WER_FILE_TYPE_OTHER);
            assert_eq!(fl1, 0x0081_0002);

            assert_eq!(WerUnregisterFile(f1_w.as_ptr()), S_OK);
            assert_eq!(WerUnregisterFile(f2_w.as_ptr()), S_OK);
            assert_eq!(WerUnregisterMemoryBlock(mem_buf.as_mut_ptr().cast()), S_OK);
            assert_eq!(
                WerUnregisterExcludedMemoryBlock(excl_buf.as_ptr().cast()),
                S_OK
            );

            // Add a colliding display name + skip-extract entry and extract into dest dir.
            let same_disp = to_wide_z("dup_item.txt");
            assert_eq!(
                WerpAddFile(
                    h,
                    f1_w.as_ptr(),
                    WER_FILE_TYPE_OTHER_I32,
                    0,
                    same_disp.as_ptr(),
                    ptr::null()
                ),
                S_OK
            );
            assert_eq!(
                WerpAddFile(
                    h,
                    f2_w.as_ptr(),
                    WER_FILE_TYPE_OTHER_I32,
                    0,
                    same_disp.as_ptr(),
                    ptr::null()
                ),
                S_OK
            );
            assert_eq!(
                WerReportAddFile(
                    h,
                    f1_w.as_ptr(),
                    WER_FILE_TYPE_OTHER,
                    WER_FILE_FLAG_SKIP_EXTRACT
                ),
                S_OK
            );

            let out_dir_str = format!("{dir_str}wer52_out_unit");
            let out_dir_w = to_wide_z(&out_dir_str);
            let _ = CreateDirectoryW(out_dir_w.as_ptr(), ptr::null_mut());

            // Non-existent dest dir rejected.
            let bad_dir_w = to_wide_z(&format!("{dir_str}wer52_no_such_dir"));
            assert_eq!(
                WerpExtractReportFiles(h, bad_dir_w.as_ptr(), ptr::null_mut()),
                E_INVALIDARG
            );
            // Existing regular file (not directory) rejected.
            assert_eq!(
                WerpExtractReportFiles(h, f1_w.as_ptr(), ptr::null_mut()),
                E_INVALIDARG
            );

            let cancel_ev = CreateEventW(ptr::null_mut(), TRUE, FALSE, ptr::null());
            assert!(!cancel_ev.is_null());
            assert_eq!(
                WerpExtractReportFiles(h, out_dir_w.as_ptr(), cancel_ev),
                S_OK
            );

            let ext_doc_w = to_wide_z(&format!("{out_dir_str}\\wer52_u_doc.txt"));
            let ext_oth_w = to_wide_z(&format!("{out_dir_str}\\wer52_u_oth.txt"));
            let ext_dup0_w = to_wide_z(&format!("{out_dir_str}\\dup_item.txt"));
            let ext_dup1_w = to_wide_z(&format!("{out_dir_str}\\1_dup_item.txt"));
            let ext_skip_w = to_wide_z(&format!("{out_dir_str}\\1_wer52_u_doc.txt"));
            assert_eq!(read_temp_file(&ext_doc_w), b"WER52-DOC");
            assert_eq!(read_temp_file(&ext_oth_w), b"WER52-OTH");
            assert_eq!(read_temp_file(&ext_dup0_w), b"WER52-DOC");
            assert_eq!(read_temp_file(&ext_dup1_w), b"WER52-OTH");
            assert_eq!(
                GetFileAttributesW(ext_skip_w.as_ptr()),
                INVALID_FILE_ATTRIBUTES
            );

            // Signaled cancel event aborts with E_ABORT.
            assert_ne!(SetEvent(cancel_ev), FALSE);
            assert_eq!(
                WerpExtractReportFiles(h, out_dir_w.as_ptr(), cancel_ev),
                E_ABORT
            );
            assert_ne!(CloseHandle(cancel_ev), FALSE);

            // Cleanup.
            let _ = DeleteFileW(ext_doc_w.as_ptr());
            let _ = DeleteFileW(ext_oth_w.as_ptr());
            let _ = DeleteFileW(ext_dup0_w.as_ptr());
            let _ = DeleteFileW(ext_dup1_w.as_ptr());
            let _ = RemoveDirectoryW(out_dir_w.as_ptr());
            let _ = DeleteFileW(f1_w.as_ptr());
            let _ = DeleteFileW(f2_w.as_ptr());
            assert_eq!(WerReportCloseHandle(h), S_OK);
            assert_eq!(
                WerpExtractReportFiles(h, out_dir_w.as_ptr(), ptr::null_mut()),
                E_INVALIDARG
            );
        }
    }
}
