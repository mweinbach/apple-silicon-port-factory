// Ported from Wine 11.23 dlls/wer/ and dlls/kernelbase/ (LGPL-2.1-or-later)
//! `wer.dll`: Windows Error Reporting APIs.
//!
//! Tracks process-level WER flags, runtime exception modules, registered/excluded memory blocks,
//! registered files, custom metadata, registry-backed excluded applications, and full in-memory
//! WER report lifecycles (`WerReportCreate` .. `WerReportSubmit` .. `WerReportCloseHandle`).
//! Because Microsoft's cloud WER telemetry service is unavailable on Apple platforms,
//! `WerReportSubmit` logs the structured report and honestly reports `WerDisabled`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::strings::{from_wide, to_wide_z};
use crate::types::err::*;
use crate::types::*;

mod retail;
pub use retail::*;
mod wer52;
mod store58;
mod archive271;
pub use archive271::{WerpOpenUserArchive, WerpOpenUserQueue};
// @exports WerpOpenUserArchive WerpOpenUserQueue
mod param168;
mod werr187;
// @exports WerpAddAppCompatData
pub use werr187::WerpAddAppCompatData;
// @exports WerpAddSecondaryParameter WerpGetNumSecParams WerpGetSecParamByIndex WerpAddTextToReport
pub use param168::{WerpAddSecondaryParameter, WerpGetNumSecParams, WerpGetSecParamByIndex, WerpAddTextToReport};
mod wer110;
mod owned399;
pub(in crate::misc) use owned399::Report as MachineReport;
pub(in crate::misc) use owned399::purge_owned_machine_reports;
mod config394;
mod sysprep399;
mod upsell450;
mod prompt450;
mod recovery466;
mod response622;
pub use response622::{WerpCancelResponseDownload, WerpDownloadResponse, WerpDownloadResponseTemplate};
// @exports WerpCancelResponseDownload WerpDownloadResponse WerpDownloadResponseTemplate
pub use recovery466::WerpSetCallBack;
// @exports WerpSetCallBack
// @exports WerpShowUpsellUI WerpPromtUser
pub use upsell450::WerpShowUpsellUI;
pub use prompt450::WerpPromtUser;
// @exports WerSysprepCleanup WerSysprepGeneralize
pub use sysprep399::{WerSysprepCleanup, WerSysprepGeneralize};
// @exports WerSysprepSpecialize WerUnattendedSetup
pub use config394::{WerSysprepSpecialize, WerUnattendedSetup};
pub use wer110::{WerpGetReportConsent, WerpIsDisabled, WerpGetResponseUrl, WerpArchiveReport};
// @exports WerpGetReportConsent WerpIsDisabled WerpGetResponseUrl WerpArchiveReport
pub use store58::*;
// @exports WerpOpenMachineArchive WerpOpenMachineQueue WerpCloseStore WerpEnumerateStoreStart WerpEnumerateStoreNext
// @exports WerpLoadReport WerpGetStoreLocation WerpGetStoreType WerpDeleteReport WerpGetTextFromReport
// @exports WerpSubmitReportFromStore
pub use wer52::*;
// @exports WerpGetReportFinalConsent WerpGetUploadTime WerpGetResponseId
// @exports WerpGetBucketId WerpGetWerStringData WerpDestroyWerString
// @exports WerpReportCancel WerpCancelUpload WerpAddMemoryBlock WerpAddRegisteredDataToReport
// @exports WerpExtractReportFiles WerpSetReportUploadContextToken
// @exports WerpGetEventType WerpSetEventName WerpGetReportType WerpGetReportFlags WerpSetReportFlags
// @exports WerpGetReportInformation WerpSetReportInformation WerpGetReportTime WerpSetReportTime
// @exports WerpGetNumSigParams WerpGetSigParamByIndex WerpGetUIParamByIndex
// @exports WerpSetDynamicParameter WerpGetDynamicParameter WerpAddFile WerpGetNumFiles
// @exports WerpGetFileByIndex WerpGetFilePathByIndex
pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (werapi.h, Win64)
// ---------------------------------------------------------------------------

pub const WER_MAX_PARAM_COUNT: u32 = 10;
pub const WER_MAX_MEM_BLOCK_SIZE: u32 = 64 * 1024;
pub const WER_MAX_PREFERRED_MODULES_BUFFER: usize = 256;

// WER_REPORT_TYPE
pub const WER_REPORT_NON_CRITICAL: u32 = 0;
pub const WER_REPORT_CRITICAL: u32 = 1;
pub const WER_REPORT_APPLICATION_CRASH: u32 = 2;
pub const WER_REPORT_APPLICATION_HANG: u32 = 3;
pub const WER_REPORT_KERNEL: u32 = 4;
pub const WER_REPORT_INVALID: u32 = 5;

