// Ported from Wine 11.23 dlls/qmgr/ and include/bits*.idl (LGPL-2.1-or-later)
//! `qmgr.dll`: Background Intelligent Transfer Service (BITS 1.0–3.0) COM runtime.
//!
//! Implements `CLSID_BackgroundCopyManager` (1.0 / 1.5 / 2.0 / 2.5 / 3.0),
//! `IBackgroundCopyManager`, dual-interface `IBackgroundCopyJob`..`IBackgroundCopyJob4`
//! + `IBackgroundCopyJobHttpOptions`, `IBackgroundCopyFile`..`IBackgroundCopyFile2`,
//! `IBackgroundCopyError`, `IEnumBackgroundCopyJobs`, and `IEnumBackgroundCopyFiles`,
//! with real local file transfers and WinHTTP HTTP/HTTPS downloads, callback
//! notifications (`IBackgroundCopyCallback` / `IBackgroundCopyCallback2`), and
//! `ServiceMain`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_slot, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, ComPtr, Guid, IID_IClassFactory,
    IID_IUnknown,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::winhttp;
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs, HRESULTs & ABI types (bits.idl .. bits3_0.idl, bitsmsg.h)
// ---------------------------------------------------------------------------

pub const CLSID_BACKGROUND_COPY_MANAGER: Guid = guid("4991d34b-80a1-4291-83b6-3328366b9097");
pub const CLSID_BACKGROUND_COPY_MANAGER1_5: Guid = guid("f087771f-d74f-4c1a-bb8a-e16aca9124ea");
pub const CLSID_BACKGROUND_COPY_MANAGER2_0: Guid = guid("6d18ad12-bde3-4393-b311-099c346e6df9");
pub const CLSID_BACKGROUND_COPY_MANAGER2_5: Guid = guid("03ca98d6-ff5d-49b8-abc6-03dd84127020");
pub const CLSID_BACKGROUND_COPY_MANAGER3_0: Guid = guid("659cdea7-489e-11d9-a9cd-000d56965251");

pub const IID_IBACKGROUND_COPY_FILE: Guid = guid("01b7bd23-fb88-4a77-8490-5891d3e4653a");
pub const IID_IBACKGROUND_COPY_FILE2: Guid = guid("83e81b93-0873-474d-8a8c-f2018b1a939c");
pub const IID_IENUM_BACKGROUND_COPY_FILES: Guid = guid("ca51e165-c365-424c-8d41-24aaa4ff3c40");
pub const IID_IBACKGROUND_COPY_ERROR: Guid = guid("19c613a0-fcb8-4f28-81ae-897c3d078f81");
pub const IID_IBACKGROUND_COPY_JOB: Guid = guid("37668d37-507e-4160-9316-26306d150b12");
pub const IID_IBACKGROUND_COPY_JOB2: Guid = guid("54b50739-686f-45eb-9dff-d6a9a0faa9af");
pub const IID_IBACKGROUND_COPY_JOB3: Guid = guid("443c8934-90ff-48ed-bcde-26f5c7450042");
pub const IID_IBACKGROUND_COPY_JOB4: Guid = guid("659cdeae-489e-11d9-a9cd-000d56965251");
pub const IID_IBACKGROUND_COPY_JOB_HTTP_OPTIONS: Guid =
    guid("f1bd1079-9f01-4bdc-8036-f09b70095066");
pub const IID_IENUM_BACKGROUND_COPY_JOBS: Guid = guid("1af4f612-3b71-466f-8f58-7b6f73ac57ad");
pub const IID_IBACKGROUND_COPY_CALLBACK: Guid = guid("97ea99c7-0186-4ad4-8df9-c5b4e0ed6b22");
pub const IID_IBACKGROUND_COPY_CALLBACK2: Guid = guid("659cdeac-489e-11d9-a9cd-000d56965251");
pub const IID_IBACKGROUND_COPY_MANAGER: Guid = guid("5ce34c0d-0dc9-4c1f-897c-daa1b78cee7c");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub const BG_SIZE_UNKNOWN: u64 = u64::MAX;

pub const BG_NOTIFY_JOB_TRANSFERRED: ULONG = 0x0001;
pub const BG_NOTIFY_JOB_ERROR: ULONG = 0x0002;
pub const BG_NOTIFY_DISABLE: ULONG = 0x0004;
pub const BG_NOTIFY_JOB_MODIFICATION: ULONG = 0x0008;
pub const BG_NOTIFY_FILE_TRANSFERRED: ULONG = 0x0010;
const BG_NOTIFY_VALID_MASK: ULONG = BG_NOTIFY_JOB_TRANSFERRED
    | BG_NOTIFY_JOB_ERROR
    | BG_NOTIFY_DISABLE
    | BG_NOTIFY_JOB_MODIFICATION
    | BG_NOTIFY_FILE_TRANSFERRED;

pub const BG_S_PARTIAL_COMPLETE: HRESULT = 0x0020_0017;
pub const BG_S_UNABLE_TO_DELETE_FILES: HRESULT = 0x0020_001A;

pub const BG_E_HTTP_ERROR_400: HRESULT = 0x8019_0190u32 as i32;
pub const BG_E_HTTP_ERROR_401: HRESULT = 0x8019_0191u32 as i32;
pub const BG_E_HTTP_ERROR_404: HRESULT = 0x8019_0194u32 as i32;
pub const BG_E_HTTP_ERROR_407: HRESULT = 0x8019_0197u32 as i32;
pub const BG_E_HTTP_ERROR_414: HRESULT = 0x8019_019Eu32 as i32;
pub const BG_E_HTTP_ERROR_501: HRESULT = 0x8019_01F5u32 as i32;
pub const BG_E_HTTP_ERROR_503: HRESULT = 0x8019_01F7u32 as i32;
pub const BG_E_HTTP_ERROR_504: HRESULT = 0x8019_01F8u32 as i32;
pub const BG_E_HTTP_ERROR_505: HRESULT = 0x8019_01F9u32 as i32;

pub const BG_E_NOT_FOUND: HRESULT = 0x8020_0001u32 as i32;
pub const BG_E_INVALID_STATE: HRESULT = 0x8020_0002u32 as i32;
pub const BG_E_EMPTY: HRESULT = 0x8020_0003u32 as i32;
pub const BG_E_FILE_NOT_AVAILABLE: HRESULT = 0x8020_0004u32 as i32;
pub const BG_E_ERROR_INFORMATION_UNAVAILABLE: HRESULT = 0x8020_000Fu32 as i32;
pub const BG_E_STRING_TOO_LONG: HRESULT = 0x8020_0021u32 as i32;
pub const BG_E_INVALID_AUTH_TARGET: HRESULT = 0x8020_0027u32 as i32;
pub const BG_E_INVALID_AUTH_SCHEME: HRESULT = 0x8020_0028u32 as i32;

// BG_JOB_STATE
pub const BG_JOB_STATE_QUEUED: u32 = 0;
pub const BG_JOB_STATE_CONNECTING: u32 = 1;
pub const BG_JOB_STATE_TRANSFERRING: u32 = 2;
pub const BG_JOB_STATE_SUSPENDED: u32 = 3;
pub const BG_JOB_STATE_ERROR: u32 = 4;
pub const BG_JOB_STATE_TRANSIENT_ERROR: u32 = 5;
pub const BG_JOB_STATE_TRANSFERRED: u32 = 6;
pub const BG_JOB_STATE_ACKNOWLEDGED: u32 = 7;
pub const BG_JOB_STATE_CANCELLED: u32 = 8;

// BG_JOB_PRIORITY
pub const BG_JOB_PRIORITY_NORMAL: u32 = 2;

// BG_JOB_TYPE
pub const BG_JOB_TYPE_DOWNLOAD: u32 = 0;

// BG_JOB_PROXY_USAGE
pub const BG_JOB_PROXY_USAGE_PRECONFIG: u32 = 0;

// BG_ERROR_CONTEXT
pub const BG_ERROR_CONTEXT_NONE: u32 = 0;
pub const BG_ERROR_CONTEXT_LOCAL_FILE: u32 = 4;
pub const BG_ERROR_CONTEXT_REMOTE_FILE: u32 = 5;