// WER_CONSENT
pub const WER_CONSENT_NOT_ASKED: u32 = 1;
pub const WER_CONSENT_APPROVED: u32 = 2;
pub const WER_CONSENT_DENIED: u32 = 3;
pub const WER_CONSENT_ALWAYS_PROMPT: u32 = 4;
pub const WER_CONSENT_MAX: u32 = 5;

// WER_FILE_TYPE
pub const WER_FILE_TYPE_MICRODUMP: u32 = 1;
pub const WER_FILE_TYPE_MINIDUMP: u32 = 2;
pub const WER_FILE_TYPE_HEAPDUMP: u32 = 3;
pub const WER_FILE_TYPE_USER_DOCUMENT: u32 = 4;
pub const WER_FILE_TYPE_OTHER: u32 = 5;
pub const WER_FILE_TYPE_MAX: u32 = 6;

// WER_REGISTER_FILE_TYPE
pub const WER_REG_FILE_TYPE_USER_DOCUMENT: u32 = 1;
pub const WER_REG_FILE_TYPE_OTHER: u32 = 2;
pub const WER_REG_FILE_TYPE_MAX: u32 = 3;

// WER_DUMP_TYPE
pub const WER_DUMP_TYPE_MICRO_DUMP: u32 = 1;
pub const WER_DUMP_TYPE_MINI_DUMP: u32 = 2;
pub const WER_DUMP_TYPE_HEAP_DUMP: u32 = 3;
pub const WER_DUMP_TYPE_TRIAGE_DUMP: u32 = 4;
pub const WER_DUMP_TYPE_MAX: u32 = 5;

// WER_REPORT_UI
pub const WER_UI_ADDITIONAL_DATA_DLG_HEADER: u32 = 1;
pub const WER_UI_MAX: u32 = 12;

// WER_SUBMIT_RESULT
pub const WER_REPORT_QUEUED: u32 = 1;
pub const WER_REPORT_UPLOADED: u32 = 2;
pub const WER_REPORT_DEBUG: u32 = 3;
pub const WER_REPORT_FAILED: u32 = 4;
pub const WER_DISABLED: u32 = 5;
pub const WER_REPORT_CANCELLED: u32 = 6;
pub const WER_DISABLED_QUEUE: u32 = 7;
pub const WER_REPORT_ASYNC: u32 = 8;
pub const WER_CUSTOM_ACTION: u32 = 9;

// WER_FAULT_REPORTING_* flags
pub const WER_FAULT_REPORTING_FLAG_NOHEAP: u32 = 0x0001;
pub const WER_FAULT_REPORTING_FLAG_QUEUE: u32 = 0x0002;
pub const WER_FAULT_REPORTING_FLAG_DISABLE_THREAD_SUSPENSION: u32 = 0x0004;
pub const WER_FAULT_REPORTING_FLAG_QUEUE_UPLOAD: u32 = 0x0008;
pub const WER_FAULT_REPORTING_ALWAYS_SHOW_UI: u32 = 0x0010;
pub const WER_FAULT_REPORTING_NO_UI: u32 = 0x0020;
pub const WER_FAULT_REPORTING_FLAG_NO_HEAP_ON_QUEUE: u32 = 0x0040;
pub const WER_FAULT_REPORTING_DISABLE_SNAPSHOT_CRASH: u32 = 0x0080;
pub const WER_FAULT_REPORTING_DISABLE_SNAPSHOT_HANG: u32 = 0x0100;
pub const WER_FAULT_REPORTING_CRITICAL: u32 = 0x0200;
pub const WER_FAULT_REPORTING_DISABLE_SNAPSHOT_DUMP: u32 = 0x0400;

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const REG_DWORD: u32 = 4;
const KEY_ALL_ACCESS: u32 = 0x000F_003F;