// BG_AUTH_TARGET & BG_AUTH_SCHEME
pub const BG_AUTH_TARGET_SERVER: u32 = 1;
pub const BG_AUTH_TARGET_PROXY: u32 = 2;
pub const BG_AUTH_SCHEME_BASIC: u32 = 1;
pub const BG_AUTH_SCHEME_PASSPORT: u32 = 5;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BG_FILE_INFO {
    pub RemoteName: LPWSTR,
    pub LocalName: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<BG_FILE_INFO>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BG_FILE_PROGRESS {
    pub BytesTotal: u64,
    pub BytesTransferred: u64,
    pub Completed: BOOL,
}
const _: () = assert!(std::mem::size_of::<BG_FILE_PROGRESS>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BG_JOB_PROGRESS {
    pub BytesTotal: u64,
    pub BytesTransferred: u64,
    pub FilesTotal: ULONG,
    pub FilesTransferred: ULONG,
}
const _: () = assert!(std::mem::size_of::<BG_JOB_PROGRESS>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BG_JOB_TIMES {
    pub CreationTime: FILETIME,
    pub ModificationTime: FILETIME,
    pub TransferCompletionTime: FILETIME,
}
const _: () = assert!(std::mem::size_of::<BG_JOB_TIMES>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BG_FILE_RANGE {
    pub InitialOffset: u64,
    pub Length: u64,
}
const _: () = assert!(std::mem::size_of::<BG_FILE_RANGE>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BG_JOB_REPLY_PROGRESS {
    pub BytesTotal: u64,
    pub BytesTransferred: u64,
}
const _: () = assert!(std::mem::size_of::<BG_JOB_REPLY_PROGRESS>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BG_BASIC_CREDENTIALS {
    pub UserName: LPWSTR,
    pub Password: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BG_AUTH_CREDENTIALS {
    pub Target: u32,
    pub Scheme: u32,
    pub Basic: BG_BASIC_CREDENTIALS,
}
const _: () = assert!(std::mem::size_of::<BG_AUTH_CREDENTIALS>() == 24);

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static TEMP_SEQ: AtomicU32 = AtomicU32::new(1);

unsafe fn co_dup_wide(s: &str, out: *mut LPWSTR) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let w = to_wide_z(s);
    let byte_len = w.len() * 2;
    let p = CoTaskMemAlloc(byte_len) as LPWSTR;
    if p.is_null() {
        write_null_out(out);
        return E_OUTOFMEMORY;
    }
    for (i, &u) in w.iter().enumerate() {
        std::ptr::write_unaligned(p.add(i), u);
    }
    std::ptr::write_unaligned(out, p);
    S_OK
}

fn bits_error_message(hr: HRESULT) -> &'static str {
    match hr {
        S_OK => "The operation completed successfully.",
        BG_E_NOT_FOUND => "The requested job was not found.",
        BG_E_INVALID_STATE => "The requested action is not allowed in the current job state.",
        BG_E_EMPTY => "There are no files in the job.",
        BG_E_FILE_NOT_AVAILABLE => "No file is available because no URL generated an error.",
        BG_E_ERROR_INFORMATION_UNAVAILABLE => "No errors have occurred.",
        BG_E_STRING_TOO_LONG => "The string is too long.",
        BG_E_HTTP_ERROR_400 => "HTTP status 400: Bad Request.",
        BG_E_HTTP_ERROR_401 => "HTTP status 401: Unauthorized.",
        BG_E_HTTP_ERROR_404 => "HTTP status 404: Not Found.",
        BG_E_HTTP_ERROR_407 => "HTTP status 407: Proxy Authentication Required.",
        BG_E_HTTP_ERROR_503 => "HTTP status 503: Service Unavailable.",
        _ => "BITS background transfer error.",
    }
}

fn hresult_from_http_status(code: u32) -> HRESULT {
    match code {
        200..=299 => S_OK,
        400 => BG_E_HTTP_ERROR_400,
        401 => BG_E_HTTP_ERROR_401,
        404 => BG_E_HTTP_ERROR_404,
        407 => BG_E_HTTP_ERROR_407,
        414 => BG_E_HTTP_ERROR_414,
        501 => BG_E_HTTP_ERROR_501,
        503 => BG_E_HTTP_ERROR_503,
        504 => BG_E_HTTP_ERROR_504,
        505 => BG_E_HTTP_ERROR_505,
        _ => E_FAIL,
    }
}

// ---------------------------------------------------------------------------
// Core shared job/file state (Arc<Mutex<...>> so COM objects & enumerators
// share state cleanly without raw back-pointers or lock-held COM calls)
// ---------------------------------------------------------------------------

struct FileState {
    remote_name: String,
    local_name: String,
    temp_host_path: Option<std::path::PathBuf>,
    progress: BG_FILE_PROGRESS,
    ranges: Vec<BG_FILE_RANGE>,
}

struct JobErrorInfo {
    context: u32,
    code: HRESULT,
    file: Option<Arc<Mutex<FileState>>>,
}

#[derive(Default, Clone)]
struct CredPair {
    user: Option<String>,
    pass: Option<String>,
}

struct JobState {
    id: Guid,
    display_name: String,
    description: String,
    job_type: u32,
    state: u32,
    priority: u32,
    notify_flags: ULONG,
    callback: Option<Arc<ComPtr>>,
    callback_is_v2: bool,
    min_retry_delay: ULONG,
    no_progress_timeout: ULONG,
    error_count: ULONG,
    proxy_usage: u32,
    proxy_list: Option<String>,
    proxy_bypass_list: Option<String>,
    notify_prog: Option<String>,
    notify_params: Option<String>,
    reply_file_name: Option<String>,
    acl_flags: DWORD,
    peer_caching_flags: DWORD,
    max_download_time: ULONG,
    custom_headers: Option<String>,
    security_flags: ULONG,
    creds: [[CredPair; 5]; 2],
    times: BG_JOB_TIMES,
    progress: BG_JOB_PROGRESS,
    files: Vec<Arc<Mutex<FileState>>>,
    error: JobErrorInfo,
}

impl JobState {
    fn is_done(&self) -> bool {
        self.state == BG_JOB_STATE_CANCELLED || self.state == BG_JOB_STATE_ACKNOWLEDGED
    }
}

fn global_jobs() -> &'static Mutex<Vec<Arc<Mutex<JobState>>>> {
    static JOBS: OnceLock<Mutex<Vec<Arc<Mutex<JobState>>>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(Vec::new()))
}

// ---------------------------------------------------------------------------
// IBackgroundCopyFile / IBackgroundCopyFile2 (8 vtable slots)
// ---------------------------------------------------------------------------

struct CopyFileObj {
    file: Arc<Mutex<FileState>>,
}

impl Drop for CopyFileObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_copy_file_obj(file: Arc<Mutex<FileState>>) -> *mut ComObj<CopyFileObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(copy_file_vtbl(), CopyFileObj { file })
}

unsafe extern "win64" fn file_qi(
    this: *mut ComObj<CopyFileObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IBACKGROUND_COPY_FILE, IID_IBACKGROUND_COPY_FILE2])
}

unsafe extern "win64" fn file_get_remote_name(
    this: *mut ComObj<CopyFileObj>,
    out: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let name = ComObj::inner(this)
        .file
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remote_name
        .clone();
    co_dup_wide(&name, out)
}

unsafe extern "win64" fn file_get_local_name(
    this: *mut ComObj<CopyFileObj>,
    out: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let name = ComObj::inner(this)
        .file
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .local_name
        .clone();
    co_dup_wide(&name, out)
}

unsafe extern "win64" fn file_get_progress(
    this: *mut ComObj<CopyFileObj>,
    out: *mut BG_FILE_PROGRESS,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let prog = ComObj::inner(this)
        .file
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .progress;
    std::ptr::write_unaligned(out, prog);
    S_OK
}

unsafe extern "win64" fn file_get_file_ranges(
    this: *mut ComObj<CopyFileObj>,
    range_count: *mut DWORD,
    ranges_out: *mut *mut BG_FILE_RANGE,
) -> HRESULT {
    if this.is_null() || ranges_out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ranges_out);
    let ranges = ComObj::inner(this)
        .file
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ranges
        .clone();
    if !range_count.is_null() {
        std::ptr::write_unaligned(range_count, ranges.len() as DWORD);
    }
    if ranges.is_empty() {
        return S_OK;
    }
    let byte_len = ranges.len() * std::mem::size_of::<BG_FILE_RANGE>();
    let p = CoTaskMemAlloc(byte_len) as *mut BG_FILE_RANGE;
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, &r) in ranges.iter().enumerate() {
        std::ptr::write_unaligned(p.add(i), r);
    }
    std::ptr::write_unaligned(ranges_out, p);
    S_OK
}

unsafe extern "win64" fn file_set_remote_name(
    this: *mut ComObj<CopyFileObj>,
    val: LPCWSTR,
) -> HRESULT {
    if this.is_null() || val.is_null() {
        return E_INVALIDARG;
    }
    let name = from_wide(val);
    if name.is_empty() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .file
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remote_name = name;
    S_OK
}

fn copy_file_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            file_qi as *const () as usize,
            com_add_ref::<CopyFileObj> as *const () as usize,
            com_release::<CopyFileObj> as *const () as usize,
            file_get_remote_name as *const () as usize,
            file_get_local_name as *const () as usize,
            file_get_progress as *const () as usize,
            file_get_file_ranges as *const () as usize,
            file_set_remote_name as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IBackgroundCopyError (8 vtable slots)
// ---------------------------------------------------------------------------

struct CopyErrorObj {
    context: u32,
    code: HRESULT,
    file: Option<Arc<Mutex<FileState>>>,
}

impl Drop for CopyErrorObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_copy_error_obj(
    context: u32,
    code: HRESULT,
    file: Option<Arc<Mutex<FileState>>>,
) -> *mut ComObj<CopyErrorObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(copy_error_vtbl(), CopyErrorObj { context, code, file })
}

unsafe extern "win64" fn err_qi(
    this: *mut ComObj<CopyErrorObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IBACKGROUND_COPY_ERROR])
}

unsafe extern "win64" fn err_get_error(
    this: *mut ComObj<CopyErrorObj>,
    p_context: *mut u32,
    p_code: *mut HRESULT,
) -> HRESULT {
    if this.is_null() || p_context.is_null() || p_code.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    std::ptr::write_unaligned(p_context, inner.context);
    std::ptr::write_unaligned(p_code, inner.code);
    S_OK
}

unsafe extern "win64" fn err_get_file(
    this: *mut ComObj<CopyErrorObj>,
    p_val: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || p_val.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(p_val);
    let inner = ComObj::inner(this);
    let Some(ref f) = inner.file else {
        return BG_E_FILE_NOT_AVAILABLE;
    };
    std::ptr::write_unaligned(p_val, create_copy_file_obj(Arc::clone(f)) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn err_get_error_description(
    this: *mut ComObj<CopyErrorObj>,
    _lang_id: DWORD,
    out: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    co_dup_wide(bits_error_message(ComObj::inner(this).code), out)
}

unsafe extern "win64" fn err_get_context_description(
    this: *mut ComObj<CopyErrorObj>,
    _lang_id: DWORD,
    out: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let msg = match ComObj::inner(this).context {
        BG_ERROR_CONTEXT_LOCAL_FILE => "The error occurred while accessing the local file.",
        BG_ERROR_CONTEXT_REMOTE_FILE => "The error occurred while accessing the remote file.",
        _ => "A BITS transfer error occurred.",
    };
    co_dup_wide(msg, out)
}

unsafe extern "win64" fn err_get_protocol(
    _this: *mut ComObj<CopyErrorObj>,
    out: *mut LPWSTR,
) -> HRESULT {
    co_dup_wide("http", out)
}

fn copy_error_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            err_qi as *const () as usize,
            com_add_ref::<CopyErrorObj> as *const () as usize,
            com_release::<CopyErrorObj> as *const () as usize,
            err_get_error as *const () as usize,
            err_get_file as *const () as usize,
            err_get_error_description as *const () as usize,
            err_get_context_description as *const () as usize,
            err_get_protocol as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IEnumBackgroundCopyFiles (8 vtable slots)
// ---------------------------------------------------------------------------

struct EnumFilesObj {
    files: Vec<Arc<Mutex<FileState>>>,
    index: Mutex<usize>,
}

impl Drop for EnumFilesObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_enum_files(files: Vec<Arc<Mutex<FileState>>>) -> *mut ComObj<EnumFilesObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(enum_files_vtbl(), EnumFilesObj { files, index: Mutex::new(0) })
}

unsafe extern "win64" fn ef_qi(
    this: *mut ComObj<EnumFilesObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_BACKGROUND_COPY_FILES])
}