const EXCLUDED_APPS_SUBKEY: &str = "Software\\Microsoft\\Windows Error Reporting\\ExcludedApplications";

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        0
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as i32
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WER_REPORT_INFORMATION {
    pub dwSize: u32,
    pub hProcess: HANDLE,
    pub wzConsentKey: [u16; 64],
    pub wzFriendlyEventName: [u16; 128],
    pub wzApplicationName: [u16; 128],
    pub wzApplicationPath: [u16; 260],
    pub wzDescription: [u16; 512],
    pub hwndParent: HWND,
}
const _: () = assert!(std::mem::size_of::<WER_REPORT_INFORMATION>() == 2208);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WER_EXCEPTION_INFORMATION {
    pub pExceptionPointers: *mut c_void,
    pub bClientPointers: BOOL,
}
const _: () = assert!(std::mem::size_of::<WER_EXCEPTION_INFORMATION>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WER_DUMP_CUSTOM_OPTIONS {
    pub dwSize: u32,
    pub dwMask: u32,
    pub dwDumpFlags: u32,
    pub bOnlyThisThread: BOOL,
    pub dwExceptionThreadFlags: u32,
    pub dwOtherThreadFlags: u32,
    pub dwExceptionThreadExFlags: u32,
    pub dwOtherThreadExFlags: u32,
    pub dwPreferredModuleFlags: u32,
    pub dwOtherModuleFlags: u32,
    pub wzPreferredModuleList: [u16; WER_MAX_PREFERRED_MODULES_BUFFER],
}
const _: () = assert!(std::mem::size_of::<WER_DUMP_CUSTOM_OPTIONS>() == 552);

// ---------------------------------------------------------------------------
// Internal WER process & report state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct WerReportFile {
    path: String,
    _file_type: u32,
    _flags: u32,
}

#[derive(Clone)]
struct WerReportDump {
    dump_type: u32,
    _flags: u32,
    exception_code: Option<u32>,
}

struct WerReport {
    download: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    callback: Option<std::sync::Arc<recovery466::CallbackEntry>>,
    dispatching: bool,
    ext: Box<retail::RetailReportExt>,
    submission: wer52::Submission,
    store: store58::StoreReportExt,
    sec_params: param168::SecParamExt,
    event_type: String,
    report_type: u32,
    local_application: bool,
    friendly_name: String,
    app_name: String,
    params: [Option<(Option<String>, String)>; 10],
    files: Vec<WerReportFile>,
    dumps: Vec<WerReportDump>,
    ui_options: HashMap<u32, String>,
}

#[derive(Default)]
struct WerProcessState {
    flags: u32,
    exception_modules: Vec<(String, usize)>,
    memory_blocks: HashMap<usize, u32>,
    excluded_memory_blocks: HashMap<usize, u32>,
    registered_files: HashMap<String, (u32, u32)>,
    custom_metadata: HashMap<String, String>,
    reports: HashMap<usize, WerReport>,
}

static NEXT_REPORT_HANDLE: AtomicUsize = AtomicUsize::new(0x5745_0001);

fn wer_state() -> &'static Mutex<WerProcessState> {
    static STATE: OnceLock<Mutex<WerProcessState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(WerProcessState::default()))
}

/// Extract basename after the last `\` for `WerAdd/RemoveExcludedApplication`.
/// Rejects NULL, empty strings, or paths ending with `\`.
unsafe fn extract_excluded_basename(exe_name: LPCWSTR) -> Result<String, HRESULT> {
    if exe_name.is_null() {
        return Err(E_INVALIDARG);
    }
    let s = from_wide(exe_name);
    if s.is_empty() {
        return Err(E_INVALIDARG);
    }
    if let Some(pos) = s.rfind('\\') {
        let base = &s[pos + 1..];
        if base.is_empty() {
            return Err(E_INVALIDARG);
        }
        Ok(base.to_string())
    } else {
        Ok(s)
    }
}