unsafe extern "win64" fn ef_next(
    this: *mut ComObj<EnumFilesObj>,
    celt: ULONG,
    rgelt: *mut *mut c_void,
    fetched_out: *mut ULONG,
) -> HRESULT {
    if this.is_null() || rgelt.is_null() {
        return E_INVALIDARG;
    }
    if fetched_out.is_null() {
        for i in 0..celt as usize {
            std::ptr::write_unaligned(rgelt.add(i), std::ptr::null_mut());
        }
        if celt != 1 {
            return E_INVALIDARG;
        }
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let avail = inner.files.len().saturating_sub(*idx);
    let count = (celt as usize).min(avail);
    let slice: Vec<Arc<Mutex<FileState>>> = inner.files[*idx..*idx + count].to_vec();
    *idx += count;
    drop(idx);

    for (i, f) in slice.into_iter().enumerate() {
        std::ptr::write_unaligned(rgelt.add(i), create_copy_file_obj(f) as *mut c_void);
    }
    if !fetched_out.is_null() {
        std::ptr::write_unaligned(fetched_out, count as ULONG);
    }
    if count == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ef_skip(this: *mut ComObj<EnumFilesObj>, celt: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let rem = inner.files.len().saturating_sub(*idx);
    if (celt as usize) > rem {
        *idx = inner.files.len();
        S_FALSE
    } else {
        *idx += celt as usize;
        S_OK
    }
}

unsafe extern "win64" fn ef_reset(this: *mut ComObj<EnumFilesObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).index.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn ef_clone(
    this: *mut ComObj<EnumFilesObj>,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || ppenum.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let cur_idx = *inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = create_enum_files(inner.files.clone());
    *ComObj::inner(cloned).index.lock().unwrap_or_else(|e| e.into_inner()) = cur_idx;
    std::ptr::write_unaligned(ppenum, cloned as *mut c_void);
    S_OK
}

unsafe extern "win64" fn ef_get_count(
    this: *mut ComObj<EnumFilesObj>,
    out: *mut ULONG,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).files.len() as ULONG);
    S_OK
}

fn enum_files_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ef_qi as *const () as usize,
            com_add_ref::<EnumFilesObj> as *const () as usize,
            com_release::<EnumFilesObj> as *const () as usize,
            ef_next as *const () as usize,
            ef_skip as *const () as usize,
            ef_reset as *const () as usize,
            ef_clone as *const () as usize,
            ef_get_count as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IEnumBackgroundCopyJobs (8 vtable slots)
// ---------------------------------------------------------------------------

struct EnumJobsObj {
    jobs: Vec<Arc<Mutex<JobState>>>,
    index: Mutex<usize>,
}

impl Drop for EnumJobsObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_enum_jobs(jobs: Vec<Arc<Mutex<JobState>>>) -> *mut ComObj<EnumJobsObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(enum_jobs_vtbl(), EnumJobsObj { jobs, index: Mutex::new(0) })
}

unsafe extern "win64" fn ej_qi(
    this: *mut ComObj<EnumJobsObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IENUM_BACKGROUND_COPY_JOBS])
}

unsafe extern "win64" fn ej_next(
    this: *mut ComObj<EnumJobsObj>,
    celt: ULONG,
    rgelt: *mut *mut c_void,
    fetched_out: *mut ULONG,
) -> HRESULT {
    if this.is_null() || rgelt.is_null() {
        return E_INVALIDARG;
    }
    if fetched_out.is_null() {
        for i in 0..celt as usize {
            std::ptr::write_unaligned(rgelt.add(i), std::ptr::null_mut());
        }
        if celt != 1 {
            return E_INVALIDARG;
        }
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let avail = inner.jobs.len().saturating_sub(*idx);
    let count = (celt as usize).min(avail);
    let slice: Vec<Arc<Mutex<JobState>>> = inner.jobs[*idx..*idx + count].to_vec();
    *idx += count;
    drop(idx);

    for (i, j) in slice.into_iter().enumerate() {
        std::ptr::write_unaligned(rgelt.add(i), create_job_com_obj(j) as *mut c_void);
    }
    if !fetched_out.is_null() {
        std::ptr::write_unaligned(fetched_out, count as ULONG);
    }
    if count == celt as usize { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ej_skip(this: *mut ComObj<EnumJobsObj>, celt: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let rem = inner.jobs.len().saturating_sub(*idx);
    if (celt as usize) > rem {
        *idx = inner.jobs.len();
        S_FALSE
    } else {
        *idx += celt as usize;
        S_OK
    }
}

unsafe extern "win64" fn ej_reset(this: *mut ComObj<EnumJobsObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).index.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn ej_clone(
    this: *mut ComObj<EnumJobsObj>,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || ppenum.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let cur_idx = *inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = create_enum_jobs(inner.jobs.clone());
    *ComObj::inner(cloned).index.lock().unwrap_or_else(|e| e.into_inner()) = cur_idx;
    std::ptr::write_unaligned(ppenum, cloned as *mut c_void);
    S_OK
}

unsafe extern "win64" fn ej_get_count(this: *mut ComObj<EnumJobsObj>, out: *mut ULONG) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).jobs.len() as ULONG);
    S_OK
}

fn enum_jobs_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ej_qi as *const () as usize,
            com_add_ref::<EnumJobsObj> as *const () as usize,
            com_release::<EnumJobsObj> as *const () as usize,
            ej_next as *const () as usize,
            ej_skip as *const () as usize,
            ej_reset as *const () as usize,
            ej_clone as *const () as usize,
            ej_get_count as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Dual-interface JobComObj:
//   offset 0: IBackgroundCopyJob..IBackgroundCopyJob4 (53 vtable slots)
//   offset 8: IBackgroundCopyJobHttpOptions (11 vtable slots)
// ---------------------------------------------------------------------------

#[repr(C)]
struct JobComObj {
    vtbl_job: *const usize,
    vtbl_http: *const usize,
    refs: AtomicU32,
    state: Arc<Mutex<JobState>>,
}

const HTTP_IFACE_OFFSET: usize = std::mem::offset_of!(JobComObj, vtbl_http);

impl Drop for JobComObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_job_com_obj(state: Arc<Mutex<JobState>>) -> *mut JobComObj {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(JobComObj {
        vtbl_job: job_vtbl(),
        vtbl_http: http_options_vtbl(),
        refs: AtomicU32::new(1),
        state,
    }))
}

unsafe fn job_from_http_iface(iface: *mut c_void) -> *mut JobComObj {
    (iface as *mut u8).sub(HTTP_IFACE_OFFSET) as *mut JobComObj
}

unsafe extern "win64" fn job_qi(
    this: *mut JobComObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IBACKGROUND_COPY_JOB
        || iid == IID_IBACKGROUND_COPY_JOB2
        || iid == IID_IBACKGROUND_COPY_JOB3
        || iid == IID_IBACKGROUND_COPY_JOB4
    {
        job_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IBACKGROUND_COPY_JOB_HTTP_OPTIONS {
        job_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).vtbl_http) as *mut c_void,
        );
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn job_add_ref(this: *mut JobComObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn job_release(this: *mut JobComObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        // If this was the last strong reference to JobState, clear callback outside lock.
        let cb_to_drop = if Arc::strong_count(&boxed.state) == 1 {
            boxed
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .callback
                .take()
        } else {
            None
        };
        drop(boxed);
        drop(cb_to_drop);
        0
    } else {
        prev - 1
    }
}

fn transfer_single_file_http(
    remote_url: &str,
    tmp_host: &std::path::Path,
    custom_headers: Option<&str>,
    file_arc: &Arc<Mutex<FileState>>,
    job_arc: &Arc<Mutex<JobState>>,
) -> Result<u64, HRESULT> {
    let url_w = to_wide_z(remote_url);
    let mut host_buf = [0u16; 260];
    let mut path_buf = [0u16; 2048];
    let mut uc = winhttp::URL_COMPONENTSW {
        dw_struct_size: std::mem::size_of::<winhttp::URL_COMPONENTSW>() as u32,
        lpsz_scheme: std::ptr::null_mut(),
        dw_scheme_length: 0,
        n_scheme: 0,
        lpsz_host_name: host_buf.as_mut_ptr(),
        dw_host_name_length: host_buf.len() as u32,
        n_port: 0,
        lpsz_user_name: std::ptr::null_mut(),
        dw_user_name_length: 0,
        lpsz_password: std::ptr::null_mut(),
        dw_password_length: 0,
        lpsz_url_path: path_buf.as_mut_ptr(),
        dw_url_path_length: path_buf.len() as u32,
        lpsz_extra_info: std::ptr::null_mut(),
        dw_extra_info_length: 0,
    };
    if unsafe { winhttp::WinHttpCrackUrl(url_w.as_ptr(), 0, 0, &mut uc) } == FALSE {
        return Err(E_INVALIDARG);
    }
    let flags: u32 = if uc.n_scheme == 2 { 0x0080_0000 } else { 0 }; // WINHTTP_FLAG_SECURE
    let ses = unsafe {
        winhttp::WinHttpOpen(std::ptr::null(), 0, std::ptr::null(), std::ptr::null(), 0)
    };
    if ses == 0 {
        return Err(E_FAIL);
    }
    let con = unsafe { winhttp::WinHttpConnect(ses, host_buf.as_ptr(), uc.n_port, 0) };
    if con == 0 {
        unsafe { winhttp::WinHttpCloseHandle(ses) };
        return Err(E_FAIL);
    }
    let req = unsafe {
        winhttp::WinHttpOpenRequest(
            con,
            std::ptr::null(),
            path_buf.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        )
    };
    if req == 0 {
        unsafe {
            winhttp::WinHttpCloseHandle(con);
            winhttp::WinHttpCloseHandle(ses);
        }
        return Err(E_FAIL);
    }
    let hdr_w = custom_headers.map(to_wide_z);
    let ok = unsafe {
        winhttp::WinHttpSendRequest(
            req,
            hdr_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            if hdr_w.is_some() { u32::MAX } else { 0 },
            std::ptr::null(),
            0,
            0,
            0,
        )
    };
    if ok == FALSE || unsafe { winhttp::WinHttpReceiveResponse(req, std::ptr::null_mut()) } == FALSE {
        unsafe {
            winhttp::WinHttpCloseHandle(req);
            winhttp::WinHttpCloseHandle(con);
            winhttp::WinHttpCloseHandle(ses);
        }
        return Err(E_FAIL);
    }

    let mut status_code = 0u32;
    let mut status_sz = 4u32;
    if unsafe {
        winhttp::WinHttpQueryHeaders(
            req,
            19 | 0x2000_0000, // WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER
            std::ptr::null(),
            &mut status_code as *mut u32 as *mut u8,
            &mut status_sz,
            std::ptr::null_mut(),
        )
    } != FALSE
    {
        let status_hr = hresult_from_http_status(status_code);
        if status_hr < 0 {
            unsafe {
                winhttp::WinHttpCloseHandle(req);
                winhttp::WinHttpCloseHandle(con);
                winhttp::WinHttpCloseHandle(ses);
            }
            return Err(status_hr);
        }
    }

    let mut out_file = match std::fs::File::create(tmp_host) {
        Ok(f) => f,
        Err(_) => {
            unsafe {
                winhttp::WinHttpCloseHandle(req);
                winhttp::WinHttpCloseHandle(con);
                winhttp::WinHttpCloseHandle(ses);
            }
            return Err(E_FAIL);
        }
    };
    let mut total = 0u64;
    let mut chunk = [0u8; 8192];
    loop {
        let mut got = 0u32;
        if unsafe {
            winhttp::WinHttpReadData(req, chunk.as_mut_ptr(), chunk.len() as u32, &mut got)
        } == FALSE
        {
            unsafe {
                winhttp::WinHttpCloseHandle(req);
                winhttp::WinHttpCloseHandle(con);
                winhttp::WinHttpCloseHandle(ses);
            }
            return Err(E_FAIL);
        }
        if got == 0 {
            break;
        }
        if std::io::Write::write_all(&mut out_file, &chunk[..got as usize]).is_err() {
            unsafe {
                winhttp::WinHttpCloseHandle(req);
                winhttp::WinHttpCloseHandle(con);
                winhttp::WinHttpCloseHandle(ses);
            }
            return Err(E_FAIL);
        }
        total += got as u64;
        {
            let mut fg = file_arc.lock().unwrap_or_else(|e| e.into_inner());
            fg.progress.BytesTransferred = total;
        }
        {
            let mut jg = job_arc.lock().unwrap_or_else(|e| e.into_inner());
            jg.progress.BytesTransferred += got as u64;
        }
    }
    unsafe {
        winhttp::WinHttpCloseHandle(req);
        winhttp::WinHttpCloseHandle(con);
        winhttp::WinHttpCloseHandle(ses);
    }
    Ok(total)
}

fn execute_job_transfers(job_ptr: *mut JobComObj, job_arc: &Arc<Mutex<JobState>>) {
    let (files, custom_headers) = {
        let g = job_arc.lock().unwrap_or_else(|e| e.into_inner());
        (g.files.clone(), g.custom_headers.clone())
    };

    for file_arc in files {
        {
            let jg = job_arc.lock().unwrap_or_else(|e| e.into_inner());
            if jg.is_done() || jg.state == BG_JOB_STATE_SUSPENDED || jg.state == BG_JOB_STATE_ERROR
            {
                return;
            }
        }
        let (remote, local, already_done) = {
            let fg = file_arc.lock().unwrap_or_else(|e| e.into_inner());
            (
                fg.remote_name.clone(),
                fg.local_name.clone(),
                fg.progress.Completed != FALSE,
            )
        };
        if already_done {
            continue;
        }

        // Determine staging path adjacent to local_name (or host temp dir).
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let stage_host = crate::path::to_host(&local)
            .and_then(|p| p.parent().map(|dir| dir.join(format!("BIT_{}_{}.tmp", std::process::id(), seq))))
            .unwrap_or_else(|| std::env::temp_dir().join(format!("BIT_{}_{}.tmp", std::process::id(), seq)));
        if let Some(parent) = stage_host.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let is_http = remote.len() >= 7
            && (remote.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
                || remote.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")));

        {
            let mut jg = job_arc.lock().unwrap_or_else(|e| e.into_inner());
            if jg.is_done() || jg.state == BG_JOB_STATE_SUSPENDED || jg.state == BG_JOB_STATE_ERROR
            {
                return;
            }
            jg.state = if is_http {
                BG_JOB_STATE_CONNECTING
            } else {
                BG_JOB_STATE_TRANSFERRING
            };
        }

        let result: Result<u64, (u32, HRESULT)> = if is_http {
            {
                let mut jg = job_arc.lock().unwrap_or_else(|e| e.into_inner());
                if jg.is_done()
                    || jg.state == BG_JOB_STATE_SUSPENDED
                    || jg.state == BG_JOB_STATE_ERROR
                {
                    return;
                }
                jg.state = BG_JOB_STATE_TRANSFERRING;
            }
            transfer_single_file_http(
                &remote,
                &stage_host,
                custom_headers.as_deref(),
                &file_arc,
                job_arc,
            )
            .map_err(|hr| (BG_ERROR_CONTEXT_REMOTE_FILE, hr))
        } else {
            let src_win = if remote.len() > 7
                && remote.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("file://"))
            {
                &remote[7..]
            } else {
                remote.as_str()
            };
            match crate::path::to_host(src_win).and_then(|src_h| std::fs::copy(&src_h, &stage_host).ok()) {
                Some(nbytes) => {
                    let mut jg = job_arc.lock().unwrap_or_else(|e| e.into_inner());
                    jg.progress.BytesTransferred = jg.progress.BytesTransferred.saturating_add(nbytes);
                    Ok(nbytes)
                }
                None => Err((BG_ERROR_CONTEXT_LOCAL_FILE, 0x8007_0002u32 as i32)),
            }
        };

        match result {
            Ok(nbytes) => {
                let cancelled = {
                    let jg = job_arc.lock().unwrap_or_else(|e| e.into_inner());
                    jg.is_done()
                };
                if cancelled {
                    let _ = std::fs::remove_file(&stage_host);
                    return;
                }
                {
                    let mut fg = file_arc.lock().unwrap_or_else(|e| e.into_inner());
                    fg.temp_host_path = Some(stage_host);
                    fg.progress.BytesTotal = nbytes;
                    fg.progress.BytesTransferred = nbytes;
                    fg.progress.Completed = TRUE;
                }
                let (cb_v2, notify_file) = {
                    let mut jg = job_arc.lock().unwrap_or_else(|e| e.into_inner());
                    if jg.is_done() {
                        return;
                    }
                    jg.progress.FilesTransferred += 1;
                    jg.times.ModificationTime = FILETIME::from_u64(crate::types::now_filetime());
                    let want = jg.callback_is_v2
                        && (jg.notify_flags & BG_NOTIFY_DISABLE) == 0
                        && (jg.notify_flags & BG_NOTIFY_FILE_TRANSFERRED) != 0;
                    (if want { jg.callback.clone() } else { None }, want)
                };
                if notify_file {
                    if let Some(cb) = cb_v2 {
                        let f_obj = create_copy_file_obj(Arc::clone(&file_arc));
                        // IBackgroundCopyCallback2::FileTransferred is slot 6.
                        unsafe {
                            let _ = com_call_slot(cb.as_ptr(), 6, job_ptr as u64, f_obj as u64, 0);
                            com_release(f_obj);
                        }
                    }
                }
            }
            Err((ctx, hr)) => {
                let _ = std::fs::remove_file(&stage_host);
                let cb_err = {
                    let mut jg = job_arc.lock().unwrap_or_else(|e| e.into_inner());
                    if jg.is_done() {
                        return;
                    }
                    jg.state = BG_JOB_STATE_ERROR;
                    jg.error_count += 1;
                    jg.error.context = ctx;
                    jg.error.code = hr;
                    jg.error.file = Some(Arc::clone(&file_arc));
                    jg.times.ModificationTime = FILETIME::from_u64(crate::types::now_filetime());
                    if (jg.notify_flags & BG_NOTIFY_DISABLE) == 0
                        && (jg.notify_flags & BG_NOTIFY_JOB_ERROR) != 0
                    {
                        jg.callback.clone()
                    } else {
                        None
                    }
                };
                if let Some(cb) = cb_err {
                    let err_obj = create_copy_error_obj(ctx, hr, Some(Arc::clone(&file_arc)));
                    // IBackgroundCopyCallback::JobError is slot 4.
                    unsafe {
                        let _ = com_call_slot(cb.as_ptr(), 4, job_ptr as u64, err_obj as u64, 0);
                        com_release(err_obj);
                    }
                }
                return;
            }
        }
    }

    // Re-verify state & completion after releasing the lock during transfers/callbacks:
    // a callback or another thread may have called Cancel(), Suspend(), or AddFile().
    let cb_done = {
        let mut jg = job_arc.lock().unwrap_or_else(|e| e.into_inner());
        if jg.is_done() || jg.state == BG_JOB_STATE_SUSPENDED || jg.state == BG_JOB_STATE_ERROR {
            return;
        }
        let mut all_completed = !jg.files.is_empty();
        let mut total_bytes: u64 = 0;
        let mut any_unknown = false;
        for f in &jg.files {
            let fg = f.lock().unwrap_or_else(|e| e.into_inner());
            if fg.progress.Completed == FALSE {
                all_completed = false;
            }
            if fg.progress.BytesTotal == BG_SIZE_UNKNOWN {
                any_unknown = true;
            } else if !any_unknown {
                match total_bytes.checked_add(fg.progress.BytesTotal) {
                    Some(sum) if sum != BG_SIZE_UNKNOWN => total_bytes = sum,
                    _ => any_unknown = true,
                }
            }
        }
        jg.progress.BytesTotal = if any_unknown { BG_SIZE_UNKNOWN } else { total_bytes };
        if !all_completed {
            // New incomplete files were added while unlocked; keep job queued rather than transferred.
            jg.state = BG_JOB_STATE_QUEUED;
            return;
        }
        jg.state = BG_JOB_STATE_TRANSFERRED;
        let now = FILETIME::from_u64(crate::types::now_filetime());
        jg.times.ModificationTime = now;
        jg.times.TransferCompletionTime = now;
        if (jg.notify_flags & BG_NOTIFY_DISABLE) == 0
            && (jg.notify_flags & BG_NOTIFY_JOB_TRANSFERRED) != 0
        {
            jg.callback.clone()
        } else {
            None
        }
    };
    if let Some(cb) = cb_done {
        // IBackgroundCopyCallback::JobTransferred is slot 3.
        unsafe {
            let _ = com_call_slot(cb.as_ptr(), 3, job_ptr as u64, 0, 0);
        }
    }
}

// --- IBackgroundCopyJob methods (slots 3..34) ---

unsafe extern "win64" fn job_add_file_set(
    this: *mut JobComObj,
    count: ULONG,
    file_set: *const BG_FILE_INFO,
) -> HRESULT {
    if this.is_null() || (count > 0 && file_set.is_null()) {
        return E_INVALIDARG;
    }
    let mut parsed = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let info = std::ptr::read_unaligned(file_set.add(i));
        if info.RemoteName.is_null() || info.LocalName.is_null() {
            return E_INVALIDARG;
        }
        let remote = from_wide(info.RemoteName);
        let local = from_wide(info.LocalName);
        if remote.is_empty() || local.is_empty() {
            return E_INVALIDARG;
        }
        parsed.push((remote, local));
    }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_done() {
        return BG_E_INVALID_STATE;
    }
    for (remote, local) in parsed {
        let f = Arc::new(Mutex::new(FileState {
            remote_name: remote,
            local_name: local,
            temp_host_path: None,
            progress: BG_FILE_PROGRESS {
                BytesTotal: BG_SIZE_UNKNOWN,
                BytesTransferred: 0,
                Completed: FALSE,
            },
            ranges: Vec::new(),
        }));
        g.files.push(f);
        g.progress.FilesTotal += 1;
        g.progress.BytesTotal = BG_SIZE_UNKNOWN;
    }
    g.times.ModificationTime = FILETIME::from_u64(crate::types::now_filetime());
    S_OK
}

unsafe extern "win64" fn job_add_file(
    this: *mut JobComObj,
    remote_url: LPCWSTR,
    local_name: LPCWSTR,
) -> HRESULT {
    let info = BG_FILE_INFO {
        RemoteName: remote_url as LPWSTR,
        LocalName: local_name as LPWSTR,
    };
    job_add_file_set(this, 1, &info)
}