// ---------------------------------------------------------------------------
// Process registration APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WerRegisterRuntimeExceptionModule(
    pwszOutOfProcessCallbackDll: LPCWSTR,
    pContext: LPVOID,
) -> HRESULT {
    if pwszOutOfProcessCallbackDll.is_null() {
        return E_INVALIDARG;
    }
    let dll = from_wide(pwszOutOfProcessCallbackDll);
    if dll.is_empty() || dll.len() >= 260 {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let key_lower = dll.to_ascii_lowercase();
    if let Some(existing) = st
        .exception_modules
        .iter_mut()
        .find(|(p, _)| p.to_ascii_lowercase() == key_lower)
    {
        existing.1 = pContext as usize;
    } else {
        st.exception_modules.push((dll, pContext as usize));
    }
    S_OK
}

pub unsafe extern "win64" fn WerUnregisterRuntimeExceptionModule(
    pwszOutOfProcessCallbackDll: LPCWSTR,
    pContext: LPVOID,
) -> HRESULT {
    if pwszOutOfProcessCallbackDll.is_null() {
        return E_INVALIDARG;
    }
    let dll = from_wide(pwszOutOfProcessCallbackDll);
    if dll.is_empty() {
        return E_INVALIDARG;
    }
    let key_lower = dll.to_ascii_lowercase();
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(idx) = st
        .exception_modules
        .iter()
        .position(|(p, ctx)| p.to_ascii_lowercase() == key_lower && *ctx == pContext as usize)
    {
        st.exception_modules.remove(idx);
        S_OK
    } else {
        hresult_from_win32(ERROR_NOT_FOUND)
    }
}

pub unsafe extern "win64" fn WerRegisterMemoryBlock(pvAddress: LPVOID, dwSize: u32) -> HRESULT {
    if pvAddress.is_null() || dwSize == 0 || dwSize > WER_MAX_MEM_BLOCK_SIZE {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    st.memory_blocks.insert(pvAddress as usize, dwSize);
    S_OK
}

pub unsafe extern "win64" fn WerUnregisterMemoryBlock(pvAddress: LPVOID) -> HRESULT {
    if pvAddress.is_null() {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.memory_blocks.remove(&(pvAddress as usize)).is_some() {
        S_OK
    } else {
        hresult_from_win32(ERROR_NOT_FOUND)
    }
}

pub unsafe extern "win64" fn WerRegisterExcludedMemoryBlock(
    address: LPCVOID,
    size: u32,
) -> HRESULT {
    if address.is_null() || size == 0 {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    st.excluded_memory_blocks.insert(address as usize, size);
    S_OK
}

pub unsafe extern "win64" fn WerUnregisterExcludedMemoryBlock(address: LPCVOID) -> HRESULT {
    if address.is_null() {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.excluded_memory_blocks.remove(&(address as usize)).is_some() {
        S_OK
    } else {
        hresult_from_win32(ERROR_NOT_FOUND)
    }
}

pub unsafe extern "win64" fn WerRegisterFile(
    pwzFile: LPCWSTR,
    regFileType: u32,
    dwFlags: u32,
) -> HRESULT {
    if pwzFile.is_null() || regFileType == 0 || regFileType >= WER_REG_FILE_TYPE_MAX {
        return E_INVALIDARG;
    }
    let path = from_wide(pwzFile);
    if path.is_empty() || path.len() >= 260 {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    st.registered_files
        .insert(path.to_ascii_lowercase(), (regFileType, dwFlags));
    S_OK
}

pub unsafe extern "win64" fn WerUnregisterFile(pwzFilePath: LPCWSTR) -> HRESULT {
    if pwzFilePath.is_null() {
        return E_INVALIDARG;
    }
    let path = from_wide(pwzFilePath);
    if path.is_empty() {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.registered_files.remove(&path.to_ascii_lowercase()).is_some() {
        S_OK
    } else {
        hresult_from_win32(ERROR_NOT_FOUND)
    }
}

pub unsafe extern "win64" fn WerRegisterCustomMetadata(key: LPCWSTR, value: LPCWSTR) -> HRESULT {
    if key.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let k = from_wide(key);
    let v = from_wide(value);
    if k.is_empty() || k.len() > 64 || v.len() > 128 {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    st.custom_metadata.insert(k, v);
    S_OK
}

pub unsafe extern "win64" fn WerUnregisterCustomMetadata(key: LPCWSTR) -> HRESULT {
    if key.is_null() {
        return E_INVALIDARG;
    }
    let k = from_wide(key);
    if k.is_empty() {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.custom_metadata.remove(&k).is_some() {
        S_OK
    } else {
        hresult_from_win32(ERROR_NOT_FOUND)
    }
}

pub unsafe extern "win64" fn WerSetFlags(dwFlags: u32) -> HRESULT {
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    st.flags = dwFlags;
    S_OK
}

pub unsafe extern "win64" fn WerGetFlags(hProcess: HANDLE, pdwFlags: *mut u32) -> HRESULT {
    if pdwFlags.is_null() {
        return E_INVALIDARG;
    }
    if !crate::kernel32::process::is_self(hProcess) {
        return hresult_from_win32(ERROR_INVALID_HANDLE);
    }
    let st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pdwFlags, st.flags);
    S_OK
}

// ---------------------------------------------------------------------------
// Excluded applications (registry-backed)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WerAddExcludedApplication(
    pwzExeName: LPCWSTR,
    bAllUsers: BOOL,
) -> HRESULT {
    let base = match extract_excluded_basename(pwzExeName) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let root = if bAllUsers != FALSE { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
    let sub_w = to_wide_z(EXCLUDED_APPS_SUBKEY);
    let mut hkey: HANDLE = std::ptr::null_mut();
    let res = crate::advapi32::RegCreateKeyExW(
        root,
        sub_w.as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        KEY_ALL_ACCESS,
        std::ptr::null_mut(),
        &mut hkey,
        std::ptr::null_mut(),
    );
    if res != ERROR_SUCCESS {
        return E_ACCESSDENIED;
    }
    let val_w = to_wide_z(&base);
    let one = 1u32.to_le_bytes();
    let set_res = crate::advapi32::RegSetValueExW(hkey, val_w.as_ptr(), 0, REG_DWORD, one.as_ptr(), 4);
    crate::advapi32::RegCloseKey(hkey);
    if set_res == ERROR_SUCCESS { S_OK } else { E_ACCESSDENIED }
}

pub unsafe extern "win64" fn WerRemoveExcludedApplication(
    pwzExeName: LPCWSTR,
    bAllUsers: BOOL,
) -> HRESULT {
    let base = match extract_excluded_basename(pwzExeName) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let root = if bAllUsers != FALSE { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
    let sub_w = to_wide_z(EXCLUDED_APPS_SUBKEY);
    let mut hkey: HANDLE = std::ptr::null_mut();
    let res = crate::advapi32::RegCreateKeyExW(
        root,
        sub_w.as_ptr(),
        0,
        std::ptr::null_mut(),
        0,
        KEY_ALL_ACCESS,
        std::ptr::null_mut(),
        &mut hkey,
        std::ptr::null_mut(),
    );
    if res != ERROR_SUCCESS {
        return E_ACCESSDENIED;
    }
    let val_w = to_wide_z(&base);
    let del_res = crate::advapi32::RegDeleteValueW(hkey, val_w.as_ptr());
    crate::advapi32::RegCloseKey(hkey);
    if del_res == ERROR_SUCCESS {
        S_OK
    } else {
        hresult_from_win32(ERROR_ENVVAR_NOT_FOUND)
    }
}

// ---------------------------------------------------------------------------
// Error report creation, configuration, submission, and teardown
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WerReportCreate(
    pwzEventType: LPCWSTR,
    repType: u32,
    pReportInformation: *const WER_REPORT_INFORMATION,
    phReportHandle: *mut HANDLE,
) -> HRESULT {
    if crate::kernel32::memory::inaccessible(phReportHandle as usize, size_of::<HANDLE>(), true).is_some() {
        return E_INVALIDARG;
    }
    phReportHandle.write_unaligned(std::ptr::null_mut());
    if pwzEventType.is_null() || repType >= WER_REPORT_INVALID {
        return E_INVALIDARG;
    }
    let Ok(event_type) = crate::kernel32::memory::read_terminated_text(pwzEventType as usize, true, 32768) else {
        return E_INVALIDARG;
    };
    if event_type.is_empty() {
        return E_INVALIDARG;
    }

    let mut report = WerReport {
        download: None,
        callback: None,
        dispatching: false,
        ext: Box::new(retail::RetailReportExt::new()),
        submission: Default::default(),
        store: Default::default(),
        sec_params: Default::default(),
        event_type,
        report_type: repType,
        local_application: true,
        friendly_name: String::new(),
        app_name: String::new(),
        params: Default::default(),
        files: Vec::new(),
        dumps: Vec::new(),
        ui_options: HashMap::new(),
    };

    if !pReportInformation.is_null() {
        let hr = retail::update_information(&mut report, pReportInformation);
        if hr != S_OK { return hr; }
    }
    let id = NEXT_REPORT_HANDLE.fetch_add(4, Ordering::Relaxed);
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    st.reports.insert(id, report);
    std::ptr::write_unaligned(phReportHandle, id as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn WerReportSetParameter(
    hReportHandle: HANDLE,
    dwparamID: u32,
    pwzName: LPCWSTR,
    pwzValue: LPCWSTR,
) -> HRESULT {
    if hReportHandle.is_null() || dwparamID >= WER_MAX_PARAM_COUNT || pwzValue.is_null() {
        return E_INVALIDARG;
    }
    let name = if pwzName.is_null() { None } else { Some(from_wide(pwzName)) };
    let value = from_wide(pwzValue);
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    report.params[dwparamID as usize] = Some((name, value));
    S_OK
}

pub unsafe extern "win64" fn WerReportAddFile(
    hReportHandle: HANDLE,
    pwzPath: LPCWSTR,
    repFileType: u32,
    dwFileFlags: u32,
) -> HRESULT {
    if hReportHandle.is_null()
        || pwzPath.is_null()
        || repFileType == 0
        || repFileType >= WER_FILE_TYPE_MAX
    {
        return E_INVALIDARG;
    }
    let path = from_wide(pwzPath);
    if path.is_empty() {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    report.files.push(WerReportFile {
        path,
        _file_type: repFileType,
        _flags: dwFileFlags,
    });
    S_OK
}

pub unsafe extern "win64" fn WerReportAddDump(
    hReportHandle: HANDLE,
    _hProcess: HANDLE,
    _hThread: HANDLE,
    dumpType: u32,
    pExceptionParam: *const WER_EXCEPTION_INFORMATION,
    pDumpCustomOptions: *const WER_DUMP_CUSTOM_OPTIONS,
    dwFlags: u32,
) -> HRESULT {
    if hReportHandle.is_null() || dumpType == 0 || dumpType >= WER_DUMP_TYPE_MAX {
        return E_INVALIDARG;
    }
    if !pDumpCustomOptions.is_null() {
        let sz = std::ptr::read_unaligned(std::ptr::addr_of!((*pDumpCustomOptions).dwSize));
        if (sz as usize) < std::mem::size_of::<WER_DUMP_CUSTOM_OPTIONS>() {
            return E_INVALIDARG;
        }
    }
    let local = _hProcess.is_null() || crate::kernel32::process::is_self(_hProcess);
    let exception_code = if local && !pExceptionParam.is_null() {
        let ep = std::ptr::read_unaligned(std::ptr::addr_of!((*pExceptionParam).pExceptionPointers));
        if !ep.is_null() {
            let rec = std::ptr::read_unaligned(ep as *const *const u32);
            if !rec.is_null() {
                Some(std::ptr::read_unaligned(rec))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    report.local_application &= local;
    report.dumps.push(WerReportDump {
        dump_type: dumpType,
        _flags: dwFlags,
        exception_code,
    });
    S_OK
}

pub unsafe extern "win64" fn WerReportSetUIOption(
    hReportHandle: HANDLE,
    repUITypeID: u32,
    pwzValue: LPCWSTR,
) -> HRESULT {
    if hReportHandle.is_null() || repUITypeID == 0 || repUITypeID >= WER_UI_MAX {
        return E_INVALIDARG;
    }
    let val = if pwzValue.is_null() { String::new() } else { from_wide(pwzValue) };
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    report.ui_options.insert(repUITypeID, val);
    S_OK
}

pub unsafe extern "win64" fn WerReportSubmit(
    hReportHandle: HANDLE,
    consent: u32,
    dwFlags: u32,
    pSubmitResult: *mut u32,
) -> HRESULT {
    let Some(output) = crate::kernel32::guest::WatchedDword::capture(pSubmitResult) else {
        return E_INVALIDARG;
    };
    if consent == 0 || consent >= WER_CONSENT_MAX {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = st.reports.get_mut(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    if report.store.loaded {
        if report.store.submitted {
            drop(st);
            if !output.write(WER_REPORT_FAILED) {
                return E_INVALIDARG;
            }
            return hresult_from_win32(5023);
        }
        report.store.submitted = true;
    }
    report.submission.final_consent = consent;
    let cancelled = report.submission.cancelled || consent == WER_CONSENT_DENIED;
    let set_params = report.params.iter().filter(|p| p.is_some()).count();
    let file_paths: Vec<&str> = report.files.iter().map(|f| f.path.as_str()).collect();
    let dump_summary: Vec<(u32, Option<u32>)> = report
        .dumps
        .iter()
        .map(|d| (d.dump_type, d.exception_code))
        .collect();
    log::info!(
        "wer!WerReportSubmit(event={:?}, type={}, app={:?}, friendly={:?}, params={}, files={:?}, dumps={:?}, flags={:#x}, cancelled={cancelled}, memory_blocks={}, exclusions={})",
        report.event_type,
        report.report_type,
        report.app_name,
        report.friendly_name,
        set_params,
        file_paths,
        dump_summary,
        dwFlags,
        report.submission.memory_blocks.len(),
        report.submission.excluded_memory_blocks.len()
    );
    let result = if cancelled {
        WER_REPORT_CANCELLED
    } else {
        WER_DISABLED
    };
    // Honor the explicit synchronous local WER_SUBMIT_HONOR_RECOVERY
    // request only. Sending a report or launching an external WER client
    // remains disabled. Drop the lock before a reentrant guest callback.
    let recover = !cancelled && dwFlags & (1 | 0x20 | 0x400) == 1
        && consent == WER_CONSENT_APPROVED
        && report.local_application
        && matches!(report.report_type, WER_REPORT_APPLICATION_CRASH | WER_REPORT_APPLICATION_HANG);
    let exception = report.dumps.iter().find_map(|dump| dump.exception_code)
        .filter(|code| code & 0xc000_0000 == 0xc000_0000);
    drop(st);
    if !output.write(result) {
        return E_INVALIDARG;
    }
    recovery466::run_submit_callbacks_and_recovery(hReportHandle, result, recover, exception);
    S_OK
}

pub unsafe extern "win64" fn WerReportCloseHandle(hReportHandle: HANDLE) -> HRESULT {
    if hReportHandle.is_null() {
        return E_INVALIDARG;
    }
    let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let removed = st.reports.remove(&(hReportHandle as usize));
    if let Some(cancel) = removed.as_ref().and_then(|report| report.download.as_ref()) {
        cancel.store(true, Ordering::Release);
    }
    drop(st); // Report destruction can close a duplicated token.
    if removed.is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_wer_table() {
        for sym in [
            "WerRegisterRuntimeExceptionModule",
            "WerUnregisterRuntimeExceptionModule",
            "WerRegisterMemoryBlock",
            "WerUnregisterMemoryBlock",
            "WerRegisterFile",
            "WerUnregisterFile",
            "WerRegisterExcludedMemoryBlock",
            "WerSetFlags",
            "WerGetFlags",
            "WerReportCreate",
            "WerReportSetParameter",
            "WerReportAddFile",
            "WerReportAddDump",
            "WerReportSetUIOption",
            "WerReportSubmit",
            "WerReportCloseHandle",
            "WerAddExcludedApplication",
            "WerRemoveExcludedApplication",
        ] {
            assert!(crate::lookup("wer.dll", sym).is_some(), "missing wer.dll!{sym}");
        }
        for sym in [
            "WerReportCreate",
            "WerReportSetParameter",
            "WerReportAddDump",
            "WerReportSubmit",
            "WerReportCloseHandle",
        ] {
            assert!(
                crate::lookup("ext-ms-win-wer-reporting-l1-1-0.dll", sym).is_some(),
                "missing ext-ms-win-wer-reporting-l1-1-0.dll!{sym}"
            );
        }
    }

    #[test]
    fn process_registration_flags_memory_files_and_modules() {
        unsafe {
            assert_eq!(WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP | WER_FAULT_REPORTING_NO_UI), S_OK);
            let mut flags = 0u32;
            assert_eq!(WerGetFlags(crate::kernel32::process::GetCurrentProcess(), &mut flags), S_OK);
            assert_eq!(flags, WER_FAULT_REPORTING_FLAG_NOHEAP | WER_FAULT_REPORTING_NO_UI);
            assert_eq!(WerGetFlags(crate::kernel32::process::GetCurrentProcess(), std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(WerGetFlags(0x1234usize as HANDLE, &mut flags), hresult_from_win32(ERROR_INVALID_HANDLE));

            // Runtime exception module
            let dll = to_wide_z("C:\\App\\crash_ext.dll");
            let ctx = 0xCAFEusize as LPVOID;
            assert_eq!(WerRegisterRuntimeExceptionModule(std::ptr::null(), ctx), E_INVALIDARG);
            assert_eq!(WerRegisterRuntimeExceptionModule(dll.as_ptr(), ctx), S_OK);
            assert_eq!(WerUnregisterRuntimeExceptionModule(dll.as_ptr(), ctx), S_OK);
            assert_eq!(WerUnregisterRuntimeExceptionModule(dll.as_ptr(), ctx), hresult_from_win32(ERROR_NOT_FOUND));

            // Memory block & excluded memory block
            let mut buf = [0u8; 64];
            assert_eq!(WerRegisterMemoryBlock(std::ptr::null_mut(), 64), E_INVALIDARG);
            assert_eq!(WerRegisterMemoryBlock(buf.as_mut_ptr() as LPVOID, WER_MAX_MEM_BLOCK_SIZE + 1), E_INVALIDARG);
            assert_eq!(WerRegisterMemoryBlock(buf.as_mut_ptr() as LPVOID, 64), S_OK);
            assert_eq!(WerUnregisterMemoryBlock(buf.as_mut_ptr() as LPVOID), S_OK);
            assert_eq!(WerUnregisterMemoryBlock(buf.as_mut_ptr() as LPVOID), hresult_from_win32(ERROR_NOT_FOUND));

            assert_eq!(WerRegisterExcludedMemoryBlock(buf.as_ptr() as LPCVOID, 32), S_OK);
            assert_eq!(WerUnregisterExcludedMemoryBlock(buf.as_ptr() as LPCVOID), S_OK);

            // Registered file
            let f = to_wide_z("C:\\App\\diag.log");
            assert_eq!(WerRegisterFile(f.as_ptr(), WER_REG_FILE_TYPE_MAX, 0), E_INVALIDARG);
            assert_eq!(WerRegisterFile(f.as_ptr(), WER_REG_FILE_TYPE_OTHER, 1), S_OK);
            assert_eq!(WerUnregisterFile(f.as_ptr()), S_OK);
            assert_eq!(WerUnregisterFile(f.as_ptr()), hresult_from_win32(ERROR_NOT_FOUND));
        }
    }

    #[test]
    fn excluded_applications_match_wine_semantics() {
        unsafe {
            assert_eq!(WerAddExcludedApplication(std::ptr::null(), FALSE), E_INVALIDARG);
            let empty = to_wide_z("");
            assert_eq!(WerAddExcludedApplication(empty.as_ptr(), FALSE), E_INVALIDARG);
            let trailing = to_wide_z("C:\\Windows\\");
            assert_eq!(WerAddExcludedApplication(trailing.as_ptr(), FALSE), E_INVALIDARG);
            assert_eq!(WerRemoveExcludedApplication(trailing.as_ptr(), FALSE), E_INVALIDARG);

            let full = to_wide_z("C:\\Games\\wer_test_app.exe");
            let base = to_wide_z("wer_test_app.exe");
            let _ = WerRemoveExcludedApplication(base.as_ptr(), FALSE);

            assert_eq!(WerAddExcludedApplication(full.as_ptr(), FALSE), S_OK);
            assert_eq!(WerAddExcludedApplication(base.as_ptr(), FALSE), S_OK);
            assert_eq!(WerRemoveExcludedApplication(base.as_ptr(), FALSE), S_OK);
            assert_eq!(
                WerRemoveExcludedApplication(base.as_ptr(), FALSE),
                hresult_from_win32(ERROR_ENVVAR_NOT_FOUND)
            );
        }
    }

    #[test]
    fn report_full_lifecycle_and_validation() {
        unsafe {
            let ev = to_wide_z("APPCRASH");
            let mut h: HANDLE = 0xDEAD_BEEFusize as HANDLE;

            // Validation errors
            assert_eq!(WerReportCreate(ev.as_ptr(), WER_REPORT_CRITICAL, std::ptr::null(), std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(WerReportCreate(std::ptr::null(), WER_REPORT_CRITICAL, std::ptr::null(), &mut h), E_INVALIDARG);
            assert!(h.is_null());
            assert_eq!(WerReportCreate(ev.as_ptr(), WER_REPORT_INVALID, std::ptr::null(), &mut h), E_INVALIDARG);

            // Create with WER_REPORT_INFORMATION
            let mut info: WER_REPORT_INFORMATION = std::mem::zeroed();
            info.dwSize = std::mem::size_of::<WER_REPORT_INFORMATION>() as u32;
            let app = to_wide_z("TestGame");
            info.wzApplicationName[..app.len()].copy_from_slice(&app);
            assert_eq!(WerReportCreate(ev.as_ptr(), WER_REPORT_APPLICATION_CRASH, &info, &mut h), S_OK);
            assert!(!h.is_null());

            // Parameters
            let p0_name = to_wide_z("AppName");
            let p0_val = to_wide_z("TestGame.exe");
            assert_eq!(WerReportSetParameter(h, 0, p0_name.as_ptr(), p0_val.as_ptr()), S_OK);
            assert_eq!(WerReportSetParameter(h, WER_MAX_PARAM_COUNT, p0_name.as_ptr(), p0_val.as_ptr()), E_INVALIDARG);

            // File + Dump + UI option
            let log_file = to_wide_z("C:\\Temp\\crash.txt");
            assert_eq!(WerReportAddFile(h, log_file.as_ptr(), WER_FILE_TYPE_OTHER, 0), S_OK);
            assert_eq!(WerReportAddFile(h, log_file.as_ptr(), WER_FILE_TYPE_MAX, 0), E_INVALIDARG);

            let exc_code: u32 = 0xC000_0005;
            let exc_ptrs = [&exc_code as *const u32 as *const c_void, std::ptr::null()];
            let exc_info = WER_EXCEPTION_INFORMATION {
                pExceptionPointers: exc_ptrs.as_ptr() as *mut c_void,
                bClientPointers: FALSE,
            };
            assert_eq!(
                WerReportAddDump(
                    h,
                    crate::kernel32::process::GetCurrentProcess(),
                    std::ptr::null_mut(),
                    WER_DUMP_TYPE_MINI_DUMP,
                    &exc_info,
                    std::ptr::null(),
                    0
                ),
                S_OK
            );

            let ui_hdr = to_wide_z("Crash Report");
            assert_eq!(WerReportSetUIOption(h, WER_UI_ADDITIONAL_DATA_DLG_HEADER, ui_hdr.as_ptr()), S_OK);
            assert_eq!(WerReportSetUIOption(h, WER_UI_MAX, ui_hdr.as_ptr()), E_INVALIDARG);

            // Submit
            let mut result = 0u32;
            assert_eq!(WerReportSubmit(h, WER_CONSENT_APPROVED, 0, &mut result), S_OK);
            assert_eq!(result, WER_DISABLED);
            assert_eq!(WerReportSubmit(h, WER_CONSENT_DENIED, 0, &mut result), S_OK);
            assert_eq!(result, WER_REPORT_CANCELLED);

            // Close + double close
            assert_eq!(WerReportCloseHandle(h), S_OK);
            assert_eq!(WerReportCloseHandle(h), E_INVALIDARG);
            assert_eq!(WerReportCloseHandle(std::ptr::null_mut()), E_INVALIDARG);
        }
    }
}