unsafe extern "win64" fn job_enum_files(
    this: *mut JobComObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let files = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .files
        .clone();
    std::ptr::write_unaligned(out, create_enum_files(files) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn job_suspend(this: *mut JobComObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_done() {
        return BG_E_INVALID_STATE;
    }
    g.state = BG_JOB_STATE_SUSPENDED;
    g.times.ModificationTime = FILETIME::from_u64(crate::types::now_filetime());
    S_OK
}

unsafe extern "win64" fn job_resume(this: *mut JobComObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let job_arc = Arc::clone(&(*this).state);
    {
        let mut g = job_arc.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_done() {
            return BG_E_INVALID_STATE;
        }
        if g.progress.FilesTransferred == g.progress.FilesTotal {
            return BG_E_EMPTY;
        }
        g.state = BG_JOB_STATE_QUEUED;
        g.error.context = BG_ERROR_CONTEXT_NONE;
        g.error.code = S_OK;
        g.error.file = None;
    }
    execute_job_transfers(this, &job_arc);
    S_OK
}

unsafe extern "win64" fn job_cancel(this: *mut JobComObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (job_id, files) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_done() {
            return BG_E_INVALID_STATE;
        }
        g.state = BG_JOB_STATE_CANCELLED;
        (g.id, g.files.clone())
    };

    let mut hr = S_OK;
    for f in files {
        // BITS stages transfers in `temp_host_path` and never writes `local_name` until
        // `Complete()` (after which `Cancel()` returns BG_E_INVALID_STATE), so Cancel only
        // removes staged temporary files and never deletes pre-existing destination files.
        let tmp = f
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .temp_host_path
            .take();
        if let Some(tp) = tmp {
            if tp.exists() && std::fs::remove_file(&tp).is_err() {
                hr = BG_S_UNABLE_TO_DELETE_FILES;
            }
        }
    }

    global_jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|j| j.lock().unwrap_or_else(|e| e.into_inner()).id != job_id);
    hr
}

unsafe extern "win64" fn job_complete(this: *mut JobComObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (job_id, files) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_done() {
            return BG_E_INVALID_STATE;
        }
        g.state = BG_JOB_STATE_ACKNOWLEDGED;
        (g.id, g.files.clone())
    };

    let mut hr = S_OK;
    for f in files {
        let (completed, tmp, local) = {
            let mut fg = f.lock().unwrap_or_else(|e| e.into_inner());
            (fg.progress.Completed != FALSE, fg.temp_host_path.take(), fg.local_name.clone())
        };
        if completed {
            if let (Some(tp), Some(dst)) = (tmp, crate::path::to_host(&local)) {
                if let Some(parent) = dst.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::rename(&tp, &dst).is_err() {
                    if std::fs::copy(&tp, &dst).is_ok() {
                        let _ = std::fs::remove_file(&tp);
                    } else {
                        hr = BG_S_PARTIAL_COMPLETE;
                    }
                }
            } else {
                hr = BG_S_PARTIAL_COMPLETE;
            }
        } else {
            if let Some(tp) = tmp {
                let _ = std::fs::remove_file(&tp);
            }
            hr = BG_S_PARTIAL_COMPLETE;
        }
    }

    global_jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|j| j.lock().unwrap_or_else(|e| e.into_inner()).id != job_id);
    hr
}

unsafe extern "win64" fn job_get_id(this: *mut JobComObj, id: *mut Guid) -> HRESULT {
    if this.is_null() || id.is_null() {
        return E_INVALIDARG;
    }
    let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(id, g.id);
    S_OK
}

unsafe extern "win64" fn job_get_type(this: *mut JobComObj, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let ty = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).job_type;
    std::ptr::write_unaligned(out, ty);
    S_OK
}

unsafe extern "win64" fn job_get_progress(
    this: *mut JobComObj,
    out: *mut BG_JOB_PROGRESS,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let p = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).progress;
    std::ptr::write_unaligned(out, p);
    S_OK
}

unsafe extern "win64" fn job_get_times(this: *mut JobComObj, out: *mut BG_JOB_TIMES) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let t = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).times;
    std::ptr::write_unaligned(out, t);
    S_OK
}

unsafe extern "win64" fn job_get_state(this: *mut JobComObj, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).state;
    std::ptr::write_unaligned(out, st);
    S_OK
}

unsafe extern "win64" fn job_get_error(
    this: *mut JobComObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let (ctx, code, file) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (g.error.context, g.error.code, g.error.file.clone())
    };
    if ctx == BG_ERROR_CONTEXT_NONE {
        return BG_E_ERROR_INFORMATION_UNAVAILABLE;
    }
    std::ptr::write_unaligned(out, create_copy_error_obj(ctx, code, file) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn job_get_owner(this: *mut JobComObj, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    co_dup_wide("S-1-5-21-0-0-0-1000", out)
}

unsafe extern "win64" fn job_set_display_name(this: *mut JobComObj, name: LPCWSTR) -> HRESULT {
    if this.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    let s = from_wide(name);
    if s.encode_utf16().count() > 256 {
        return BG_E_STRING_TOO_LONG;
    }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_done() {
        return BG_E_INVALID_STATE;
    }
    g.display_name = s;
    S_OK
}

unsafe extern "win64" fn job_get_display_name(this: *mut JobComObj, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .display_name
        .clone();
    co_dup_wide(&s, out)
}

unsafe extern "win64" fn job_set_description(this: *mut JobComObj, desc: LPCWSTR) -> HRESULT {
    if this.is_null() || desc.is_null() {
        return E_INVALIDARG;
    }
    let s = from_wide(desc);
    if s.encode_utf16().count() > 1024 {
        return BG_E_STRING_TOO_LONG;
    }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_done() {
        return BG_E_INVALID_STATE;
    }
    g.description = s;
    S_OK
}

unsafe extern "win64" fn job_get_description(this: *mut JobComObj, out: *mut LPWSTR) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .description
        .clone();
    co_dup_wide(&s, out)
}

unsafe extern "win64" fn job_set_priority(this: *mut JobComObj, prio: u32) -> HRESULT {
    if this.is_null() || prio > 3 {
        return E_INVALIDARG;
    }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_done() {
        return BG_E_INVALID_STATE;
    }
    g.priority = prio;
    S_OK
}

unsafe extern "win64" fn job_get_priority(this: *mut JobComObj, out: *mut u32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let p = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).priority;
    std::ptr::write_unaligned(out, p);
    S_OK
}

unsafe extern "win64" fn job_set_notify_flags(this: *mut JobComObj, flags: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if (flags & !BG_NOTIFY_VALID_MASK) != 0 {
        return E_NOTIMPL;
    }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_done() {
        return BG_E_INVALID_STATE;
    }
    g.notify_flags = flags;
    S_OK
}

unsafe extern "win64" fn job_get_notify_flags(this: *mut JobComObj, out: *mut ULONG) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let f = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .notify_flags;
    std::ptr::write_unaligned(out, f);
    S_OK
}

unsafe extern "win64" fn job_set_notify_interface(
    this: *mut JobComObj,
    callback: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if (*this).state.lock().unwrap_or_else(|e| e.into_inner()).is_done() {
        return BG_E_INVALID_STATE;
    }

    // QueryInterface outside the lock.
    let (new_cb, is_v2) = if callback.is_null() {
        (None, false)
    } else {
        let mut p2: *mut c_void = std::ptr::null_mut();
        if com_call_qi(callback, &IID_IBACKGROUND_COPY_CALLBACK2, &mut p2) >= 0 && !p2.is_null() {
            (ComPtr::from_raw(p2).map(Arc::new), true)
        } else {
            let mut p1: *mut c_void = std::ptr::null_mut();
            let hr = com_call_qi(callback, &IID_IBACKGROUND_COPY_CALLBACK, &mut p1);
            if hr < 0 || p1.is_null() {
                return if hr < 0 { hr } else { E_NOINTERFACE };
            }
            (ComPtr::from_raw(p1).map(Arc::new), false)
        }
    };

    let prev = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.callback_is_v2 = is_v2;
        std::mem::replace(&mut g.callback, new_cb)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn job_get_notify_interface(
    this: *mut JobComObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let cb = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .callback
        .clone();
    if let Some(arc) = cb {
        let p = arc.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(out, p);
    }
    S_OK
}

unsafe extern "win64" fn job_set_min_retry_delay(this: *mut JobComObj, delay: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .min_retry_delay = delay;
    S_OK
}

unsafe extern "win64" fn job_get_min_retry_delay(
    this: *mut JobComObj,
    out: *mut ULONG,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let v = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .min_retry_delay;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn job_set_no_progress_timeout(
    this: *mut JobComObj,
    timeout: ULONG,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .no_progress_timeout = timeout;
    S_OK
}

unsafe extern "win64" fn job_get_no_progress_timeout(
    this: *mut JobComObj,
    out: *mut ULONG,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let v = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .no_progress_timeout;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn job_get_error_count(this: *mut JobComObj, out: *mut ULONG) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let v = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .error_count;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn job_set_proxy_settings(
    this: *mut JobComObj,
    usage: u32,
    proxy_list: LPCWSTR,
    bypass_list: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.proxy_usage = usage;
    g.proxy_list = (!proxy_list.is_null()).then(|| from_wide(proxy_list));
    g.proxy_bypass_list = (!bypass_list.is_null()).then(|| from_wide(bypass_list));
    S_OK
}

unsafe extern "win64" fn job_get_proxy_settings(
    this: *mut JobComObj,
    usage_out: *mut u32,
    proxy_list_out: *mut LPWSTR,
    bypass_list_out: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() || usage_out.is_null() || proxy_list_out.is_null() || bypass_list_out.is_null() {
        return E_INVALIDARG;
    }
    let (usage, plist, blist) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (g.proxy_usage, g.proxy_list.clone(), g.proxy_bypass_list.clone())
    };
    std::ptr::write_unaligned(usage_out, usage);
    write_null_out(proxy_list_out);
    write_null_out(bypass_list_out);
    if let Some(ref s) = plist {
        let hr = co_dup_wide(s, proxy_list_out);
        if hr < 0 {
            return hr;
        }
    }
    if let Some(ref s) = blist {
        let hr = co_dup_wide(s, bypass_list_out);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn job_take_ownership(_this: *mut JobComObj) -> HRESULT {
    S_OK
}

// --- IBackgroundCopyJob2 methods (slots 35..42) ---

unsafe extern "win64" fn job_set_notify_cmd_line(
    this: *mut JobComObj,
    prog: LPCWSTR,
    params: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.notify_prog = (!prog.is_null()).then(|| from_wide(prog));
    g.notify_params = (!params.is_null()).then(|| from_wide(params));
    S_OK
}

unsafe extern "win64" fn job_get_notify_cmd_line(
    this: *mut JobComObj,
    prog_out: *mut LPWSTR,
    params_out: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() || prog_out.is_null() || params_out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(prog_out);
    write_null_out(params_out);
    let (prog, params) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (g.notify_prog.clone(), g.notify_params.clone())
    };
    if let Some(ref p) = prog {
        let hr = co_dup_wide(p, prog_out);
        if hr < 0 {
            return hr;
        }
    }
    if let Some(ref p) = params {
        let hr = co_dup_wide(p, params_out);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn job_get_reply_progress(
    this: *mut JobComObj,
    out: *mut BG_JOB_REPLY_PROGRESS,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, BG_JOB_REPLY_PROGRESS::default());
    S_OK
}

unsafe extern "win64" fn job_get_reply_data(
    _this: *mut JobComObj,
    buf: *mut *mut u8,
    len: *mut u64,
) -> HRESULT {
    write_null_out(buf);
    if !len.is_null() {
        std::ptr::write_unaligned(len, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn job_set_reply_file_name(
    this: *mut JobComObj,
    filename: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reply_file_name = (!filename.is_null()).then(|| from_wide(filename));
    S_OK
}

unsafe extern "win64" fn job_get_reply_file_name(
    this: *mut JobComObj,
    out: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let name = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reply_file_name
        .clone();
    if let Some(ref s) = name {
        co_dup_wide(s, out)
    } else {
        S_OK
    }
}

unsafe extern "win64" fn job_set_credentials(
    this: *mut JobComObj,
    cred_ptr: *const BG_AUTH_CREDENTIALS,
) -> HRESULT {
    if this.is_null() || cred_ptr.is_null() {
        return E_INVALIDARG;
    }
    let cred = std::ptr::read_unaligned(cred_ptr);
    if cred.Target < BG_AUTH_TARGET_SERVER || cred.Target > BG_AUTH_TARGET_PROXY {
        return BG_E_INVALID_AUTH_TARGET;
    }
    if cred.Scheme < BG_AUTH_SCHEME_BASIC || cred.Scheme > BG_AUTH_SCHEME_PASSPORT {
        return BG_E_INVALID_AUTH_SCHEME;
    }
    let user = (!cred.Basic.UserName.is_null()).then(|| from_wide(cred.Basic.UserName));
    let pass = (!cred.Basic.Password.is_null()).then(|| from_wide(cred.Basic.Password));
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let slot = &mut g.creds[(cred.Target - 1) as usize][(cred.Scheme - 1) as usize];
    slot.user = user;
    slot.pass = pass;
    S_OK
}

unsafe extern "win64" fn job_remove_credentials(
    this: *mut JobComObj,
    target: u32,
    scheme: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if target < BG_AUTH_TARGET_SERVER || target > BG_AUTH_TARGET_PROXY {
        return BG_E_INVALID_AUTH_TARGET;
    }
    if scheme < BG_AUTH_SCHEME_BASIC || scheme > BG_AUTH_SCHEME_PASSPORT {
        return BG_E_INVALID_AUTH_SCHEME;
    }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.creds[(target - 1) as usize][(scheme - 1) as usize] = CredPair::default();
    S_OK
}

// --- IBackgroundCopyJob3 methods (slots 43..46) ---

unsafe extern "win64" fn job_replace_remote_prefix(
    this: *mut JobComObj,
    old_prefix: LPCWSTR,
    new_prefix: LPCWSTR,
) -> HRESULT {
    if this.is_null() || old_prefix.is_null() || new_prefix.is_null() {
        return E_INVALIDARG;
    }
    let old_s = from_wide(old_prefix);
    let new_s = from_wide(new_prefix);
    if old_s.is_empty() {
        return E_INVALIDARG;
    }
    let files = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .files
        .clone();
    let mut replaced_any = false;
    for f in files {
        let mut fg = f.lock().unwrap_or_else(|e| e.into_inner());
        if fg.remote_name.len() >= old_s.len()
            && fg
                .remote_name
                .get(..old_s.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(&old_s))
        {
            fg.remote_name = format!("{new_s}{}", &fg.remote_name[old_s.len()..]);
            replaced_any = true;
        }
    }
    if replaced_any { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn job_add_file_with_ranges(
    this: *mut JobComObj,
    remote_url: LPCWSTR,
    local_name: LPCWSTR,
    range_count: DWORD,
    ranges: *const BG_FILE_RANGE,
) -> HRESULT {
    if this.is_null() || remote_url.is_null() || local_name.is_null() {
        return E_INVALIDARG;
    }
    if range_count > 0 && ranges.is_null() {
        return E_INVALIDARG;
    }
    let mut range_vec = Vec::with_capacity(range_count as usize);
    for i in 0..range_count as usize {
        range_vec.push(std::ptr::read_unaligned(ranges.add(i)));
    }
    let remote = from_wide(remote_url);
    let local = from_wide(local_name);
    if remote.is_empty() || local.is_empty() {
        return E_INVALIDARG;
    }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_done() {
        return BG_E_INVALID_STATE;
    }
    g.files.push(Arc::new(Mutex::new(FileState {
        remote_name: remote,
        local_name: local,
        temp_host_path: None,
        progress: BG_FILE_PROGRESS {
            BytesTotal: BG_SIZE_UNKNOWN,
            BytesTransferred: 0,
            Completed: FALSE,
        },
        ranges: range_vec,
    })));
    g.progress.FilesTotal += 1;
    g.progress.BytesTotal = BG_SIZE_UNKNOWN;
    S_OK
}

unsafe extern "win64" fn job_set_file_acl_flags(this: *mut JobComObj, flags: DWORD) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .acl_flags = flags;
    S_OK
}

unsafe extern "win64" fn job_get_file_acl_flags(
    this: *mut JobComObj,
    out: *mut DWORD,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let v = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .acl_flags;
    std::ptr::write_unaligned(out, v);
    S_OK
}

// --- IBackgroundCopyJob4 methods (slots 47..52) ---

unsafe extern "win64" fn job_set_peer_caching_flags(this: *mut JobComObj, flags: DWORD) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .peer_caching_flags = flags;
    S_OK
}

unsafe extern "win64" fn job_get_peer_caching_flags(
    this: *mut JobComObj,
    out: *mut DWORD,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let v = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .peer_caching_flags;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn job_get_owner_integrity_level(
    this: *mut JobComObj,
    out: *mut ULONG,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, 0x2000); // SECURITY_MANDATORY_MEDIUM_RID
    S_OK
}

unsafe extern "win64" fn job_get_owner_elevation_state(
    this: *mut JobComObj,
    out: *mut BOOL,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, FALSE);
    S_OK
}

unsafe extern "win64" fn job_set_max_download_time(
    this: *mut JobComObj,
    timeout: ULONG,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .max_download_time = timeout;
    S_OK
}

unsafe extern "win64" fn job_get_max_download_time(
    this: *mut JobComObj,
    out: *mut ULONG,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let v = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .max_download_time;
    std::ptr::write_unaligned(out, v);
    S_OK
}

fn job_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 53]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            job_qi as *const () as usize,
            job_add_ref as *const () as usize,
            job_release as *const () as usize,
            job_add_file_set as *const () as usize,
            job_add_file as *const () as usize,
            job_enum_files as *const () as usize,
            job_suspend as *const () as usize,
            job_resume as *const () as usize,
            job_cancel as *const () as usize,
            job_complete as *const () as usize,
            job_get_id as *const () as usize,
            job_get_type as *const () as usize,
            job_get_progress as *const () as usize,
            job_get_times as *const () as usize,
            job_get_state as *const () as usize,
            job_get_error as *const () as usize,
            job_get_owner as *const () as usize,
            job_set_display_name as *const () as usize,
            job_get_display_name as *const () as usize,
            job_set_description as *const () as usize,
            job_get_description as *const () as usize,
            job_set_priority as *const () as usize,
            job_get_priority as *const () as usize,
            job_set_notify_flags as *const () as usize,
            job_get_notify_flags as *const () as usize,
            job_set_notify_interface as *const () as usize,
            job_get_notify_interface as *const () as usize,
            job_set_min_retry_delay as *const () as usize,
            job_get_min_retry_delay as *const () as usize,
            job_set_no_progress_timeout as *const () as usize,
            job_get_no_progress_timeout as *const () as usize,
            job_get_error_count as *const () as usize,
            job_set_proxy_settings as *const () as usize,
            job_get_proxy_settings as *const () as usize,
            job_take_ownership as *const () as usize,
            job_set_notify_cmd_line as *const () as usize,
            job_get_notify_cmd_line as *const () as usize,
            job_get_reply_progress as *const () as usize,
            job_get_reply_data as *const () as usize,
            job_set_reply_file_name as *const () as usize,
            job_get_reply_file_name as *const () as usize,
            job_set_credentials as *const () as usize,
            job_remove_credentials as *const () as usize,
            job_replace_remote_prefix as *const () as usize,
            job_add_file_with_ranges as *const () as usize,
            job_set_file_acl_flags as *const () as usize,
            job_get_file_acl_flags as *const () as usize,
            job_set_peer_caching_flags as *const () as usize,
            job_get_peer_caching_flags as *const () as usize,
            job_get_owner_integrity_level as *const () as usize,
            job_get_owner_elevation_state as *const () as usize,
            job_set_max_download_time as *const () as usize,
            job_get_max_download_time as *const () as usize,
        ]
    })
}

// --- IBackgroundCopyJobHttpOptions (11 vtable slots) ---

unsafe extern "win64" fn http_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    job_qi(job_from_http_iface(iface), riid, ppv)
}

unsafe extern "win64" fn http_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    job_add_ref(job_from_http_iface(iface))
}

unsafe extern "win64" fn http_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    job_release(job_from_http_iface(iface))
}

unsafe extern "win64" fn http_set_cert_by_id(
    _iface: *mut c_void,
    _loc: u32,
    _store: LPCWSTR,
    _hash: *const u8,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn http_set_cert_by_name(
    _iface: *mut c_void,
    _loc: u32,
    _store: LPCWSTR,
    _subj: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn http_remove_cert(_iface: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn http_get_cert(
    _iface: *mut c_void,
    _loc: *mut u32,
    _store: *mut LPWSTR,
    _hash: *mut *mut u8,
    _subj: *mut LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn http_set_custom_headers(iface: *mut c_void, headers: LPCWSTR) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let job = job_from_http_iface(iface);
    let val = (!headers.is_null()).then(|| from_wide(headers));
    (*job)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .custom_headers = val;
    S_OK
}

unsafe extern "win64" fn http_get_custom_headers(
    iface: *mut c_void,
    out: *mut LPWSTR,
) -> HRESULT {
    if iface.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let job = job_from_http_iface(iface);
    let hdr = (*job)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .custom_headers
        .clone();
    if let Some(ref s) = hdr {
        co_dup_wide(s, out)
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn http_set_security_flags(iface: *mut c_void, flags: ULONG) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let job = job_from_http_iface(iface);
    (*job)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .security_flags = flags;
    S_OK
}

unsafe extern "win64" fn http_get_security_flags(
    iface: *mut c_void,
    out: *mut ULONG,
) -> HRESULT {
    if iface.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let job = job_from_http_iface(iface);
    let v = (*job)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .security_flags;
    std::ptr::write_unaligned(out, v);
    S_OK
}

fn http_options_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            http_qi as *const () as usize,
            http_add_ref as *const () as usize,
            http_release as *const () as usize,
            http_set_cert_by_id as *const () as usize,
            http_set_cert_by_name as *const () as usize,
            http_remove_cert as *const () as usize,
            http_get_cert as *const () as usize,
            http_set_custom_headers as *const () as usize,
            http_get_custom_headers as *const () as usize,
            http_set_security_flags as *const () as usize,
            http_get_security_flags as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IBackgroundCopyManager (7 vtable slots)
// ---------------------------------------------------------------------------

struct CopyManagerObj;

impl Drop for CopyManagerObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_copy_manager() -> *mut ComObj<CopyManagerObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(copy_manager_vtbl(), CopyManagerObj)
}

unsafe extern "win64" fn mgr_qi(
    this: *mut ComObj<CopyManagerObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IBACKGROUND_COPY_MANAGER])
}

unsafe extern "win64" fn mgr_create_job(
    _this: *mut ComObj<CopyManagerObj>,
    display_name: LPCWSTR,
    job_type: u32,
    p_job_id: *mut Guid,
    pp_job: *mut *mut c_void,
) -> HRESULT {
    if pp_job.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_job);
    if display_name.is_null() || p_job_id.is_null() {
        return E_INVALIDARG;
    }
    let name = from_wide(display_name);
    let id = Guid::from_bytes(crate::misc::new_guid());
    let now = FILETIME::from_u64(crate::types::now_filetime());

    let state = Arc::new(Mutex::new(JobState {
        id,
        display_name: name,
        description: String::new(),
        job_type,
        state: BG_JOB_STATE_SUSPENDED,
        priority: BG_JOB_PRIORITY_NORMAL,
        notify_flags: BG_NOTIFY_JOB_ERROR | BG_NOTIFY_JOB_TRANSFERRED,
        callback: None,
        callback_is_v2: false,
        min_retry_delay: 600,
        no_progress_timeout: 900,
        error_count: 0,
        proxy_usage: BG_JOB_PROXY_USAGE_PRECONFIG,
        proxy_list: None,
        proxy_bypass_list: None,
        notify_prog: None,
        notify_params: None,
        reply_file_name: None,
        acl_flags: 0,
        peer_caching_flags: 0,
        max_download_time: 7 * 24 * 3600,
        custom_headers: None,
        security_flags: 0,
        creds: Default::default(),
        times: BG_JOB_TIMES {
            CreationTime: now,
            ModificationTime: now,
            TransferCompletionTime: FILETIME::default(),
        },
        progress: BG_JOB_PROGRESS::default(),
        files: Vec::new(),
        error: JobErrorInfo {
            context: BG_ERROR_CONTEXT_NONE,
            code: S_OK,
            file: None,
        },
    }));

    global_jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Arc::clone(&state));
    std::ptr::write_unaligned(p_job_id, id);
    std::ptr::write_unaligned(pp_job, create_job_com_obj(state) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn mgr_get_job(
    _this: *mut ComObj<CopyManagerObj>,
    job_id: *const Guid,
    pp_job: *mut *mut c_void,
) -> HRESULT {
    if pp_job.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_job);
    let Some(target) = read_guid(job_id) else {
        return E_INVALIDARG;
    };
    let found = {
        let jobs = global_jobs().lock().unwrap_or_else(|e| e.into_inner());
        jobs.iter()
            .find(|j| j.lock().unwrap_or_else(|e| e.into_inner()).id == target)
            .cloned()
    };
    match found {
        Some(state) => {
            std::ptr::write_unaligned(pp_job, create_job_com_obj(state) as *mut c_void);
            S_OK
        }
        None => BG_E_NOT_FOUND,
    }
}

unsafe extern "win64" fn mgr_enum_jobs(
    _this: *mut ComObj<CopyManagerObj>,
    _flags: DWORD,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_INVALIDARG;
    }
    let snapshot = global_jobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    std::ptr::write_unaligned(pp_enum, create_enum_jobs(snapshot) as *mut c_void);
    S_OK
}

unsafe extern "win64" fn mgr_get_error_description(
    _this: *mut ComObj<CopyManagerObj>,
    hr: HRESULT,
    _lang_id: DWORD,
    out: *mut LPWSTR,
) -> HRESULT {
    co_dup_wide(bits_error_message(hr), out)
}

fn copy_manager_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mgr_qi as *const () as usize,
            com_add_ref::<CopyManagerObj> as *const () as usize,
            com_release::<CopyManagerObj> as *const () as usize,
            mgr_create_job as *const () as usize,
            mgr_get_job as *const () as usize,
            mgr_enum_jobs as *const () as usize,
            mgr_get_error_description as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports (qmgr.spec + COM factory)
// ---------------------------------------------------------------------------

struct BitsClassFactory;

impl Drop for BitsClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn bcf_qi(
    this: *mut ComObj<BitsClassFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn bcf_create_instance(
    _this: *mut ComObj<BitsClassFactory>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let mgr = create_copy_manager();
    let hr = mgr_qi(mgr, riid, ppv);
    com_release(mgr);
    hr
}

unsafe extern "win64" fn bcf_lock_server(
    _this: *mut ComObj<BitsClassFactory>,
    lock: BOOL,
) -> HRESULT {
    if lock != FALSE {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn bits_cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            bcf_qi as *const () as usize,
            com_add_ref::<BitsClassFactory> as *const () as usize,
            com_release::<BitsClassFactory> as *const () as usize,
            bcf_create_instance as *const () as usize,
            bcf_lock_server as *const () as usize,
        ]
    })
}

fn is_bits_clsid(clsid: Guid) -> bool {
    clsid == CLSID_BACKGROUND_COPY_MANAGER
        || clsid == CLSID_BACKGROUND_COPY_MANAGER1_5
        || clsid == CLSID_BACKGROUND_COPY_MANAGER2_0
        || clsid == CLSID_BACKGROUND_COPY_MANAGER2_5
        || clsid == CLSID_BACKGROUND_COPY_MANAGER3_0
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
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if !is_bits_clsid(clsid) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(bits_cf_vtbl(), BitsClassFactory);
    let hr = bcf_qi(cf, riid, ppv);
    com_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn ServiceMain(_argc: DWORD, _argv: *mut LPWSTR) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};
    use crate::misc::ole32::CoTaskMemFree;

    #[test]
    fn bits_manager_job_transfer_enum_and_http_options() {
        let host = std::env::temp_dir().join(format!("qmgr_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&host);
        std::fs::create_dir_all(&host).unwrap();
        std::fs::write(host.join("src.bin"), b"bits-transfer-payload").unwrap();
        let win_dir = format!("T:\\qmgr_{}", std::process::id());
        crate::path::add_mount(&win_dir, &host);

        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_BACKGROUND_COPY_MANAGER3_0, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IBACKGROUND_COPY_MANAGER as *const Guid as u64,
                    &mut mgr as *mut _ as u64
                ),
                S_OK
            );
            com_call_release(cf);

            let job_name = to_wide_z("TestDownloadJob");
            let mut job_id = Guid::ZERO;
            let mut job: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot_raw(
                mgr,
                3, // CreateJob
                &[
                    job_name.as_ptr() as u64,
                    BG_JOB_TYPE_DOWNLOAD as u64,
                    &mut job_id as *mut Guid as u64,
                    &mut job as *mut _ as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert!(!job.is_null());

            // GetJob round-trip.
            let mut job2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mgr, 4, &job_id as *const Guid as u64, &mut job2 as *mut _ as u64, 0),
                S_OK
            );
            com_call_release(job2);

            // Resume empty job -> BG_E_EMPTY.
            assert_eq!(com_call_slot(job, 7, 0, 0, 0), BG_E_EMPTY);

            // AddFile (local file -> local destination).
            let src_w = to_wide_z(&format!("{win_dir}\\src.bin"));
            let dst_w = to_wide_z(&format!("{win_dir}\\dst.bin"));
            assert_eq!(
                com_call_slot(job, 4, src_w.as_ptr() as u64, dst_w.as_ptr() as u64, 0),
                S_OK
            );

            // EnumFiles check.
            let mut ef: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(job, 5, &mut ef as *mut _ as u64, 0, 0), S_OK);
            let mut fcount = 0u32;
            assert_eq!(com_call_slot(ef, 7, &mut fcount as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(fcount, 1);
            let mut f_iface: *mut c_void = std::ptr::null_mut();
            let mut fetched = 0u32;
            assert_eq!(
                com_call_slot(ef, 3, 1, &mut f_iface as *mut _ as u64, &mut fetched as *mut _ as u64),
                S_OK
            );
            assert_eq!(fetched, 1);
            let mut rname: LPWSTR = std::ptr::null_mut();
            assert_eq!(com_call_slot(f_iface, 3, &mut rname as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(rname), format!("{win_dir}\\src.bin"));
            CoTaskMemFree(rname as *mut c_void);
            com_call_release(f_iface);
            com_call_release(ef);

            // Dual-interface QI to IBackgroundCopyJobHttpOptions + canonical IUnknown identity.
            let mut http_opts: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(job, &IID_IBACKGROUND_COPY_JOB_HTTP_OPTIONS, &mut http_opts), S_OK);
            assert_ne!(http_opts, job);
            let mut unk_from_http: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(http_opts, &IID_IUnknown, &mut unk_from_http), S_OK);
            assert_eq!(unk_from_http, job);
            com_call_release(unk_from_http);

            let hdr = to_wide_z("X-Test: 1");
            assert_eq!(com_call_slot(http_opts, 7, hdr.as_ptr() as u64, 0, 0), S_OK);
            let mut got_hdr: LPWSTR = std::ptr::null_mut();
            assert_eq!(com_call_slot(http_opts, 8, &mut got_hdr as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(got_hdr), "X-Test: 1");
            CoTaskMemFree(got_hdr as *mut c_void);
            com_call_release(http_opts);

            // Resume -> transfers local file -> TRANSFERRED -> Complete -> dst.bin exists!
            assert_eq!(com_call_slot(job, 7, 0, 0, 0), S_OK);
            let mut st = 99u32;
            assert_eq!(com_call_slot(job, 14, &mut st as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(st, BG_JOB_STATE_TRANSFERRED);

            assert_eq!(com_call_slot(job, 9, 0, 0, 0), S_OK); // Complete
            assert_eq!(std::fs::read(host.join("dst.bin")).unwrap(), b"bits-transfer-payload");
            assert_eq!(com_call_slot(job, 14, &mut st as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(st, BG_JOB_STATE_ACKNOWLEDGED);

            // Job removed from manager after Complete.
            let mut missing: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mgr, 4, &job_id as *const Guid as u64, &mut missing as *mut _ as u64, 0),
                BG_E_NOT_FOUND
            );

            com_call_release(job);
            com_call_release(mgr);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
        let _ = std::fs::remove_dir_all(&host);
    }

    #[test]
    fn bits_enum_jobs_error_object_and_cancel() {
        let host = std::env::temp_dir().join(format!("qmgr_err_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&host);
        std::fs::create_dir_all(&host).unwrap();
        let win_dir = format!("T:\\qmgr_err_{}", std::process::id());
        crate::path::add_mount(&win_dir, &host);

        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_BACKGROUND_COPY_MANAGER, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IBACKGROUND_COPY_MANAGER as *const Guid as u64,
                    &mut mgr as *mut _ as u64
                ),
                S_OK
            );
            com_call_release(cf);

            let job_name = to_wide_z("FailingJob");
            let mut job_id = Guid::ZERO;
            let mut job: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot_raw(
                mgr,
                3, // CreateJob
                &[
                    job_name.as_ptr() as u64,
                    BG_JOB_TYPE_DOWNLOAD as u64,
                    &mut job_id as *mut Guid as u64,
                    &mut job as *mut _ as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);

            // EnumJobs sees our job.
            let mut ej: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(mgr, 5, 0, &mut ej as *mut _ as u64, 0), S_OK);
            let mut count = 0u32;
            assert_eq!(com_call_slot(ej, 7, &mut count as *mut _ as u64, 0, 0), S_OK);
            assert!(count >= 1);
            com_call_release(ej);

            // Add nonexistent source file and Resume -> BG_JOB_STATE_ERROR + IBackgroundCopyError!
            let missing_src = to_wide_z(&format!("{win_dir}\\does_not_exist.bin"));
            let dst_w = to_wide_z(&format!("{win_dir}\\never_created.bin"));
            assert_eq!(
                com_call_slot(job, 4, missing_src.as_ptr() as u64, dst_w.as_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(job, 7, 0, 0, 0), S_OK);

            let mut st = 0u32;
            assert_eq!(com_call_slot(job, 14, &mut st as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(st, BG_JOB_STATE_ERROR);

            let mut err_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(job, 15, &mut err_obj as *mut _ as u64, 0, 0), S_OK);
            assert!(!err_obj.is_null());
            let mut err_ctx = 0u32;
            let mut err_hr: HRESULT = S_OK;
            assert_eq!(
                com_call_slot(
                    err_obj,
                    3, // GetError
                    &mut err_ctx as *mut _ as u64,
                    &mut err_hr as *mut _ as u64,
                    0
                ),
                S_OK
            );
            assert!(err_hr < 0);
            com_call_release(err_obj);

            // Pre-existing destination file must NOT be destroyed by Cancel().
            std::fs::write(host.join("never_created.bin"), b"pre-existing-data").unwrap();

            // Cancel removes job from manager, sets state to CANCELLED, and preserves local_name.
            assert_eq!(com_call_slot(job, 8, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(job, 14, &mut st as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(st, BG_JOB_STATE_CANCELLED);
            assert_eq!(
                std::fs::read(host.join("never_created.bin")).unwrap(),
                b"pre-existing-data"
            );

            com_call_release(job);
            com_call_release(mgr);
        }
        let _ = std::fs::remove_dir_all(&host);
    }

    #[derive(Clone, Copy)]
    enum CbAction {
        AddFile,
        Suspend,
        Cancel,
    }

    struct MutatingCallback {
        action: CbAction,
        extra_src: Vec<u16>,
        extra_dst: Vec<u16>,
        job_transferred_calls: AtomicU32,
        file_transferred_calls: AtomicU32,
    }

    unsafe extern "win64" fn mcb_qi(
        this: *mut ComObj<MutatingCallback>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(
            this,
            riid,
            ppv,
            &[IID_IBACKGROUND_COPY_CALLBACK, IID_IBACKGROUND_COPY_CALLBACK2],
        )
    }

    unsafe extern "win64" fn mcb_job_transferred(
        this: *mut ComObj<MutatingCallback>,
        _job: *mut c_void,
    ) -> HRESULT {
        ComObj::inner(this)
            .job_transferred_calls
            .fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn mcb_job_error(
        _this: *mut ComObj<MutatingCallback>,
        _job: *mut c_void,
        _err: *mut c_void,
    ) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn mcb_job_modification(
        _this: *mut ComObj<MutatingCallback>,
        _job: *mut c_void,
        _reserved: DWORD,
    ) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn mcb_file_transferred(
        this: *mut ComObj<MutatingCallback>,
        job: *mut c_void,
        _file: *mut c_void,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.file_transferred_calls.fetch_add(1, Ordering::Relaxed);
        match inner.action {
            CbAction::AddFile => {
                // Slot 4 = AddFile (adds an incomplete file with BytesTotal == BG_SIZE_UNKNOWN).
                let _ = com_call_slot(
                    job,
                    4,
                    inner.extra_src.as_ptr() as u64,
                    inner.extra_dst.as_ptr() as u64,
                    0,
                );
            }
            CbAction::Suspend => {
                // Slot 6 = Suspend.
                let _ = com_call_slot(job, 6, 0, 0, 0);
            }
            CbAction::Cancel => {
                // Slot 8 = Cancel.
                let _ = com_call_slot(job, 8, 0, 0, 0);
            }
        }
        S_OK
    }

    fn mutating_cb_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mcb_qi as *const () as usize,
                com_add_ref::<MutatingCallback> as *const () as usize,
                com_release::<MutatingCallback> as *const () as usize,
                mcb_job_transferred as *const () as usize,
                mcb_job_error as *const () as usize,
                mcb_job_modification as *const () as usize,
                mcb_file_transferred as *const () as usize,
            ]
        })
    }

    #[test]
    fn bits_callback_add_file_suspend_and_cancel_preserve_state() {
        let host = std::env::temp_dir().join(format!("qmgr_cb_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&host);
        std::fs::create_dir_all(&host).unwrap();
        std::fs::write(host.join("f1.bin"), b"first-file").unwrap();
        std::fs::write(host.join("f2.bin"), b"second-file").unwrap();
        let win_dir = format!("T:\\qmgr_cb_{}", std::process::id());
        crate::path::add_mount(&win_dir, &host);

        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_BACKGROUND_COPY_MANAGER3_0, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut mgr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    &IID_IBACKGROUND_COPY_MANAGER as *const Guid as u64,
                    &mut mgr as *mut _ as u64
                ),
                S_OK
            );
            com_call_release(cf);

            for (idx, action) in [CbAction::AddFile, CbAction::Suspend, CbAction::Cancel]
                .into_iter()
                .enumerate()
            {
                let name = to_wide_z(&format!("CbJob{idx}"));
                let mut job_id = Guid::ZERO;
                let mut job: *mut c_void = std::ptr::null_mut();
                let hr = com_call_slot_raw(
                    mgr,
                    3,
                    &[
                        name.as_ptr() as u64,
                        BG_JOB_TYPE_DOWNLOAD as u64,
                        &mut job_id as *mut Guid as u64,
                        &mut job as *mut _ as u64,
                    ],
                )
                .unwrap() as HRESULT;
                assert_eq!(hr, S_OK);

                let src1 = to_wide_z(&format!("{win_dir}\\f1.bin"));
                let dst1 = to_wide_z(&format!("{win_dir}\\out_{idx}_1.bin"));
                let src2 = to_wide_z(&format!("{win_dir}\\f2.bin"));
                let dst2 = to_wide_z(&format!("{win_dir}\\out_{idx}_2.bin"));
                if matches!(action, CbAction::Cancel) {
                    std::fs::write(host.join(format!("out_{idx}_1.bin")), b"keep-me").unwrap();
                }

                assert_eq!(
                    com_call_slot(job, 4, src1.as_ptr() as u64, dst1.as_ptr() as u64, 0),
                    S_OK
                );
                let cb = ComObj::new(
                    mutating_cb_vtbl(),
                    MutatingCallback {
                        action,
                        extra_src: src2,
                        extra_dst: dst2,
                        job_transferred_calls: AtomicU32::new(0),
                        file_transferred_calls: AtomicU32::new(0),
                    },
                );
                // Slot 25 = SetNotifyInterface, Slot 23 = SetNotifyFlags
                assert_eq!(com_call_slot(job, 25, cb as u64, 0, 0), S_OK);
                assert_eq!(
                    com_call_slot(
                        job,
                        23,
                        (BG_NOTIFY_JOB_TRANSFERRED | BG_NOTIFY_FILE_TRANSFERRED) as u64,
                        0,
                        0,
                    ),
                    S_OK
                );

                // Resume triggers transfer + FileTransferred callback.
                assert_eq!(com_call_slot(job, 7, 0, 0, 0), S_OK);
                assert_eq!(
                    ComObj::inner(cb).file_transferred_calls.load(Ordering::Relaxed),
                    1
                );
                assert_eq!(
                    ComObj::inner(cb).job_transferred_calls.load(Ordering::Relaxed),
                    0
                );

                let mut st = 99u32;
                assert_eq!(com_call_slot(job, 14, &mut st as *mut _ as u64, 0, 0), S_OK);
                match action {
                    CbAction::AddFile => {
                        // Must NOT panic on BG_SIZE_UNKNOWN sum, and must NOT mark TRANSFERRED.
                        assert_ne!(st, BG_JOB_STATE_TRANSFERRED);
                        let mut prog = BG_JOB_PROGRESS::default();
                        assert_eq!(
                            com_call_slot(job, 12, &mut prog as *mut _ as u64, 0, 0),
                            S_OK
                        );
                        assert_eq!(prog.BytesTotal, BG_SIZE_UNKNOWN);
                        assert_eq!(prog.FilesTotal, 2);
                        assert_eq!(prog.FilesTransferred, 1);
                        let _ = com_call_slot(job, 8, 0, 0, 0); // cleanup
                    }
                    CbAction::Suspend => {
                        assert_eq!(st, BG_JOB_STATE_SUSPENDED);
                        let _ = com_call_slot(job, 8, 0, 0, 0); // cleanup
                    }
                    CbAction::Cancel => {
                        assert_eq!(st, BG_JOB_STATE_CANCELLED);
                        assert_eq!(
                            std::fs::read(host.join(format!("out_{idx}_1.bin"))).unwrap(),
                            b"keep-me"
                        );
                    }
                }

                // Clear callback before releasing so refcounts reach 0 cleanly.
                let _ = com_call_slot(job, 25, 0, 0, 0);
                com_release(cb);
                com_call_release(job);
            }

            com_call_release(mgr);
        }
        let _ = std::fs::remove_dir_all(&host);
    }

    #[test]
    fn exports_present_in_qmgr_table() {
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "ServiceMain",
        ] {
            assert!(
                crate::lookup("qmgr.dll", sym).is_some(),
                "missing export qmgr.dll!{sym}"
            );
        }
    }
}
