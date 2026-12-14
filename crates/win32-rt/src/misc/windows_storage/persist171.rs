//! Verified `windows.storage.dll` RecentDocs task, destination-item binding,
//! and test-hook exports:
//! - `CTaskAddDoc_Create` (Win11 `#140`, RVA `0x2e92b0`)
//! - `STORAGE_MakeDestinationItem` (Win11 `#553`, RVA `0x51ea80` -> `0x1800b4a70`)
//! - `#2001` `TestHook_CShellItem_GetProperty` (RVA `0x2aaef0`)
//! - `#2005` `TestHook_QueryFeatureState` (RVA `0x301380`)
//! - `#2008` `TestHook_IsDeferredPrecreateAllowed` (RVA `0x4b9ca0`)
//!
//! # Static ABI & behavior evidence (retail x64 `windows.storage.dll` + `Windows.Storage.pdb`)
//! - `CTaskAddDoc_Create(HANDLE hShared, DWORD dwProcId, IRunnableTask **ppTask) -> HRESULT`:
//!   Zeroes `*ppTask`, returns `E_FAIL` (`0x80004005`) when `hShared == NULL`, and otherwise
//!   returns a `CTaskAddDoc` (`CRunnableTask`) COM object implementing `IUnknown`,
//!   `IRunnableTask` (`85788d00-6807-11d0-b810-00c04fd706ec`), `IServiceProvider`,
//!   `IQueryContinue`, `IObjectWithCancelEvent`, and `ITestRunnableTask` (exact QITAB at
//!   `0x180650040`). `Run()` / `TestTask()` locks the 60-byte (`0x3c`) `SHAllocShared`
//!   RecentDocs packet produced by `STORAGE_AddItemToRecentDocs`, unlocks and frees it via
//!   `SHUnlockShared` + `SHFreeShared`, soft-registers the process in HKCU
//!   `FileExts\<ext>\OpenWithList` when applicable, and dispatches into the real guest
//!   `shell32::SHAddToRecentDocs` backend.
//! - `STORAGE_MakeDestinationItem(IShellItem*, IApplicationResolver*, LPCWSTR, DWORD, LPCWSTR,
//!   DWORD, LPWSTR*) -> HRESULT`:
//!   Fast-paths `"Microsoft.Windows.Explorer"` and `"Microsoft.Windows.Explorer_RecentFiles"`
//!   to `S_OK`, resolves AppID via `IApplicationResolver::GetAppIDForProcess` (slot 6) or
//!   `DetermineFolderDestinationParentAppID` (for folders), binds file items via
//!   `BHID_EnumAssocHandlersAll` -> `IEnumAssocHandlers` -> `IObjectWithAppUserModelID` /
//!   `IAssocHandler` / `IObjectWithProgID` -> `CreateBindCtx` + `SHBindCtxPropertyBag`
//!   (`"ExplicitProgid"` / `"ExplicitAssociationApp"` -> `IShellItem2::Update` ->
//!   `"ExplicitAssociationSuccessful"`), and enforces `SFGAO_CANLINK`/`SFGAO_NONENUMERATED`
//!   plus `BHID_AssociationArray` `FTA_NoRecentDocs`.
//! - `#2001` `TestHook_CShellItem_GetProperty(IShellItem2*, const PROPERTYKEY*, PROPVARIANT*)`:
//!   Zeroes `*ppropvar`, calls `IShellItem2::GetPropertyStoreForKeys(pkey, 1, 0x60,
//!   &IID_IPropertyStore, &ps)`, then `ps->GetValue(pkey, ppropvar)`.
//! - `#2005` `TestHook_QueryFeatureState(UINT featureId, DWORD *outState) -> BOOL`:
//!   Writes `*outState = 1`; for `0x6698a6` and `0x639bc8`, queries `IsWow64Process2` and
//!   writes `2` when the native machine is `0x014c` or `0x8664`, returning `TRUE` (`FALSE`
//!   otherwise).
//! - `#2008` `TestHook_IsDeferredPrecreateAllowed() -> u8`:
//!   Reads `HKCU`/`HKLM` `Software\Microsoft\Windows\CurrentVersion\Explorer\KnownFolderSettings`
//!   value `AllowDeferredPrecreate` (default `FALSE`) via `SHRegGetBoolUSValueW`.
//!
//! # Verified omissions (blocked — no usable guest-local backend without inventing state)
//! - `STORAGE_ClearDestinationsForAllApps` (`#540`, `0x180517588`): requires `CAutoDestListParser`
//!   (OLE Structured Storage `.automaticDestinations-ms` `DestList`/`PropertyStore` format) and
//!   `CDestinationList` (`.customDestinations-ms` binary parser/writer), neither implemented.
//! - `#2000` (`TestHook_COperationStatusBroker_Confirm`, `0x180285550`), `#2006`
//!   (`TestHook_OverrideFlushDelay`, `0x180324ad0`), `#2007` (`TestHook_CResultArray_AddResult`,
//!   `0x180317d50`): private C++ object internals (`COperationStatusBroker`, `CResultSetManager`,
//!   `CResultArray`).
//! - `#2002` (`TestHook_IsProcessFileExplorer`, `0x180062080`): `GetPackageFamilyName` always
//!   returns `APPMODEL_ERROR_NO_PACKAGE` (no MSIX identity store -> constant false).
//! - `#2003` (`TestHook_RetrieveProperties`, `0x1800c0180`) & `#2004` (`TestHook_StoreProperties`,
//!   `0x180376a70`): jump to `cldapi!CfRetrieveProperties` / `CfStoreProperties` (`E_NOTIMPL`).
//! - `#2009` (`TestHook_ShouldUseAltProgId`, `0x180297290`): queries Windows Software Licensing
//!   policy `"AppDefaults-UseAlternateProgIds"` (`SL_E_RIGHT_NOT_GRANTED`).

use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegQueryValueExW, RegSetValueExW};
use crate::com::{
    com_call_qi, com_call_slot, com_call_slot_raw, guid, read_guid, register_vtable_once,
    write_null_out, ComPtr, Guid, IID_IShellItem2, IID_IUnknown,
};
use crate::crash::safe_read;
use crate::handles::{self, KObject};
use crate::kernel32::file::mapping_size;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::process::{GetCurrentProcess, GetCurrentProcessId, IsWow64Process2};
use crate::kernel32::threads::{CloseHandle, CreateEventW, DuplicateHandle, ResetEvent, SetEvent};
use crate::misc::combase::interface::method as validate_com_slot;
use crate::misc::ole32::{
    CoCreateInstance, CoTaskMemAlloc, CoTaskMemFree, CreateBindCtx, PropVariantClear,
};
use crate::misc::oleaut32::{SysAllocString, VariantClear};
use crate::misc::propsys::PSCreateMemoryPropertyStore;
use crate::misc::shell32::{SHAddToRecentDocs, SHRestricted};
use crate::misc::shlwapi::{
    SHFreeShared, SHGetSizeShared, SHLockSharedEx, SHRegGetBoolUSValueW, SHUnlockShared,
};
use crate::strings::to_wide_z;
use crate::types::*;
use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const KEY_READ_WRITE: u32 = 0x0002_001F;
const REG_SZ: u32 = 1;
const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;
const CLSCTX_INPROC_AND_LOCAL: u32 = 0x3;

const PACKET_HEADER_SIZE: usize = 0x3c;
const HIDDEN_SHARED_HEADER_SIZE: usize = std::mem::size_of::<u32>();
const MAX_RECENT_WCHARS: usize = 0x0824;
const MAX_PIDL_BYTES: usize = 0x0010_0000;
const MAX_PACKET_BYTES: usize = 0x0012_0000;
const MAX_ASSOC_HANDLERS: usize = 256;
const MAX_OPENWITH_SLOTS: usize = 10;
const MAX_LIVE_TASKS: usize = 4096;
const TASK_IFACE_COUNT: usize = 5;

const SHARD_PATHW: u32 = 3;
const REST_NORECENTDOCSHISTORY: u32 = 0x4000_0002;

const IRTIR_TASK_NOT_RUNNING: u32 = 0;
const IRTIR_TASK_RUNNING: u32 = 1;
const IRTIR_TASK_SUSPENDED: u32 = 2;
const IRTIR_TASK_FINISHED: u32 = 4;

const SFGAO_CANLINK: u32 = 0x0000_0004;
const SFGAO_NONENUMERATED: u32 = 0x0010_0000;
const SFGAO_STREAM: u32 = 0x0040_0000;
const SFGAO_FOLDER: u32 = 0x2000_0000;

const GPS_OPENSLOWITEM_AND_DELAYCREATION: u64 = 0x60;
const ASSOCDATA_EDITFLAGS: u64 = 5;
const FTA_NO_RECENT_DOCS: u32 = 0x0010_0000;

const DESTS_E_NO_MATCHING_ASSOC_HANDLER: HRESULT = 0x8004_0F03u32 as i32;
const DESTS_E_NORECDOCS: HRESULT = 0x8004_0F04u32 as i32;

const FEATURE_POWERSHELL_REPLACE_CMD_A: u32 = 0x0066_98a6;
const FEATURE_POWERSHELL_REPLACE_CMD_B: u32 = 0x0063_9bc8;
const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;

const IID_IRUNNABLE_TASK: Guid = guid("85788d00-6807-11d0-b810-00c04fd706ec");
const IID_ISERVICE_PROVIDER: Guid = guid("6d5140c1-7436-11ce-8034-00aa006009fa");
const IID_IQUERY_CONTINUE: Guid = guid("7307055c-b24a-486b-9f25-163e597a28a9");
const IID_IOBJECT_WITH_CANCEL_EVENT: Guid = guid("f279b885-0ae9-4b85-ac06-ddecf9408941");
const IID_ITEST_RUNNABLE_TASK: Guid = guid("acba1158-6622-4ef0-9b2e-9962ff72da8c");

const IID_IPROPERTY_STORE: Guid = guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
const IID_IPROPERTY_BAG: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
const IID_IENUM_ASSOC_HANDLERS: Guid = guid("973810ae-9599-4b88-9e4d-6ee98c9552da");
const IID_IOBJECT_WITH_APP_USER_MODEL_ID: Guid = guid("36db0196-9665-46d1-9ba7-d3709eecf9ed");
const IID_IOBJECT_WITH_PROG_ID: Guid = guid("71e806fb-8dee-46fc-bf8c-7748a8a1ae13");
const IID_IQUERY_ASSOCIATIONS: Guid = guid("c46ca590-3c3f-11d2-bee6-0000f805ca57");
const IID_IAPPLICATION_RESOLVER: Guid = guid("de25675a-72de-44b4-9373-05170450c140");
const CLSID_START_MENU_CACHE_AND_APP_RESOLVER: Guid =
    guid("660b90c8-73a9-4b58-8cae-355b7f55341b");

const BHID_ENUM_ASSOC_HANDLERS: Guid = guid("b8ab0b9c-c2ec-4f7a-918d-314900e6280a");
const BHID_ENUM_ASSOC_HANDLERS_ALL: Guid = guid("a4f44537-5d1c-466b-a74a-62937c38fa0c");
const BHID_ASSOCIATION_ARRAY: Guid = guid("bea9ef17-82f1-4f60-9284-4f8db75c3be9");

const EXPLORER_APP_ID: &str = "Microsoft.Windows.Explorer";
const EXPLORER_RECENT_APP_ID: &str = "Microsoft.Windows.Explorer_RecentFiles";
const KNOWN_FOLDER_SETTINGS_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\KnownFolderSettings";
const ALLOW_DEFERRED_PRECREATE_VALUE: &str = "AllowDeferredPrecreate";

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct PropertyKey {
    pub fmtid: Guid,
    pub pid: u32,
}

const _: () = assert!(std::mem::size_of::<PropertyKey>() == 20);

#[inline]
fn readable_span(ptr: *const u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, false).is_none()
}

#[inline]
fn writable_span(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, true).is_none()
}

#[inline]
fn readable<T>(ptr: *const T) -> bool {
    readable_span(ptr.cast::<u8>(), std::mem::size_of::<T>())
}

#[inline]
fn writable<T>(ptr: *mut T) -> bool {
    writable_span(ptr.cast::<u8>(), std::mem::size_of::<T>())
}

unsafe fn read_wide_string_checked(ptr: LPCWSTR, max_units: usize) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, max_units).map_err(|_| E_POINTER)?;
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    Ok(String::from_utf16_lossy(&units))
}

unsafe fn read_optional_wide_string(
    ptr: LPCWSTR,
    max_units: usize,
) -> Result<Option<String>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    read_wide_string_checked(ptr, max_units).map(Some)
}

unsafe fn alloc_cotask_wide(text: &str) -> Result<LPWSTR, HRESULT> {
    let units = to_wide_z(text);
    let byte_len = units.len().checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    let mem = CoTaskMemAlloc(byte_len).cast::<u16>();
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (idx, &u) in units.iter().enumerate() {
        mem.add(idx).write_unaligned(u);
    }
    Ok(mem)
}

struct CoTaskStrGuard(LPWSTR);

impl Drop for CoTaskStrGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(self.0.cast()) };
        }
    }
}

struct VariantGuard([u8; 24]);

impl VariantGuard {
    fn zeroed() -> Self {
        Self([0u8; 24])
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    fn set_vt(&mut self, vt: u16) {
        self.0[0..2].copy_from_slice(&vt.to_le_bytes());
    }

    fn vt(&self) -> u16 {
        u16::from_le_bytes([self.0[0], self.0[1]])
    }

    fn set_ptr(&mut self, p: *mut c_void) {
        unsafe {
            self.0.as_mut_ptr().add(8).cast::<*mut c_void>().write_unaligned(p);
        }
    }

    fn bool_val(&self) -> i16 {
        i16::from_le_bytes([self.0[8], self.0[9]])
    }
}

impl Drop for VariantGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(self.0.as_mut_ptr());
        }
    }
}

unsafe fn retain_checked(raw: *mut c_void, slots: &[usize]) -> Result<ComPtr, HRESULT> {
    if raw.is_null() {
        return Err(E_INVALIDARG);
    }
    validate_com_slot(raw, 1)?;
    validate_com_slot(raw, 2)?;
    for &slot in slots {
        validate_com_slot(raw, slot)?;
    }
    ComPtr::retain(raw).ok_or(E_INVALIDARG)
}

unsafe fn adopt_checked(raw: *mut c_void, slots: &[usize]) -> Result<ComPtr, HRESULT> {
    if raw.is_null() {
        return Err(E_FAIL);
    }
    validate_com_slot(raw, 2)?;
    let owned = ComPtr::from_raw(raw).ok_or(E_FAIL)?;
    for &slot in slots {
        validate_com_slot(owned.as_ptr(), slot)?;
    }
    Ok(owned)
}

unsafe fn query_checked(obj: &ComPtr, iid: &Guid, slots: &[usize]) -> Result<ComPtr, HRESULT> {
    validate_com_slot(obj.as_ptr(), 0)?;
    let mut raw: *mut c_void = null_mut();
    let hr = com_call_qi(obj.as_ptr(), iid, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    if raw.is_null() {
        return Err(E_NOINTERFACE);
    }
    adopt_checked(raw, slots)
}

fn leaf_filename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn is_valid_extension_token(ext: &str) -> bool {
    if !ext.starts_with('.') || ext.len() < 2 || ext.len() > 32 {
        return false;
    }
    if !ext[1..]
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return false;
    }
    !matches!(
        ext.to_ascii_lowercase().as_str(),
        ".exe" | ".dll" | ".lnk" | ".url" | ".com" | ".bat" | ".cmd" | ".scr" | ".pif"
    )
}

fn has_path_traversal_or_control(path: &str) -> bool {
    path.is_empty()
        || path.chars().any(char::is_control)
        || path.split(['\\', '/']).any(|seg| seg == "..")
}

fn safe_extension(path: &str) -> Option<String> {
    if has_path_traversal_or_control(path) {
        return None;
    }
    let leaf = leaf_filename(path);
    if leaf.is_empty()
        || leaf.contains("..")
        || leaf.chars().any(|c| {
            c.is_control()
                || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return None;
    }
    let dot = leaf.rfind('.')?;
    if dot == 0 {
        return None;
    }
    let ext = &leaf[dot..];
    if !is_valid_extension_token(ext) {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

// ---------------------------------------------------------------------------
// 1. CTaskAddDoc_Create (`windows.storage.dll` Win11 #140, RVA 0x2e92b0)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum TaskFace {
    Runnable = 0,
    ServiceProvider = 1,
    QueryContinue = 2,
    CancelEvent = 3,
    TestTask = 4,
}

impl TaskFace {
    #[inline]
    fn offset(self) -> usize {
        (self as usize) * std::mem::size_of::<usize>()
    }

    fn vtbl(self) -> *const usize {
        match self {
            Self::Runnable => task_runnable_vtbl(),
            Self::ServiceProvider => task_sp_vtbl(),
            Self::QueryContinue => task_qc_vtbl(),
            Self::CancelEvent => task_cancel_vtbl(),
            Self::TestTask => task_test_vtbl(),
        }
    }
}

/// Private state for `CTaskAddDoc`. Kept completely separate from the guest-visible
/// public vtable block (`vtbls`), and pinned via `Arc` in `LIVE_TASKS` so forged,
/// cross-interface, or stale `this` pointers are never dereferenced and reentrant
/// `Release` cannot free live state mid-call.
struct TaskAddDocState {
    vtbls: Box<[UnsafeCell<usize>; TASK_IFACE_COUNT]>,
    state: AtomicU32,
    abort_flag: AtomicI32,
    cancel_event: AtomicUsize,
    h_shared: AtomicUsize,
    dw_proc_id: u32,
    shared_obj: Weak<dyn KObject>,
}

unsafe impl Send for TaskAddDocState {}
unsafe impl Sync for TaskAddDocState {}

impl TaskAddDocState {
    #[inline]
    fn base_addr(&self) -> usize {
        self.vtbls.as_ptr() as usize
    }

    #[inline]
    fn iface_ptr(&self, face: TaskFace) -> *mut c_void {
        (self.base_addr() + face.offset()) as *mut c_void
    }
}

impl Drop for TaskAddDocState {
    fn drop(&mut self) {
        // Matches retail `~CRunnableTask` (`0x1802a5273..0x1802a5298`): signal and
        // close any lazily created cancel event. `h_shared` is only freed when
        // `InternalResumeRT` executes (matching `~CTaskAddDoc` at `0x1802a51c0`).
        let ev = self.cancel_event.swap(0, Ordering::AcqRel) as HANDLE;
        if !ev.is_null() {
            unsafe {
                SetEvent(ev);
                CloseHandle(ev);
            }
        }
    }
}

struct TaskEntry {
    refs: u32,
    state: Arc<TaskAddDocState>,
}

fn live_tasks() -> &'static Mutex<HashMap<usize, TaskEntry>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, TaskEntry>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

static TASK_RUNNABLE_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static TASK_SP_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static TASK_QC_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static TASK_CANCEL_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static TASK_TEST_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

/// Pin a live `TaskAddDocState` from a guest interface pointer without ever
/// dereferencing forged, cross-interface, or stale `this` pointers.
fn pin_task(this: *mut c_void, face: TaskFace) -> Option<Arc<TaskAddDocState>> {
    if this.is_null() {
        return None;
    }
    let base = (this as usize).checked_sub(face.offset())?;
    let state = {
        let table = live_tasks().lock().unwrap_or_else(|e| e.into_inner());
        let entry = table.get(&base)?;
        if entry.refs == 0 {
            return None;
        }
        Arc::clone(&entry.state)
    };
    let mut raw_vtbl = [0u8; std::mem::size_of::<usize>()];
    if !safe_read(this as u64, &mut raw_vtbl)
        || usize::from_ne_bytes(raw_vtbl) != face.vtbl() as usize
    {
        return None;
    }
    Some(state)
}

unsafe fn task_qi_iface(
    this: *mut c_void,
    face: TaskFace,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let Some(pin) = pin_task(this, face) else {
        return E_INVALIDARG;
    };
    let target_face = if iid == IID_IUnknown || iid == IID_IRUNNABLE_TASK {
        TaskFace::Runnable
    } else if iid == IID_ISERVICE_PROVIDER {
        TaskFace::ServiceProvider
    } else if iid == IID_IQUERY_CONTINUE {
        TaskFace::QueryContinue
    } else if iid == IID_IOBJECT_WITH_CANCEL_EVENT {
        TaskFace::CancelEvent
    } else if iid == IID_ITEST_RUNNABLE_TASK {
        TaskFace::TestTask
    } else {
        return E_NOINTERFACE;
    };
    let base = pin.base_addr();
    {
        let mut table = live_tasks().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return E_INVALIDARG;
        };
        if !Arc::ptr_eq(&entry.state, &pin) || entry.refs == 0 {
            return E_INVALIDARG;
        }
        let Some(next) = entry.refs.checked_add(1) else {
            return E_OUTOFMEMORY;
        };
        entry.refs = next;
    }
    let out_ptr = pin.iface_ptr(target_face);
    if !writable(ppv) {
        let _ = task_release_iface(out_ptr, target_face);
        return E_POINTER;
    }
    ppv.write_unaligned(out_ptr);
    S_OK
}

fn task_add_ref_iface(this: *mut c_void, face: TaskFace) -> u32 {
    let Some(pin) = pin_task(this, face) else {
        return 0;
    };
    let base = pin.base_addr();
    let mut table = live_tasks().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.get_mut(&base) else {
        return 0;
    };
    if !Arc::ptr_eq(&entry.state, &pin) || entry.refs == 0 {
        return 0;
    }
    entry.refs = entry.refs.saturating_add(1);
    entry.refs
}

fn task_release_iface(this: *mut c_void, face: TaskFace) -> u32 {
    if this.is_null() {
        return 0;
    }
    let Some(base) = (this as usize).checked_sub(face.offset()) else {
        return 0;
    };
    let (remaining, retired) = {
        let mut table = live_tasks().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return 0;
        };
        if entry.refs == 0 {
            return 0;
        }
        if entry.refs == 1 {
            entry.refs = 0;
            (0, table.remove(&base))
        } else {
            entry.refs -= 1;
            (entry.refs, None)
        }
    };
    // Drop strictly outside `LIVE_TASKS` so `Drop` never runs under the registry
    // lock, reentrant `Release` sees the entry already removed, and any active
    // method holding an `Arc<TaskAddDocState>` pin keeps state/vtbls alive.
    drop(retired);
    remaining
}

unsafe extern "win64" fn task_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    task_qi_iface(this, TaskFace::Runnable, riid, ppv)
}

unsafe extern "win64" fn task_add_ref(this: *mut c_void) -> u32 {
    task_add_ref_iface(this, TaskFace::Runnable)
}

unsafe extern "win64" fn task_release(this: *mut c_void) -> u32 {
    task_release_iface(this, TaskFace::Runnable)
}

/// Soft-register a process executable filename in HKCU
/// `Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\<ext>\OpenWithList`
/// matching retail `OpenWithListSoftRegisterProcess` (`0x1801af154`) +
/// `OpenWithListOpen` (`0x1801af2e8`). Bounded to 10 MRU slots `'a'..='j'`.
unsafe fn soft_register_open_with(ext: &str, process_path: &str) {
    if !is_valid_extension_token(ext) || has_path_traversal_or_control(process_path) {
        return;
    }
    let ext_lower = ext.to_ascii_lowercase();
    let leaf = leaf_filename(process_path);
    if leaf.len() <= 4
        || leaf.len() > 260
        || leaf.starts_with('.')
        || leaf.contains("..")
        || !leaf.to_ascii_lowercase().ends_with(".exe")
        || leaf.chars().any(|c| {
            c.is_control()
                || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return;
    }
    let subkey = format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext_lower}\OpenWithList"
    );
    let subkey_w = to_wide_z(&subkey);
    let mut hkey: HANDLE = null_mut();
    if RegCreateKeyExW(
        HKCU,
        subkey_w.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_READ_WRITE,
        null_mut(),
        &mut hkey,
        null_mut(),
    ) != err::ERROR_SUCCESS
        || hkey.is_null()
    {
        return;
    }

    let read_sz = |key: HANDLE, name: &str| -> Option<String> {
        let name_w = to_wide_z(name);
        let mut ty: u32 = 0;
        let mut buf = [0u8; 520];
        let mut cb = buf.len() as u32;
        if RegQueryValueExW(key, name_w.as_ptr(), null_mut(), &mut ty, buf.as_mut_ptr(), &mut cb)
            != err::ERROR_SUCCESS
            || ty != REG_SZ
            || cb < 2
            || cb as usize > buf.len()
        {
            return None;
        }
        let n = (cb as usize) / 2;
        let mut units = Vec::with_capacity(n);
        for chunk in buf[..n * 2].chunks_exact(2) {
            let u = u16::from_le_bytes([chunk[0], chunk[1]]);
            if u == 0 {
                break;
            }
            units.push(u);
        }
        Some(String::from_utf16_lossy(&units))
    };

    let mru = read_sz(hkey, "MRUList").unwrap_or_default();
    let mut order: Vec<char> = Vec::with_capacity(MAX_OPENWITH_SLOTS);
    for c in mru.chars() {
        if ('a'..='j').contains(&c) && !order.contains(&c) {
            order.push(c);
            if order.len() >= MAX_OPENWITH_SLOTS {
                break;
            }
        }
    }

    let mut existing_slot: Option<char> = None;
    for &ch in &order {
        let name = ch.to_string();
        if let Some(val) = read_sz(hkey, &name) {
            if val.eq_ignore_ascii_case(leaf) {
                existing_slot = Some(ch);
                break;
            }
        }
    }

    let slot = if let Some(ch) = existing_slot {
        order.retain(|&c| c != ch);
        order.insert(0, ch);
        ch
    } else if order.len() < MAX_OPENWITH_SLOTS {
        let free = ('a'..='j').find(|c| !order.contains(c));
        let Some(ch) = free else {
            let _ = RegCloseKey(hkey);
            return;
        };
        order.insert(0, ch);
        ch
    } else {
        let evicted = order.pop().unwrap_or('j');
        order.insert(0, evicted);
        evicted
    };

    let slot_name = to_wide_z(&slot.to_string());
    let leaf_w = to_wide_z(leaf);
    let leaf_bytes: Vec<u8> = leaf_w.iter().flat_map(|u| u.to_le_bytes()).collect();
    let _ = RegSetValueExW(
        hkey,
        slot_name.as_ptr(),
        0,
        REG_SZ,
        leaf_bytes.as_ptr(),
        leaf_bytes.len() as u32,
    );

    let new_mru: String = order.into_iter().collect();
    let mru_name = to_wide_z("MRUList");
    let mru_w = to_wide_z(&new_mru);
    let mru_bytes: Vec<u8> = mru_w.iter().flat_map(|u| u.to_le_bytes()).collect();
    let _ = RegSetValueExW(
        hkey,
        mru_name.as_ptr(),
        0,
        REG_SZ,
        mru_bytes.as_ptr(),
        mru_bytes.len() as u32,
    );
    let _ = RegCloseKey(hkey);
}

struct DecodedRecentDoc {
    path: String,
    proc_name: Option<String>,
    f_is_link: u32,
    f_add_to_recent: u32,
}

fn read_le_u32(buf: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let bytes: [u8; 4] = buf.get(off..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_packet_wide_z(payload: &[u8], off: usize, max_units: usize) -> Option<String> {
    if off < PACKET_HEADER_SIZE || off >= payload.len() || (off & 1) != 0 {
        return None;
    }
    let tail = &payload[off..];
    let mut units = Vec::new();
    for pair in tail.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            return Some(String::from_utf16_lossy(&units));
        }
        if units.len() >= max_units {
            return None;
        }
        units.push(u);
    }
    // Missing NUL terminator before end of payload -> crosses payload boundary.
    None
}

fn validate_packet_pidl(payload: &[u8], off_pidl: usize) -> bool {
    if off_pidl == 0 {
        return true;
    }
    if off_pidl < PACKET_HEADER_SIZE || off_pidl >= payload.len() {
        return false;
    }
    let tail = &payload[off_pidl..];
    let limit = tail.len().min(MAX_PIDL_BYTES);
    let mut pos = 0usize;
    loop {
        let Some(hdr_end) = pos.checked_add(2) else {
            return false;
        };
        if hdr_end > limit {
            return false;
        }
        let cb = u16::from_le_bytes([tail[pos], tail[pos + 1]]) as usize;
        if cb == 0 {
            return true;
        }
        if cb < 2 {
            return false;
        }
        let Some(next) = pos.checked_add(cb) else {
            return false;
        };
        if next > limit {
            return false;
        }
        pos = next;
    }
}

/// Pure parser for the `0x3c`-byte `STORAGE_AddItemToRecentDocs` shared packet
/// (`storage_recent.rs:post_recent_docs_packet`), operating strictly on an owned
/// `safe_read` snapshot bounded by both `mapping_size(h_shared) - 4` and `SHGetSizeShared`.
fn parse_recent_doc_packet(payload: &[u8], expected_pid: u32) -> Option<DecodedRecentDoc> {
    if payload.len() < PACKET_HEADER_SIZE || payload.len() > MAX_PACKET_BYTES {
        return None;
    }
    // Verify guest-local sender PID at +0x20 (written by `post_recent_docs_packet`).
    let sender_pid = read_le_u32(payload, 0x20)?;
    if sender_pid != expected_pid {
        return None;
    }

    let off_path = read_le_u32(payload, 0x00)? as usize;
    let off_pidl = read_le_u32(payload, 0x04)? as usize;
    let off_proc = read_le_u32(payload, 0x08)? as usize;
    let off_app_id = read_le_u32(payload, 0x0c)? as usize;
    let off_args = read_le_u32(payload, 0x10)? as usize;
    let off_title = read_le_u32(payload, 0x14)? as usize;
    let off_desc = read_le_u32(payload, 0x18)? as usize;
    let off_icon_path = read_le_u32(payload, 0x1c)? as usize;
    let f_is_link = read_le_u32(payload, 0x24)?;
    let f_add_to_recent = read_le_u32(payload, 0x2c)?;

    if !validate_packet_pidl(payload, off_pidl) {
        return None;
    }

    let path = read_packet_wide_z(payload, off_path, MAX_RECENT_WCHARS)?;
    if has_path_traversal_or_control(&path) {
        return None;
    }

    let proc_name = if off_proc != 0 {
        let s = read_packet_wide_z(payload, off_proc, MAX_RECENT_WCHARS)?;
        if s.is_empty() { None } else { Some(s) }
    } else {
        None
    };

    // Validate all remaining optional producer string offsets stay inside payload.
    for opt_off in [off_app_id, off_args, off_title, off_desc, off_icon_path] {
        if opt_off != 0 {
            let _ = read_packet_wide_z(payload, opt_off, MAX_RECENT_WCHARS)?;
        }
    }

    Some(DecodedRecentDoc {
        path,
        proc_name,
        f_is_link,
        f_add_to_recent,
    })
}

/// Decodes a `STORAGE_AddItemToRecentDocs` shared-memory packet (`0x3c`-byte header),
/// unlocks and frees the handle, and feeds the entry into the real guest RecentDocs
/// backend (`shell32::SHAddToRecentDocs` + HKCU `FileExts\<ext>\OpenWithList`).
unsafe fn internal_resume_add_doc(obj: &TaskAddDocState) -> HRESULT {
    let h_shared = obj.h_shared.swap(0, Ordering::AcqRel) as HANDLE;
    if h_shared.is_null() {
        return S_OK;
    }
    let current_pid = GetCurrentProcessId();
    if obj.dw_proc_id != current_pid || handles::is_protected_from_close(h_shared) {
        return S_OK;
    }
    let Some(expected_kobj) = obj.shared_obj.upgrade() else {
        return S_OK;
    };
    let Some(cur_kobj) = handles::get(h_shared) else {
        return S_OK;
    };
    if !Arc::ptr_eq(&expected_kobj, &cur_kobj) {
        return S_OK;
    }

    // Duplicate to a private handle and re-verify KObject identity so handle-slot
    // reuse cannot happen between `mapping_size`, `SHLockSharedEx`, and `safe_read`.
    let cur_proc = GetCurrentProcess();
    let mut local_h: HANDLE = null_mut();
    if DuplicateHandle(
        cur_proc,
        h_shared,
        cur_proc,
        &mut local_h,
        0,
        FALSE,
        DUPLICATE_SAME_ACCESS,
    ) == FALSE
        || local_h.is_null()
    {
        return S_OK;
    }

    struct LocalHandleGuard(HANDLE);
    impl Drop for LocalHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }
    let local_guard = LocalHandleGuard(local_h);

    let Some(local_kobj) = handles::get(local_h) else {
        return S_OK;
    };
    if !Arc::ptr_eq(&expected_kobj, &local_kobj) {
        return S_OK;
    }

    let decoded = if let Some(map_total) = mapping_size(local_h) {
        if let Some(map_payload) = map_total
            .checked_sub(HIDDEN_SHARED_HEADER_SIZE as u64)
            .and_then(|n| usize::try_from(n).ok())
        {
            let base_raw = SHLockSharedEx(local_h, current_pid, FALSE);
            if base_raw.is_null() {
                None
            } else {
                let shared_size = SHGetSizeShared(base_raw) as usize;
                // Bound strictly by BOTH exact mapping_size(h_shared) - 4 AND SHGetSizeShared.
                let payload_buf = if shared_size <= map_payload
                    && shared_size >= PACKET_HEADER_SIZE
                    && shared_size <= MAX_PACKET_BYTES
                {
                    let payload_len = shared_size.min(map_payload);
                    let mut buf = Vec::new();
                    if buf.try_reserve_exact(payload_len).is_ok() {
                        buf.resize(payload_len, 0);
                        if safe_read(base_raw as u64, &mut buf) {
                            Some(buf)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                SHUnlockShared(base_raw);
                payload_buf.and_then(|buf| parse_recent_doc_packet(&buf, current_pid))
            }
        } else {
            None
        }
    } else {
        None
    };

    drop(local_guard);

    // Unlock and free the shared memory handle BEFORE calling registry/shell
    // backends so no shared lock is held across notifications or callbacks,
    // only when `h_shared` still refers to the original KObject.
    if !handles::is_protected_from_close(h_shared)
        && handles::get(h_shared).is_some_and(|cur| Arc::ptr_eq(&expected_kobj, &cur))
    {
        SHFreeShared(h_shared, current_pid);
    }

    if let Some(doc) = decoded {
        if doc.f_add_to_recent != 0 && SHRestricted(REST_NORECENTDOCSHISTORY) == 0 {
            if let Some(ref proc_name) = doc.proc_name {
                if let Some(ext) = safe_extension(&doc.path) {
                    soft_register_open_with(&ext, proc_name);
                }
            }
            if doc.f_is_link == 0 {
                let path_w = to_wide_z(&doc.path);
                SHAddToRecentDocs(SHARD_PATHW, path_w.as_ptr().cast::<u8>());
            }
        }
    }

    S_OK
}

unsafe fn run_task_once(obj: &TaskAddDocState) -> HRESULT {
    match obj.state.compare_exchange(
        IRTIR_TASK_NOT_RUNNING,
        IRTIR_TASK_RUNNING,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => {}
        Err(IRTIR_TASK_RUNNING) => return S_FALSE,
        Err(_) => return E_FAIL,
    }
    let hr = internal_resume_add_doc(obj);
    let _ = obj.state.compare_exchange(
        IRTIR_TASK_RUNNING,
        IRTIR_TASK_FINISHED,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
    hr
}

unsafe extern "win64" fn task_run(this: *mut c_void) -> HRESULT {
    let Some(obj) = pin_task(this, TaskFace::Runnable) else {
        return E_INVALIDARG;
    };
    run_task_once(&obj)
}

unsafe extern "win64" fn task_kill(this: *mut c_void, _wait: BOOL) -> HRESULT {
    if pin_task(this, TaskFace::Runnable).is_none() {
        return E_INVALIDARG;
    }
    // Retail `CTaskAddDoc` initializes `CRunnableTask` flags at `+0x30` to 0
    // (`0x1802e930a`), so `CRunnableTask::Kill` (`0x1804d2514`) returns `E_NOTIMPL`.
    E_NOTIMPL
}

unsafe extern "win64" fn task_suspend(this: *mut c_void) -> HRESULT {
    if pin_task(this, TaskFace::Runnable).is_none() {
        return E_INVALIDARG;
    }
    // Flags `+0x30 == 0` -> `CRunnableTask::Suspend` (`0x1802abade`) returns `E_NOTIMPL`.
    E_NOTIMPL
}

unsafe extern "win64" fn task_resume(this: *mut c_void) -> HRESULT {
    let Some(obj) = pin_task(this, TaskFace::Runnable) else {
        return E_INVALIDARG;
    };
    if obj
        .state
        .compare_exchange(
            IRTIR_TASK_SUSPENDED,
            IRTIR_TASK_RUNNING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return E_FAIL;
    }
    if obj.abort_flag.swap(0, Ordering::AcqRel) != 0 {
        let ev = obj.cancel_event.load(Ordering::Acquire) as HANDLE;
        if !ev.is_null() {
            ResetEvent(ev);
        }
    }
    S_OK
}

unsafe extern "win64" fn task_is_running(this: *mut c_void) -> u32 {
    let Some(obj) = pin_task(this, TaskFace::Runnable) else {
        return IRTIR_TASK_NOT_RUNNING;
    };
    obj.state.load(Ordering::Acquire)
}

unsafe extern "win64" fn sp_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    task_qi_iface(p, TaskFace::ServiceProvider, r, o)
}
unsafe extern "win64" fn sp_add_ref(p: *mut c_void) -> u32 {
    task_add_ref_iface(p, TaskFace::ServiceProvider)
}
unsafe extern "win64" fn sp_release(p: *mut c_void) -> u32 {
    task_release_iface(p, TaskFace::ServiceProvider)
}
unsafe extern "win64" fn sp_query_service(
    p: *mut c_void,
    sid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv) {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(service) = read_guid(sid) else {
        return E_POINTER;
    };
    if pin_task(p, TaskFace::ServiceProvider).is_none() {
        return E_INVALIDARG;
    }
    if service == IID_IQUERY_CONTINUE || service == IID_IOBJECT_WITH_CANCEL_EVENT {
        task_qi_iface(p, TaskFace::ServiceProvider, riid, ppv)
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn qc_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    task_qi_iface(p, TaskFace::QueryContinue, r, o)
}
unsafe extern "win64" fn qc_add_ref(p: *mut c_void) -> u32 {
    task_add_ref_iface(p, TaskFace::QueryContinue)
}
unsafe extern "win64" fn qc_release(p: *mut c_void) -> u32 {
    task_release_iface(p, TaskFace::QueryContinue)
}
unsafe extern "win64" fn qc_query_continue(p: *mut c_void) -> HRESULT {
    let Some(obj) = pin_task(p, TaskFace::QueryContinue) else {
        return E_INVALIDARG;
    };
    if obj.abort_flag.load(Ordering::Acquire) != 0 {
        S_FALSE
    } else {
        S_OK
    }
}

unsafe extern "win64" fn cancel_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    task_qi_iface(p, TaskFace::CancelEvent, r, o)
}
unsafe extern "win64" fn cancel_add_ref(p: *mut c_void) -> u32 {
    task_add_ref_iface(p, TaskFace::CancelEvent)
}
unsafe extern "win64" fn cancel_release(p: *mut c_void) -> u32 {
    task_release_iface(p, TaskFace::CancelEvent)
}
unsafe extern "win64" fn cancel_get_event(p: *mut c_void, out_event: *mut HANDLE) -> HRESULT {
    if !writable(out_event) {
        return E_POINTER;
    }
    out_event.write_unaligned(null_mut());
    let Some(obj) = pin_task(p, TaskFace::CancelEvent) else {
        return E_INVALIDARG;
    };
    let mut ev = obj.cancel_event.load(Ordering::Acquire) as HANDLE;
    if ev.is_null() {
        let initial = if obj.abort_flag.load(Ordering::Acquire) != 0 {
            TRUE
        } else {
            FALSE
        };
        let created = CreateEventW(null_mut(), TRUE, initial, null());
        if created.is_null() {
            return E_FAIL;
        }
        match obj.cancel_event.compare_exchange(
            0,
            created as usize,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => ev = created,
            Err(existing) => {
                CloseHandle(created);
                ev = existing as HANDLE;
            }
        }
    }
    let proc = GetCurrentProcess();
    let mut dup: HANDLE = null_mut();
    if DuplicateHandle(proc, ev, proc, &mut dup, 0, FALSE, DUPLICATE_SAME_ACCESS) == FALSE {
        return E_FAIL;
    }
    if !writable(out_event) {
        CloseHandle(dup);
        return E_POINTER;
    }
    out_event.write_unaligned(dup);
    S_OK
}

unsafe extern "win64" fn test_qi(p: *mut c_void, r: *const Guid, o: *mut *mut c_void) -> HRESULT {
    task_qi_iface(p, TaskFace::TestTask, r, o)
}
unsafe extern "win64" fn test_add_ref(p: *mut c_void) -> u32 {
    task_add_ref_iface(p, TaskFace::TestTask)
}
unsafe extern "win64" fn test_release(p: *mut c_void) -> u32 {
    task_release_iface(p, TaskFace::TestTask)
}
unsafe extern "win64" fn test_task(p: *mut c_void) -> HRESULT {
    let Some(obj) = pin_task(p, TaskFace::TestTask) else {
        return E_INVALIDARG;
    };
    run_task_once(&obj)
}

fn task_runnable_vtbl() -> *const usize {
    register_vtable_once(&TASK_RUNNABLE_VTBL, || {
        [
            task_qi as *const () as usize,
            task_add_ref as *const () as usize,
            task_release as *const () as usize,
            task_run as *const () as usize,
            task_kill as *const () as usize,
            task_suspend as *const () as usize,
            task_resume as *const () as usize,
            task_is_running as *const () as usize,
        ]
    })
}

fn task_sp_vtbl() -> *const usize {
    register_vtable_once(&TASK_SP_VTBL, || {
        [
            sp_qi as *const () as usize,
            sp_add_ref as *const () as usize,
            sp_release as *const () as usize,
            sp_query_service as *const () as usize,
        ]
    })
}

fn task_qc_vtbl() -> *const usize {
    register_vtable_once(&TASK_QC_VTBL, || {
        [
            qc_qi as *const () as usize,
            qc_add_ref as *const () as usize,
            qc_release as *const () as usize,
            qc_query_continue as *const () as usize,
        ]
    })
}

fn task_cancel_vtbl() -> *const usize {
    register_vtable_once(&TASK_CANCEL_VTBL, || {
        [
            cancel_qi as *const () as usize,
            cancel_add_ref as *const () as usize,
            cancel_release as *const () as usize,
            cancel_get_event as *const () as usize,
        ]
    })
}

fn task_test_vtbl() -> *const usize {
    register_vtable_once(&TASK_TEST_VTBL, || {
        [
            test_qi as *const () as usize,
            test_add_ref as *const () as usize,
            test_release as *const () as usize,
            test_task as *const () as usize,
        ]
    })
}

/// `HRESULT WINAPI CTaskAddDoc_Create(HANDLE hShared, DWORD dwProcId, IRunnableTask **ppTask)`
/// (`windows.storage.dll` Win11 `#140`, RVA `0x2e92b0`).
pub unsafe extern "win64" fn CTaskAddDoc_Create(
    h_shared: HANDLE,
    dw_proc_id: DWORD,
    pp_task: *mut *mut c_void,
) -> HRESULT {
    if !writable(pp_task) {
        return E_POINTER;
    }
    write_null_out(pp_task);
    if h_shared.is_null() {
        return E_FAIL;
    }
    let current_pid = GetCurrentProcessId();
    if dw_proc_id != current_pid || handles::is_protected_from_close(h_shared) {
        return E_INVALIDARG;
    }
    let Some(shared_kobj) = handles::get(h_shared) else {
        return E_INVALIDARG;
    };
    if mapping_size(h_shared).is_none()
        || handles::is_protected_from_close(h_shared)
        || !handles::get(h_shared).is_some_and(|cur| Arc::ptr_eq(&shared_kobj, &cur))
    {
        return E_INVALIDARG;
    }

    let vtbls = Box::new([
        UnsafeCell::new(task_runnable_vtbl() as usize),
        UnsafeCell::new(task_sp_vtbl() as usize),
        UnsafeCell::new(task_qc_vtbl() as usize),
        UnsafeCell::new(task_cancel_vtbl() as usize),
        UnsafeCell::new(task_test_vtbl() as usize),
    ]);
    let state = Arc::new(TaskAddDocState {
        vtbls,
        state: AtomicU32::new(IRTIR_TASK_NOT_RUNNING),
        abort_flag: AtomicI32::new(0),
        cancel_event: AtomicUsize::new(0),
        h_shared: AtomicUsize::new(h_shared as usize),
        dw_proc_id,
        shared_obj: Arc::downgrade(&shared_kobj),
    });
    let base = state.base_addr();
    {
        let mut table = live_tasks().lock().unwrap_or_else(|e| e.into_inner());
        if table.len() >= MAX_LIVE_TASKS
            || table.contains_key(&base)
            || table.try_reserve(1).is_err()
        {
            return E_OUTOFMEMORY;
        }
        table.insert(base, TaskEntry { refs: 1, state });
    }
    pp_task.write_unaligned(base as *mut c_void);
    S_OK
}

// ---------------------------------------------------------------------------
// 2. STORAGE_MakeDestinationItem (`windows.storage.dll` Win11 #553, RVA 0x51ea80)
// ---------------------------------------------------------------------------

unsafe fn treat_as_folder(psi: &ComPtr) -> bool {
    let mut enum_raw: *mut c_void = null_mut();
    let hr = match com_call_slot_raw(
        psi.as_ptr(),
        3, // IShellItem::BindToHandler
        &[
            0,
            (&BHID_ENUM_ASSOC_HANDLERS as *const Guid) as u64,
            (&IID_IENUM_ASSOC_HANDLERS as *const Guid) as u64,
            (&mut enum_raw as *mut *mut c_void) as u64,
        ],
    ) {
        Some(v) => v as HRESULT,
        None => return true,
    };
    if hr < 0 || enum_raw.is_null() {
        return true;
    }
    let Ok(enumerator) = adopt_checked(enum_raw, &[3]) else {
        return true;
    };
    let mut handler_raw: *mut c_void = null_mut();
    let mut fetched: u32 = 0;
    let next_hr = com_call_slot(
        enumerator.as_ptr(),
        3, // IEnumAssocHandlers::Next
        1,
        (&mut handler_raw as *mut *mut c_void) as u64,
        (&mut fetched as *mut u32) as u64,
    );
    if !handler_raw.is_null() && validate_com_slot(handler_raw, 2).is_ok() {
        let _ = ComPtr::from_raw(handler_raw);
    }
    // Retail `TreatAsFolder` (`0x180515bf4`): returns TRUE when no assoc handler exists.
    next_hr != S_OK || fetched == 0
}

unsafe fn set_best_handler(
    handler: &ComPtr,
    fallback_name: Option<&str>,
) -> Result<(String, bool), HRESULT> {
    if let Ok(with_progid) = query_checked(handler, &IID_IOBJECT_WITH_PROG_ID, &[4]) {
        let mut raw_progid: LPWSTR = null_mut();
        let hr = com_call_slot(
            with_progid.as_ptr(),
            4, // IObjectWithProgID::GetProgID
            (&mut raw_progid as *mut LPWSTR) as u64,
            0,
            0,
        );
        let _guard = CoTaskStrGuard(raw_progid);
        if hr >= 0 && !raw_progid.is_null() {
            if let Ok(progid) = read_wide_string_checked(raw_progid, MAX_RECENT_WCHARS) {
                if !progid.is_empty() {
                    return Ok((progid, true));
                }
            }
        }
    }
    if let Some(name) = fallback_name {
        if !name.is_empty() {
            return Ok((name.to_owned(), false));
        }
    }
    if validate_com_slot(handler.as_ptr(), 3).is_ok() {
        let mut raw_name: LPWSTR = null_mut();
        let hr = com_call_slot(
            handler.as_ptr(),
            3, // IAssocHandler::GetName
            (&mut raw_name as *mut LPWSTR) as u64,
            0,
            0,
        );
        let _guard = CoTaskStrGuard(raw_name);
        if hr >= 0 && !raw_name.is_null() {
            if let Ok(name) = read_wide_string_checked(raw_name, MAX_RECENT_WCHARS) {
                let leaf = leaf_filename(&name);
                if !leaf.is_empty() {
                    return Ok((leaf.to_owned(), false));
                }
            }
        }
    }
    Err(DESTS_E_NO_MATCHING_ASSOC_HANDLER)
}

unsafe fn find_destination_handler(
    psi: &ComPtr,
    app_id: &str,
    process_path: Option<&str>,
) -> Result<(String, bool), HRESULT> {
    let mut enum_raw: *mut c_void = null_mut();
    let hr = com_call_slot_raw(
        psi.as_ptr(),
        3, // IShellItem::BindToHandler
        &[
            0,
            (&BHID_ENUM_ASSOC_HANDLERS_ALL as *const Guid) as u64,
            (&IID_IENUM_ASSOC_HANDLERS as *const Guid) as u64,
            (&mut enum_raw as *mut *mut c_void) as u64,
        ],
    )
    .ok_or(E_POINTER)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let enumerator = adopt_checked(enum_raw, &[3])?;

    let mut best: Option<(String, bool)> = None;
    for _ in 0..MAX_ASSOC_HANDLERS {
        let mut handler_raw: *mut c_void = null_mut();
        let mut fetched: u32 = 0;
        let next_hr = com_call_slot(
            enumerator.as_ptr(),
            3, // IEnumAssocHandlers::Next
            1,
            (&mut handler_raw as *mut *mut c_void) as u64,
            (&mut fetched as *mut u32) as u64,
        );
        if next_hr != S_OK || fetched == 0 || handler_raw.is_null() {
            break;
        }
        let handler = adopt_checked(handler_raw, &[0])?;

        // 1. Exact AppUserModelID match via IObjectWithAppUserModelID::GetAppID (slot 4).
        if !app_id.is_empty() {
            if let Ok(with_appid) = query_checked(&handler, &IID_IOBJECT_WITH_APP_USER_MODEL_ID, &[4])
            {
                let mut raw_id: LPWSTR = null_mut();
                let id_hr = com_call_slot(
                    with_appid.as_ptr(),
                    4,
                    (&mut raw_id as *mut LPWSTR) as u64,
                    0,
                    0,
                );
                let _guard = CoTaskStrGuard(raw_id);
                if id_hr >= 0 && !raw_id.is_null() {
                    if let Ok(candidate_id) = read_wide_string_checked(raw_id, MAX_RECENT_WCHARS) {
                        if candidate_id.eq_ignore_ascii_case(app_id) {
                            if let Ok(found) = set_best_handler(&handler, None) {
                                return Ok(found);
                            }
                        }
                    }
                }
            }
        }

        // 2. Fallback match against process path via IAssocHandler::GetName (slot 3).
        if let Some(proc_path) = process_path {
            if validate_com_slot(handler.as_ptr(), 3).is_ok() {
                let mut raw_name: LPWSTR = null_mut();
                let name_hr = com_call_slot(
                    handler.as_ptr(),
                    3,
                    (&mut raw_name as *mut LPWSTR) as u64,
                    0,
                    0,
                );
                let _guard = CoTaskStrGuard(raw_name);
                if name_hr >= 0 && !raw_name.is_null() {
                    if let Ok(handler_name) = read_wide_string_checked(raw_name, MAX_RECENT_WCHARS)
                    {
                        let matches = handler_name.eq_ignore_ascii_case(proc_path)
                            || leaf_filename(&handler_name)
                                .eq_ignore_ascii_case(leaf_filename(proc_path));
                        if matches {
                            if let Ok(found) =
                                set_best_handler(&handler, Some(leaf_filename(&handler_name)))
                            {
                                best = Some(found);
                            }
                        }
                    }
                }
            }
        }
    }

    best.ok_or(DESTS_E_NO_MATCHING_ASSOC_HANDLER)
}

unsafe fn bind_item_to_assoc_handler(
    psi: &ComPtr,
    handler_name: &str,
    is_progid: bool,
) -> Result<(), HRESULT> {
    // Retail `BindItemToAssocHandler` (`0x18023c6fc`):
    // QI IShellItem2 -> CreateBindCtx -> attach SHBindCtxPropertyBag IPropertyBag ->
    // write "ExplicitProgid" or "ExplicitAssociationApp" -> IShellItem2::Update(pbc) ->
    // verify "ExplicitAssociationSuccessful" != 0.
    let item2 = query_checked(psi, &IID_IShellItem2, &[12])?;

    let mut pbc_raw: *mut c_void = null_mut();
    let hr = CreateBindCtx(0, &mut pbc_raw);
    if hr < 0 {
        return Err(hr);
    }
    let pbc = adopt_checked(pbc_raw, &[9, 10])?;

    let mut bag_raw: *mut c_void = null_mut();
    let bag_iid = IID_IPROPERTY_BAG.to_bytes();
    let hr = PSCreateMemoryPropertyStore(bag_iid.as_ptr(), &mut bag_raw);
    if hr < 0 {
        return Err(hr);
    }
    let bag = adopt_checked(bag_raw, &[3, 4])?;

    let bag_key_w = to_wide_z("SHBindCtxPropertyBag");
    let reg_hr = com_call_slot(
        pbc.as_ptr(),
        9, // IBindCtx::RegisterObjectParam
        bag_key_w.as_ptr() as u64,
        bag.as_ptr() as u64,
        0,
    );
    if reg_hr < 0 {
        return Err(reg_hr);
    }

    let val_key_w = to_wide_z(if is_progid {
        "ExplicitProgid"
    } else {
        "ExplicitAssociationApp"
    });
    let handler_w = to_wide_z(handler_name);
    let bstr = SysAllocString(handler_w.as_ptr());
    if bstr.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let mut var = VariantGuard::zeroed();
    var.set_vt(VT_BSTR);
    var.set_ptr(bstr.cast::<c_void>());

    let write_hr = com_call_slot(
        bag.as_ptr(),
        4, // IPropertyBag::Write
        val_key_w.as_ptr() as u64,
        var.as_mut_ptr() as u64,
        0,
    );
    drop(var);
    if write_hr < 0 {
        return Err(write_hr);
    }

    let update_hr = com_call_slot(
        item2.as_ptr(),
        12, // IShellItem2::Update
        pbc.as_ptr() as u64,
        0,
        0,
    );
    if update_hr < 0 {
        return Err(update_hr);
    }

    // Re-read SHBindCtxPropertyBag from pbc (caller's Update may have replaced or written to it).
    let mut out_unk: *mut c_void = null_mut();
    let get_hr = com_call_slot(
        pbc.as_ptr(),
        10, // IBindCtx::GetObjectParam
        bag_key_w.as_ptr() as u64,
        (&mut out_unk as *mut *mut c_void) as u64,
        0,
    );
    if get_hr < 0 || out_unk.is_null() {
        return Err(DESTS_E_NO_MATCHING_ASSOC_HANDLER);
    }
    let unk = adopt_checked(out_unk, &[0])?;
    let check_bag = query_checked(&unk, &IID_IPROPERTY_BAG, &[3])?;

    let success_key_w = to_wide_z("ExplicitAssociationSuccessful");
    let mut out_var = VariantGuard::zeroed();
    out_var.set_vt(VT_BOOL);
    let read_hr = com_call_slot(
        check_bag.as_ptr(),
        3, // IPropertyBag::Read
        success_key_w.as_ptr() as u64,
        out_var.as_mut_ptr() as u64,
        0,
    );
    if read_hr < 0 || out_var.vt() != VT_BOOL || out_var.bool_val() == 0 {
        return Err(DESTS_E_NO_MATCHING_ASSOC_HANDLER);
    }
    Ok(())
}

unsafe fn should_add_to_dest_list(psi: &ComPtr, skip_assoc_flags: bool) -> Result<(), HRESULT> {
    let mut attrs: u32 = 0;
    let hr = com_call_slot(
        psi.as_ptr(),
        6, // IShellItem::GetAttributes
        (SFGAO_CANLINK | SFGAO_NONENUMERATED) as u64,
        (&mut attrs as *mut u32) as u64,
        0,
    );
    if hr < 0 {
        return Err(hr);
    }
    if (attrs & (SFGAO_CANLINK | SFGAO_NONENUMERATED)) != SFGAO_CANLINK {
        return Err(DESTS_E_NORECDOCS);
    }
    if skip_assoc_flags {
        return Ok(());
    }

    let mut qa_raw: *mut c_void = null_mut();
    let bind_hr = match com_call_slot_raw(
        psi.as_ptr(),
        3, // IShellItem::BindToHandler
        &[
            0,
            (&BHID_ASSOCIATION_ARRAY as *const Guid) as u64,
            (&IID_IQUERY_ASSOCIATIONS as *const Guid) as u64,
            (&mut qa_raw as *mut *mut c_void) as u64,
        ],
    ) {
        Some(v) => v as HRESULT,
        None => return Ok(()),
    };
    if bind_hr < 0 || qa_raw.is_null() {
        return Ok(());
    }
    let qa = adopt_checked(qa_raw, &[6])?;
    let mut edit_flags: u32 = 0;
    let mut cb: u32 = 4;
    let data_hr = com_call_slot_raw(
        qa.as_ptr(),
        6, // IQueryAssociations::GetData
        &[
            0,
            ASSOCDATA_EDITFLAGS,
            0,
            (&mut edit_flags as *mut u32) as u64,
            (&mut cb as *mut u32) as u64,
        ],
    )
    .ok_or(E_POINTER)? as HRESULT;
    if data_hr >= 0 && (edit_flags & FTA_NO_RECENT_DOCS) != 0 {
        return Err(DESTS_E_NORECDOCS);
    }
    Ok(())
}

/// `HRESULT WINAPI STORAGE_MakeDestinationItem(IShellItem *psi, IApplicationResolver *pAppRes,
/// LPCWSTR pszAppID, DWORD dwProcessID, LPCWSTR pszProcessPath, DWORD flags, LPWSTR *ppszAppIDOut)`
/// (`windows.storage.dll` Win11 `#553`, RVA `0x51ea80` -> `0x1800b4a70`).
pub unsafe extern "win64" fn STORAGE_MakeDestinationItem(
    psi: *mut c_void,
    p_app_res: *mut c_void,
    psz_app_id: LPCWSTR,
    dw_process_id: DWORD,
    psz_process_path: LPCWSTR,
    flags: DWORD,
    ppsz_app_id_out: *mut LPWSTR,
) -> HRESULT {
    if !ppsz_app_id_out.is_null() && !writable(ppsz_app_id_out) {
        return E_POINTER;
    }

    let explicit_app_id = match read_optional_wide_string(psz_app_id, MAX_RECENT_WCHARS) {
        Ok(v) => v,
        Err(hr) => {
            if !ppsz_app_id_out.is_null() {
                ppsz_app_id_out.write_unaligned(null_mut());
            }
            return hr;
        }
    };
    let process_path = match read_optional_wide_string(psz_process_path, MAX_RECENT_WCHARS) {
        Ok(v) => v,
        Err(hr) => {
            if !ppsz_app_id_out.is_null() {
                ppsz_app_id_out.write_unaligned(null_mut());
            }
            return hr;
        }
    };
    if !ppsz_app_id_out.is_null() {
        ppsz_app_id_out.write_unaligned(null_mut());
    }

    // Retail fast-path (`0x1800b4ab0..0x1800b4add`): Explorer recent/shell destinations
    // return S_OK directly without modifying `*ppsz_app_id_out`.
    if let Some(ref app_id) = explicit_app_id {
        if app_id.eq_ignore_ascii_case(EXPLORER_RECENT_APP_ID)
            || app_id.eq_ignore_ascii_case(EXPLORER_APP_ID)
        {
            return S_OK;
        }
    }

    let item = match retain_checked(psi, &[0, 3, 6]) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let app_res = if p_app_res.is_null() {
        None
    } else {
        match retain_checked(p_app_res, &[0, 6]) {
            Ok(v) => Some(v),
            Err(hr) => return hr,
        }
    };

    // DetermineAppIDToUseForDestinationItem (`0x1802f47e8`).
    let mut resolved_app_id = if let Some(ref app_id) = explicit_app_id {
        app_id.clone()
    } else {
        let Some(ref resolver) = app_res else {
            return E_INVALIDARG;
        };
        let mut raw_id: LPWSTR = null_mut();
        let hr = match com_call_slot_raw(
            resolver.as_ptr(),
            6, // IApplicationResolver::GetAppIDForProcess
            &[
                dw_process_id as u64,
                (&mut raw_id as *mut LPWSTR) as u64,
                0,
                0,
                0,
            ],
        ) {
            Some(v) => v as HRESULT,
            None => return E_POINTER,
        };
        let _guard = CoTaskStrGuard(raw_id);
        if hr < 0 {
            return hr;
        }
        match read_wide_string_checked(raw_id, MAX_RECENT_WCHARS) {
            Ok(s) => s,
            Err(e) => return e,
        }
    };

    let mut sfgao: u32 = 0;
    let attr_hr = com_call_slot(
        item.as_ptr(),
        6, // IShellItem::GetAttributes
        (SFGAO_FOLDER | SFGAO_STREAM) as u64,
        (&mut sfgao as *mut u32) as u64,
        0,
    );
    if attr_hr < 0 {
        return attr_hr;
    }

    let is_folder =
        (sfgao & SFGAO_FOLDER) != 0 && ((sfgao & SFGAO_STREAM) == 0 || treat_as_folder(&item));

    let needs_assoc_handler = if is_folder {
        let is_explorer_proc = process_path
            .as_deref()
            .is_some_and(|p| leaf_filename(p).eq_ignore_ascii_case("explorer.exe"));
        if explicit_app_id.is_none() && !is_explorer_proc {
            return DESTS_E_NO_MATCHING_ASSOC_HANDLER;
        }

        let folder_resolver = if let Some(ref r) = app_res {
            match retain_checked(r.as_ptr(), &[0]) {
                Ok(v) => v,
                Err(hr) => return hr,
            }
        } else {
            let mut raw_res: *mut c_void = null_mut();
            let clsid = CLSID_START_MENU_CACHE_AND_APP_RESOLVER.to_bytes();
            let iid = IID_IAPPLICATION_RESOLVER.to_bytes();
            let co_hr = CoCreateInstance(
                clsid.as_ptr(),
                null_mut(),
                CLSCTX_INPROC_AND_LOCAL,
                iid.as_ptr(),
                &mut raw_res,
            );
            if co_hr < 0 {
                return co_hr;
            }
            match adopt_checked(raw_res, &[0]) {
                Ok(v) => v,
                Err(hr) => return hr,
            }
        };

        let mut parent_id_raw: LPWSTR = null_mut();
        let det_hr = super::lib137::DetermineFolderDestinationParentAppID(
            folder_resolver.as_ptr(),
            item.as_ptr(),
            null_mut(),
            &mut parent_id_raw,
            null_mut(),
        );
        let _parent_guard = CoTaskStrGuard(parent_id_raw);
        if det_hr < 0 {
            return det_hr;
        }
        let parent_id = match read_wide_string_checked(parent_id_raw, MAX_RECENT_WCHARS) {
            Ok(s) => s,
            Err(hr) => return hr,
        };
        if let Some(ref want) = explicit_app_id {
            if !parent_id.eq_ignore_ascii_case(want) {
                return DESTS_E_NO_MATCHING_ASSOC_HANDLER;
            }
        }
        resolved_app_id = parent_id;
        false
    } else {
        true
    };

    if needs_assoc_handler && (flags & 0x8) == 0 {
        let (handler_name, is_progid) =
            match find_destination_handler(&item, &resolved_app_id, process_path.as_deref()) {
                Ok(v) => v,
                Err(hr) => return hr,
            };
        if let Err(hr) = bind_item_to_assoc_handler(&item, &handler_name, is_progid) {
            return hr;
        }
        if let Err(hr) = should_add_to_dest_list(&item, (flags & 0x5) != 0) {
            return hr;
        }
    }

    drop(app_res);
    drop(item);

    if !ppsz_app_id_out.is_null() {
        let p = match alloc_cotask_wide(&resolved_app_id) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        if !writable(ppsz_app_id_out) {
            CoTaskMemFree(p.cast());
            return E_POINTER;
        }
        ppsz_app_id_out.write_unaligned(p);
    }

    S_OK
}

// ---------------------------------------------------------------------------
// 3. #2001 TestHook_CShellItem_GetProperty (RVA 0x2aaef0)
// ---------------------------------------------------------------------------

/// `HRESULT WINAPI TestHook_CShellItem_GetProperty(IShellItem2 *psi, const PROPERTYKEY *pkey,
/// PROPVARIANT *ppropvar)` (`windows.storage.dll` `#2001`, RVA `0x2aaef0`).
pub(super) unsafe extern "win64" fn test_hook_cshellitem_get_property(
    psi: *mut c_void,
    pkey: *const PropertyKey,
    ppropvar: *mut u8,
) -> HRESULT {
    if !writable_span(ppropvar, 24) {
        return E_POINTER;
    }
    // Copy `pkey` BEFORE zeroing `ppropvar` (aliasing safety) and BEFORE
    // `retain_checked` invokes guest `AddRef` (which could unmap/protect `pkey`).
    let mut key_bytes = [0u8; std::mem::size_of::<PropertyKey>()];
    if !readable(pkey) || !safe_read(pkey as u64, &mut key_bytes) {
        std::ptr::write_bytes(ppropvar, 0, 24);
        return E_POINTER;
    }
    std::ptr::write_bytes(ppropvar, 0, 24);
    let key = key_bytes.as_ptr().cast::<PropertyKey>().read_unaligned();

    let item = match retain_checked(psi, &[10]) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let mut store_raw: *mut c_void = null_mut();
    let hr = match com_call_slot_raw(
        item.as_ptr(),
        10, // IShellItem2::GetPropertyStoreForKeys
        &[
            (&key as *const PropertyKey) as u64,
            1,
            GPS_OPENSLOWITEM_AND_DELAYCREATION,
            (&IID_IPROPERTY_STORE as *const Guid) as u64,
            (&mut store_raw as *mut *mut c_void) as u64,
        ],
    ) {
        Some(v) => v as HRESULT,
        None => return E_POINTER,
    };
    if hr < 0 {
        return hr;
    }
    let store = match adopt_checked(store_raw, &[5]) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let mut local_pv = [0u8; 24];
    let get_hr = com_call_slot(
        store.as_ptr(),
        5, // IPropertyStore::GetValue
        (&key as *const PropertyKey) as u64,
        local_pv.as_mut_ptr() as u64,
        0,
    );
    // Drop COM objects BEFORE validating and writing the caller's output buffer
    // so reentrant `Release` callbacks cannot invalidate `ppropvar` underneath us.
    drop(store);
    drop(item);

    if get_hr < 0 {
        let _ = PropVariantClear(local_pv.as_mut_ptr());
        return get_hr;
    }
    if !writable_span(ppropvar, 24) {
        let _ = PropVariantClear(local_pv.as_mut_ptr());
        return E_POINTER;
    }
    std::ptr::copy_nonoverlapping(local_pv.as_ptr(), ppropvar, 24);
    get_hr
}

// ---------------------------------------------------------------------------
// 4. #2005 TestHook_QueryFeatureState (RVA 0x301380)
// ---------------------------------------------------------------------------

/// `BOOL WINAPI TestHook_QueryFeatureState(UINT featureId, DWORD *outState)`
/// (`windows.storage.dll` `#2005`, RVA `0x301380`).
pub(super) unsafe extern "win64" fn test_hook_query_feature_state(
    feature_id: u32,
    out_state: *mut u32,
) -> BOOL {
    if !writable(out_state) {
        return FALSE;
    }
    out_state.write_unaligned(1);
    if feature_id == FEATURE_POWERSHELL_REPLACE_CMD_A
        || feature_id == FEATURE_POWERSHELL_REPLACE_CMD_B
    {
        let mut proc_machine: u16 = 0;
        let mut native_machine: u16 = 0;
        let replace = IsWow64Process2(
            GetCurrentProcess(),
            &mut proc_machine,
            &mut native_machine,
        ) != FALSE
            && (native_machine == IMAGE_FILE_MACHINE_I386
                || native_machine == IMAGE_FILE_MACHINE_AMD64);
        if !writable(out_state) {
            return FALSE;
        }
        out_state.write_unaligned(1 + u32::from(replace));
        TRUE
    } else {
        FALSE
    }
}

// ---------------------------------------------------------------------------
// 5. #2008 TestHook_IsDeferredPrecreateAllowed (RVA 0x4b9ca0)
// ---------------------------------------------------------------------------

/// `bool WINAPI TestHook_IsDeferredPrecreateAllowed(void)`
/// (`windows.storage.dll` `#2008`, RVA `0x4b9ca0`).
pub(super) unsafe extern "win64" fn test_hook_is_deferred_precreate_allowed() -> u8 {
    let sub = to_wide_z(KNOWN_FOLDER_SETTINGS_KEY);
    let val = to_wide_z(ALLOW_DEFERRED_PRECREATE_VALUE);
    u8::from(SHRegGetBoolUSValueW(sub.as_ptr(), val.as_ptr(), FALSE, FALSE) != FALSE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegOverridePredefKey};
    use crate::com::{com_add_ref, com_call_release, com_release, ComObj};
    use crate::kernel32::file::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::misc::shell32::wine_storage::SHSetKnownFolderPath;
    use crate::misc::shlwapi::{SHAllocShared, SHLockShared};
    use crate::path::tests::temp_mount;
    use crate::user32::message::PeekMessageW;
    use crate::user32::window::{CreateWindowExW, DestroyWindow, GetShellWindow, SetShellWindow};
    use crate::user32::{ws, MSG};
    use std::sync::atomic::AtomicU64;
    use std::sync::{Barrier, Mutex};

    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const HKU: HANDLE = 0x8000_0003usize as HANDLE;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const FILE_MAP_WRITE: u32 = 0x0002;
    const FOLDERID_RECENT: Guid = guid("ae50c081-ebd2-438a-8655-8a092e34987a");
    const WM_SHELL_ADD_RECENT_DOC: u32 = 0x0412;
    const PM_REMOVE: u32 = 0x0001;
    const REG_DWORD: u32 = 4;

    const PKEY_TEST_PROP: PropertyKey = PropertyKey {
        fmtid: guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9"),
        pid: 2,
    };

    fn recent_test_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    struct IsolatedHive {
        root: HANDLE,
        subkey: Vec<u16>,
    }

    impl IsolatedHive {
        fn new(root: HANDLE) -> Self {
            static NONCE: AtomicU64 = AtomicU64::new(1);
            let id = NONCE.fetch_add(1, Ordering::Relaxed);
            let subkey = to_wide_z(&format!(
                "Persist171Iso_{}_{:x}_{}",
                std::process::id(),
                root as usize,
                id
            ));
            let mut hkey: HANDLE = null_mut();
            let mut disp: u32 = 0;
            unsafe {
                assert_eq!(
                    RegCreateKeyExW(
                        HKU,
                        subkey.as_ptr(),
                        0,
                        null_mut(),
                        0,
                        KEY_ALL_ACCESS,
                        null_mut(),
                        &mut hkey,
                        &mut disp,
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(disp, 1); // REG_CREATED_NEW_KEY
                assert_eq!(RegOverridePredefKey(root, hkey), err::ERROR_SUCCESS);
                assert_eq!(RegCloseKey(hkey), err::ERROR_SUCCESS);
            }
            Self { root, subkey }
        }
    }

    impl Drop for IsolatedHive {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(self.root, null_mut());
                let _ = RegDeleteTreeW(HKU, self.subkey.as_ptr());
            }
        }
    }

    struct PageGuard(*mut c_void);

    impl PageGuard {
        unsafe fn alloc() -> Self {
            let p = VirtualAlloc(null_mut(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!p.is_null());
            Self(p)
        }
    }

    impl Drop for PageGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.0.is_null() {
                    let _ = VirtualFree(self.0, 0, MEM_RELEASE);
                }
            }
        }
    }

    struct ShellWindowGuard(HWND);

    impl ShellWindowGuard {
        unsafe fn new() -> Self {
            let class = to_wide_z("STATIC");
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                ws::POPUP,
                0,
                0,
                16,
                16,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());
            assert_eq!(SetShellWindow(hwnd), TRUE);
            assert_eq!(GetShellWindow(), hwnd);
            Self(hwnd)
        }
    }

    impl Drop for ShellWindowGuard {
        fn drop(&mut self) {
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(
                    &mut msg,
                    self.0,
                    WM_SHELL_ADD_RECENT_DOC,
                    WM_SHELL_ADD_RECENT_DOC,
                    PM_REMOVE,
                ) != FALSE
                {
                    SHFreeShared(msg.wparam as HANDLE, msg.lparam as u32);
                }
                DestroyWindow(self.0);
            }
        }
    }

    fn build_packet(
        path: &str,
        proc_name: Option<&str>,
        pidl: Option<&[u8]>,
        sender_pid: u32,
        f_is_link: u32,
        f_add_to_recent: u32,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; PACKET_HEADER_SIZE];
        let mut append_aligned = |bytes: &[u8]| -> u32 {
            let off = buf.len() as u32;
            buf.extend_from_slice(bytes);
            while buf.len() % 4 != 0 {
                buf.push(0);
            }
            off
        };
        let path_bytes: Vec<u8> = to_wide_z(path).into_iter().flat_map(u16::to_le_bytes).collect();
        let off_path = append_aligned(&path_bytes);
        let off_pidl = pidl.map(&mut append_aligned).unwrap_or(0);
        let off_proc = proc_name
            .map(|s| {
                let b: Vec<u8> = to_wide_z(s).into_iter().flat_map(u16::to_le_bytes).collect();
                append_aligned(&b)
            })
            .unwrap_or(0);
        buf[0x00..0x04].copy_from_slice(&off_path.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&off_pidl.to_le_bytes());
        buf[0x08..0x0c].copy_from_slice(&off_proc.to_le_bytes());
        buf[0x20..0x24].copy_from_slice(&sender_pid.to_le_bytes());
        buf[0x24..0x28].copy_from_slice(&f_is_link.to_le_bytes());
        buf[0x2c..0x30].copy_from_slice(&f_add_to_recent.to_le_bytes());
        buf[0x38] = 1;
        buf
    }

    #[test]
    fn task_add_doc_create_and_run_with_real_recent_docs_backend() {
        let _guard = recent_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        let _hkcu = IsolatedHive::new(HKCU);
        let _hklm = IsolatedHive::new(HKLM);
        let mount = temp_mount(r"Q:\Persist171Recent");
        let recent_dir = r"Q:\Persist171Recent\Recent";
        let recent = mount.root.join("Recent");
        std::fs::create_dir(&recent).unwrap();
        unsafe {
            // Error paths: null/unwritable out, null hShared.
            assert_eq!(CTaskAddDoc_Create(null_mut(), 0, null_mut()), E_POINTER);
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(CTaskAddDoc_Create(null_mut(), 0, &mut out), E_FAIL);
            assert!(out.is_null());

            // End-to-end with STORAGE_AddItemToRecentDocs -> posted WM 0x0412 ->
            // CTaskAddDoc_Create -> IRunnableTask::Run -> real RecentDocs MRU + OpenWithList.
            let _win = ShellWindowGuard::new();

            // Preexisting unowned file in the isolated mount must never be modified or deleted.
            let unowned_host = recent.join("preexisting_unowned.txt");
            std::fs::write(&unowned_host, b"keep-me").unwrap();

            assert_eq!(
                SHSetKnownFolderPath(
                    &FOLDERID_RECENT,
                    0x2000,
                    null_mut(),
                    to_wide_z(recent_dir).as_ptr(),
                ),
                S_OK
            );

            let doc_win = format!(r"{recent_dir}\persist171_sample.p171doc");
            let doc_host = recent.join("persist171_sample.p171doc");
            std::fs::write(&doc_host, b"persist171-doc").unwrap();

            // Clear existing RecentDocs MRU in the isolated hive first.
            SHAddToRecentDocs(0, null());

            let path_w = to_wide_z(&doc_win);
            let proc_w = to_wide_z(r"C:\Apps\persist171_editor.exe");
            super::super::storage_recent::STORAGE_AddItemToRecentDocs(
                null(),
                path_w.as_ptr(),
                null(),
                proc_w.as_ptr(),
                TRUE,
                0,
                0,
                FALSE,
            );

            let mut msg = MSG::default();
            assert_ne!(
                PeekMessageW(
                    &mut msg,
                    _win.0,
                    WM_SHELL_ADD_RECENT_DOC,
                    WM_SHELL_ADD_RECENT_DOC,
                    PM_REMOVE,
                ),
                FALSE
            );
            let h_shared = msg.wparam as HANDLE;
            let pid = msg.lparam as u32;
            assert!(!h_shared.is_null());

            // Unaligned output slot test.
            let mut unaligned = [0u8; 16];
            let out_ptr = unaligned.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(CTaskAddDoc_Create(h_shared, pid, out_ptr), S_OK);
            let task = out_ptr.read_unaligned();
            assert!(!task.is_null());

            // Verify COM QIs: IServiceProvider, IQueryContinue, IObjectWithCancelEvent, ITestRunnableTask.
            let mut sp: *mut c_void = null_mut();
            assert_eq!(com_call_qi(task, &IID_ISERVICE_PROVIDER, &mut sp), S_OK);
            let mut qc: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    sp,
                    3, // QueryService
                    (&IID_IQUERY_CONTINUE as *const Guid) as u64,
                    (&IID_IQUERY_CONTINUE as *const Guid) as u64,
                    (&mut qc as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert_eq!(com_call_slot(qc, 3, 0, 0, 0), S_OK);
            com_call_release(qc);
            com_call_release(sp);

            let mut cancel_iface: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(task, &IID_IOBJECT_WITH_CANCEL_EVENT, &mut cancel_iface),
                S_OK
            );
            let mut ev_handle: HANDLE = null_mut();
            assert_eq!(
                com_call_slot(
                    cancel_iface,
                    3,
                    (&mut ev_handle as *mut HANDLE) as u64,
                    0,
                    0,
                ),
                S_OK
            );
            assert!(!ev_handle.is_null());
            CloseHandle(ev_handle);
            com_call_release(cancel_iface);

            // State before Run: IRTIR_TASK_NOT_RUNNING (0), Kill/Suspend -> E_NOTIMPL.
            assert_eq!(
                com_call_slot_raw(task, 7, &[]).unwrap() as u32,
                IRTIR_TASK_NOT_RUNNING
            );
            assert_eq!(com_call_slot(task, 4, 0, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(task, 5, 0, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(task, 6, 0, 0, 0), E_FAIL);

            // Run the task: consumes & frees shared packet, updates RecentDocs + OpenWithList.
            assert_eq!(com_call_slot(task, 3, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_slot_raw(task, 7, &[]).unwrap() as u32,
                IRTIR_TASK_FINISHED
            );
            // Second Run fails (already finished).
            assert_eq!(com_call_slot(task, 3, 0, 0, 0), E_FAIL);
            // Shared handle was freed by InternalResumeRT.
            assert!(SHLockShared(h_shared, pid).is_null());

            // Verify real HKCU OpenWithList registration.
            let owl_key = to_wide_z(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.p171doc\OpenWithList",
            );
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    owl_key.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let a_name = to_wide_z("a");
            let mut ty = 0u32;
            let mut buf = [0u8; 256];
            let mut cb = buf.len() as u32;
            assert_eq!(
                RegQueryValueExW(hkey, a_name.as_ptr(), null_mut(), &mut ty, buf.as_mut_ptr(), &mut cb),
                err::ERROR_SUCCESS
            );
            let val_s = read_wide_string_checked(buf.as_ptr().cast::<u16>(), 128).unwrap();
            assert_eq!(val_s, "persist171_editor.exe");
            let _ = RegCloseKey(hkey);

            // Verify real HKCU RecentDocs MRUList updated.
            let rec_key = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion\Explorer\RecentDocs");
            let mut hrk: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    rec_key.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE,
                    null_mut(),
                    &mut hrk,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let mru_name = to_wide_z("MRUList");
            let mut mru_buf = [0u8; 64];
            let mut mru_cb = mru_buf.len() as u32;
            assert_eq!(
                RegQueryValueExW(
                    hrk,
                    mru_name.as_ptr(),
                    null_mut(),
                    &mut ty,
                    mru_buf.as_mut_ptr(),
                    &mut mru_cb,
                ),
                err::ERROR_SUCCESS
            );
            let mru_s = read_wide_string_checked(mru_buf.as_ptr().cast::<u16>(), 32).unwrap();
            assert!(!mru_s.is_empty());
            let _ = RegCloseKey(hrk);

            com_call_release(task);

            let lnk_host = recent.join("persist171_sample.p171doc.lnk");
            assert!(lnk_host.exists(), "CTaskAddDoc must create real RecentDocs .lnk");
            assert_eq!(std::fs::read(&unowned_host).unwrap(), b"keep-me");
        }
    }

    #[test]
    fn task_add_doc_handles_truncated_shared_packet_safely() {
        unsafe {
            let pid = GetCurrentProcessId();
            let tiny = [0u8; 8];
            let h = SHAllocShared(tiny.as_ptr().cast(), tiny.len() as u32, pid);
            assert!(!h.is_null());
            let mut task: *mut c_void = null_mut();
            assert_eq!(CTaskAddDoc_Create(h, pid, &mut task), S_OK);
            let mut test_iface: *mut c_void = null_mut();
            assert_eq!(com_call_qi(task, &IID_ITEST_RUNNABLE_TASK, &mut test_iface), S_OK);
            assert_eq!(com_call_slot(test_iface, 3, 0, 0, 0), S_OK);
            assert!(SHLockShared(h, pid).is_null());
            com_call_release(test_iface);
            com_call_release(task);
        }
    }

    // Minimal mock COM objects for STORAGE_MakeDestinationItem and #2001 unit tests.
    struct MockPropStore {
        val: String,
    }
    static MOCK_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    unsafe extern "win64" fn mps_qi(
        this: *mut ComObj<MockPropStore>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IPROPERTY_STORE {
            com_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mps_unused(_: *mut ComObj<MockPropStore>) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn mps_get_value(
        this: *mut ComObj<MockPropStore>,
        pkey: *const PropertyKey,
        pvar: *mut u8,
    ) -> HRESULT {
        let key = pkey.read_unaligned();
        if key.fmtid != PKEY_TEST_PROP.fmtid || key.pid != PKEY_TEST_PROP.pid {
            return S_OK;
        }
        let s = &ComObj::inner(this).val;
        let Ok(ptr) = alloc_cotask_wide(s) else {
            return E_OUTOFMEMORY;
        };
        pvar.cast::<u16>().write_unaligned(31); // VT_LPWSTR
        pvar.add(8).cast::<LPWSTR>().write_unaligned(ptr);
        S_OK
    }
    fn mock_ps_new(val: &str) -> *mut c_void {
        let vtbl = register_vtable_once(&MOCK_PS_VTBL, || {
            [
                mps_qi as *const () as usize,
                com_add_ref::<MockPropStore> as *const () as usize,
                com_release::<MockPropStore> as *const () as usize,
                mps_unused as *const () as usize,
                mps_unused as *const () as usize,
                mps_get_value as *const () as usize,
                mps_unused as *const () as usize,
                mps_unused as *const () as usize,
            ]
        });
        ComObj::new(vtbl, MockPropStore { val: val.to_owned() }).cast()
    }

    struct MockHandler {
        prog_id: String,
    }
    static MOCK_HANDLER_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    unsafe extern "win64" fn mh_qi(
        this: *mut ComObj<MockHandler>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown
            || iid == IID_IOBJECT_WITH_APP_USER_MODEL_ID
            || iid == IID_IOBJECT_WITH_PROG_ID
        {
            com_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mh_get_name(
        _this: *mut ComObj<MockHandler>,
        out: *mut LPWSTR,
    ) -> HRESULT {
        let Ok(p) = alloc_cotask_wide(r"C:\Apps\demo.exe") else {
            return E_OUTOFMEMORY;
        };
        out.write_unaligned(p);
        S_OK
    }
    unsafe extern "win64" fn mh_get_id_or_progid(
        this: *mut ComObj<MockHandler>,
        out: *mut LPWSTR,
    ) -> HRESULT {
        // Both IObjectWithAppUserModelID::GetAppID and IObjectWithProgID::GetProgID are slot 4;
        // for simplicity return app_id/prog_id based on whether they match via separate objects below.
        let inner = ComObj::inner(this);
        let Ok(p) = alloc_cotask_wide(&inner.prog_id) else {
            return E_OUTOFMEMORY;
        };
        out.write_unaligned(p);
        S_OK
    }
    fn mock_handler_new(id: &str) -> *mut c_void {
        let vtbl = register_vtable_once(&MOCK_HANDLER_VTBL, || {
            [
                mh_qi as *const () as usize,
                com_add_ref::<MockHandler> as *const () as usize,
                com_release::<MockHandler> as *const () as usize,
                mh_get_name as *const () as usize,
                mh_get_id_or_progid as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            MockHandler {
                prog_id: id.to_owned(),
            },
        )
        .cast()
    }

    struct MockEnum {
        id: String,
        idx: AtomicU32,
    }
    static MOCK_ENUM_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    unsafe extern "win64" fn me_qi(
        this: *mut ComObj<MockEnum>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IENUM_ASSOC_HANDLERS {
            com_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn me_next(
        this: *mut ComObj<MockEnum>,
        celt: u32,
        out: *mut *mut c_void,
        fetched: *mut u32,
    ) -> HRESULT {
        if celt == 0 || ComObj::inner(this).idx.fetch_add(1, Ordering::AcqRel) > 0 {
            if !fetched.is_null() {
                fetched.write_unaligned(0);
            }
            return S_FALSE;
        }
        out.write_unaligned(mock_handler_new(&ComObj::inner(this).id));
        if !fetched.is_null() {
            fetched.write_unaligned(1);
        }
        S_OK
    }
    fn mock_enum_new(id: &str) -> *mut c_void {
        let vtbl = register_vtable_once(&MOCK_ENUM_VTBL, || {
            [
                me_qi as *const () as usize,
                com_add_ref::<MockEnum> as *const () as usize,
                com_release::<MockEnum> as *const () as usize,
                me_next as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            MockEnum {
                id: id.to_owned(),
                idx: AtomicU32::new(0),
            },
        )
        .cast()
    }

    struct MockShellItem {
        attrs: u32,
        handler_id: String,
        set_success_flag: bool,
        updated_progid: Mutex<String>,
        prop_val: String,
    }
    static MOCK_ITEM_VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    unsafe extern "win64" fn msi_qi(
        this: *mut ComObj<MockShellItem>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IShellItem2 {
            com_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn msi_bind(
        this: *mut ComObj<MockShellItem>,
        _pbc: *mut c_void,
        bhid: *const Guid,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let Some(g) = read_guid(bhid) else {
            return E_POINTER;
        };
        if g == BHID_ENUM_ASSOC_HANDLERS_ALL {
            ppv.write_unaligned(mock_enum_new(&ComObj::inner(this).handler_id));
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn msi_get_attrs(
        this: *mut ComObj<MockShellItem>,
        mask: u32,
        out: *mut u32,
    ) -> HRESULT {
        out.write_unaligned(ComObj::inner(this).attrs & mask);
        S_OK
    }
    unsafe extern "win64" fn msi_get_ps_for_keys(
        this: *mut ComObj<MockShellItem>,
        _keys: *const PropertyKey,
        _ckeys: u32,
        flags: u32,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        assert_eq!(flags, 0x60);
        ppv.write_unaligned(mock_ps_new(&ComObj::inner(this).prop_val));
        S_OK
    }
    unsafe extern "win64" fn msi_update(
        this: *mut ComObj<MockShellItem>,
        pbc: *mut c_void,
    ) -> HRESULT {
        let bag_key_w = to_wide_z("SHBindCtxPropertyBag");
        let mut unk: *mut c_void = null_mut();
        if com_call_slot(
            pbc,
            10,
            bag_key_w.as_ptr() as u64,
            (&mut unk as *mut *mut c_void) as u64,
            0,
        ) < 0
            || unk.is_null()
        {
            return E_FAIL;
        }
        let mut bag: *mut c_void = null_mut();
        let hr = com_call_qi(unk, &IID_IPROPERTY_BAG, &mut bag);
        com_call_release(unk);
        if hr < 0 || bag.is_null() {
            return E_FAIL;
        }
        let key_w = to_wide_z("ExplicitProgid");
        let mut var = VariantGuard::zeroed();
        var.set_vt(VT_BSTR);
        if com_call_slot(
            bag,
            3,
            key_w.as_ptr() as u64,
            var.as_mut_ptr() as u64,
            0,
        ) >= 0
        {
            let bstr = var.0.as_ptr().add(8).cast::<LPCWSTR>().read_unaligned();
            if let Ok(s) = read_wide_string_checked(bstr, 260) {
                *ComObj::inner(this).updated_progid.lock().unwrap() = s;
            }
        }
        if ComObj::inner(this).set_success_flag {
            let ok_w = to_wide_z("ExplicitAssociationSuccessful");
            let mut ok_var = VariantGuard::zeroed();
            ok_var.set_vt(VT_BOOL);
            ok_var.0[8..10].copy_from_slice(&(-1i16).to_le_bytes());
            let _ = com_call_slot(
                bag,
                4,
                ok_w.as_ptr() as u64,
                ok_var.as_mut_ptr() as u64,
                0,
            );
        }
        com_call_release(bag);
        S_OK
    }
    unsafe extern "win64" fn msi_unused(_: *mut ComObj<MockShellItem>) -> HRESULT {
        E_NOTIMPL
    }
    fn mock_item_new(attrs: u32, handler_id: &str, set_success: bool, prop_val: &str) -> *mut c_void {
        let vtbl = register_vtable_once(&MOCK_ITEM_VTBL, || {
            [
                msi_qi as *const () as usize,
                com_add_ref::<MockShellItem> as *const () as usize,
                com_release::<MockShellItem> as *const () as usize,
                msi_bind as *const () as usize,
                msi_unused as *const () as usize,
                msi_unused as *const () as usize,
                msi_get_attrs as *const () as usize,
                msi_unused as *const () as usize,
                msi_unused as *const () as usize,
                msi_unused as *const () as usize,
                msi_get_ps_for_keys as *const () as usize,
                msi_unused as *const () as usize,
                msi_update as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            MockShellItem {
                attrs,
                handler_id: handler_id.to_owned(),
                set_success_flag: set_success,
                updated_progid: Mutex::new(String::new()),
                prop_val: prop_val.to_owned(),
            },
        )
        .cast()
    }

    #[test]
    fn make_destination_item_explorer_and_handler_binding() {
        unsafe {
            // Fast-path Explorer AppID returns S_OK with NULL out pointer.
            let explorer_w = to_wide_z(EXPLORER_RECENT_APP_ID);
            let mut out_id: LPWSTR = 0x1234usize as LPWSTR;
            assert_eq!(
                STORAGE_MakeDestinationItem(
                    null_mut(),
                    null_mut(),
                    explorer_w.as_ptr(),
                    0,
                    null(),
                    0,
                    &mut out_id,
                ),
                S_OK
            );
            assert!(out_id.is_null());

            // Missing AppID and missing resolver -> E_INVALIDARG.
            let item = mock_item_new(SFGAO_CANLINK, "Contoso.DemoApp", true, "TitleVal");
            assert_eq!(
                STORAGE_MakeDestinationItem(item, null_mut(), null(), 0, null(), 0, null_mut()),
                E_INVALIDARG
            );

            // Matching AppID -> binds ExplicitProgid -> IShellItem2::Update -> returns AppID.
            let app_w = to_wide_z("Contoso.DemoApp");
            let mut unaligned = [0u8; 16];
            let out_ptr = unaligned.as_mut_ptr().add(3).cast::<LPWSTR>();
            assert_eq!(
                STORAGE_MakeDestinationItem(
                    item,
                    null_mut(),
                    app_w.as_ptr(),
                    42,
                    null(),
                    0,
                    out_ptr,
                ),
                S_OK
            );
            let ret_ptr = out_ptr.read_unaligned();
            assert!(!ret_ptr.is_null());
            let ret_s = read_wide_string_checked(ret_ptr, 128).unwrap();
            assert_eq!(ret_s, "Contoso.DemoApp");
            CoTaskMemFree(ret_ptr.cast());
            let updated = ComObj::inner(item.cast::<ComObj<MockShellItem>>())
                .updated_progid
                .lock()
                .unwrap()
                .clone();
            assert_eq!(updated, "Contoso.DemoApp");
            com_call_release(item);

            // Missing ExplicitAssociationSuccessful -> 0x80040F03.
            let item_fail = mock_item_new(SFGAO_CANLINK, "Contoso.DemoApp", false, "");
            assert_eq!(
                STORAGE_MakeDestinationItem(
                    item_fail,
                    null_mut(),
                    app_w.as_ptr(),
                    0,
                    null(),
                    0,
                    null_mut(),
                ),
                DESTS_E_NO_MATCHING_ASSOC_HANDLER
            );
            com_call_release(item_fail);

            // Non-linkable item -> 0x80040F04.
            let item_nolink = mock_item_new(0, "Contoso.DemoApp", true, "");
            assert_eq!(
                STORAGE_MakeDestinationItem(
                    item_nolink,
                    null_mut(),
                    app_w.as_ptr(),
                    0,
                    null(),
                    0,
                    null_mut(),
                ),
                DESTS_E_NORECDOCS
            );
            com_call_release(item_nolink);

            // IApplicationResolver::GetAppIDForProcess (slot 6) + folder destination path.
            struct MockResolver {
                resolved: String,
            }
            static MOCK_RES_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
            unsafe extern "win64" fn mres_qi(
                this: *mut ComObj<MockResolver>,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                write_null_out(ppv);
                let Some(iid) = read_guid(riid) else {
                    return E_POINTER;
                };
                if iid == IID_IUnknown || iid == IID_IAPPLICATION_RESOLVER {
                    com_add_ref(this);
                    ppv.write_unaligned(this.cast());
                    S_OK
                } else {
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn mres_unused(_: *mut ComObj<MockResolver>) -> HRESULT {
                E_NOTIMPL
            }
            unsafe extern "win64" fn mres_get_appid_for_proc(
                this: *mut ComObj<MockResolver>,
                _pid: u32,
                out_id: *mut LPWSTR,
                _a: *mut c_void,
                _b: *mut c_void,
                _c: *mut c_void,
            ) -> HRESULT {
                let Ok(p) = alloc_cotask_wide(&ComObj::inner(this).resolved) else {
                    return E_OUTOFMEMORY;
                };
                out_id.write_unaligned(p);
                S_OK
            }
            let res_vtbl = register_vtable_once(&MOCK_RES_VTBL, || {
                [
                    mres_qi as *const () as usize,
                    com_add_ref::<MockResolver> as *const () as usize,
                    com_release::<MockResolver> as *const () as usize,
                    mres_unused as *const () as usize,
                    mres_unused as *const () as usize,
                    mres_unused as *const () as usize,
                    mres_get_appid_for_proc as *const () as usize,
                ]
            });
            let resolver: *mut c_void = ComObj::new(
                res_vtbl,
                MockResolver {
                    resolved: "Contoso.ResolvedApp".to_owned(),
                },
            )
            .cast();

            // Resolve AppID from resolver for a file item (flags = 0x8 bypasses assoc check).
            let file_item = mock_item_new(SFGAO_CANLINK, "", true, "");
            let mut resolved_out: LPWSTR = null_mut();
            assert_eq!(
                STORAGE_MakeDestinationItem(
                    file_item,
                    resolver,
                    null(),
                    1234,
                    null(),
                    0x8,
                    &mut resolved_out,
                ),
                S_OK
            );
            assert_eq!(
                read_wide_string_checked(resolved_out, 128).unwrap(),
                "Contoso.ResolvedApp"
            );
            CoTaskMemFree(resolved_out.cast());
            com_call_release(file_item);

            // Folder item with explorer.exe process resolves via DetermineFolderDestinationParentAppID.
            let folder_item = mock_item_new(SFGAO_FOLDER | 0x4000_0000, "", true, "");
            let exp_proc = to_wide_z(r"C:\Windows\explorer.exe");
            let mut folder_app: LPWSTR = null_mut();
            assert_eq!(
                STORAGE_MakeDestinationItem(
                    folder_item,
                    resolver,
                    null(),
                    1234,
                    exp_proc.as_ptr(),
                    0,
                    &mut folder_app,
                ),
                S_OK
            );
            assert_eq!(
                read_wide_string_checked(folder_app, 128).unwrap(),
                EXPLORER_APP_ID
            );
            CoTaskMemFree(folder_app.cast());
            com_call_release(folder_item);
            com_call_release(resolver);
        }
    }

    #[test]
    fn test_hooks_2001_2005_2008() {
        unsafe {
            // #2001 TestHook_CShellItem_GetProperty (with unaligned PROPERTYKEY + PROPVARIANT).
            let item = mock_item_new(SFGAO_CANLINK, "", true, "HookPropValue");
            let mut key_buf = [0u8; 32];
            key_buf.as_mut_ptr().add(1).cast::<PropertyKey>().write_unaligned(PKEY_TEST_PROP);
            let mut pv_buf = [0u8; 32];
            let pv_ptr = pv_buf.as_mut_ptr().add(1);
            assert_eq!(
                test_hook_cshellitem_get_property(
                    item,
                    key_buf.as_ptr().add(1).cast::<PropertyKey>(),
                    pv_ptr,
                ),
                S_OK
            );
            assert_eq!(pv_ptr.cast::<u16>().read_unaligned(), 31);
            let str_ptr = pv_ptr.add(8).cast::<LPCWSTR>().read_unaligned();
            assert_eq!(read_wide_string_checked(str_ptr, 64).unwrap(), "HookPropValue");
            PropVariantClear(pv_ptr);
            assert_eq!(
                test_hook_cshellitem_get_property(null_mut(), &PKEY_TEST_PROP, pv_ptr),
                E_INVALIDARG
            );
            assert_eq!(
                test_hook_cshellitem_get_property(item, null(), pv_ptr),
                E_POINTER
            );
            com_call_release(item);

            // #2005 TestHook_QueryFeatureState (unaligned outState).
            let mut state_buf = [0u8; 8];
            let state_ptr = state_buf.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                test_hook_query_feature_state(FEATURE_POWERSHELL_REPLACE_CMD_A, state_ptr),
                TRUE
            );
            assert_eq!(state_ptr.read_unaligned(), 2);
            assert_eq!(
                test_hook_query_feature_state(FEATURE_POWERSHELL_REPLACE_CMD_B, state_ptr),
                TRUE
            );
            assert_eq!(state_ptr.read_unaligned(), 2);
            assert_eq!(test_hook_query_feature_state(0x1234_5678, state_ptr), FALSE);
            assert_eq!(state_ptr.read_unaligned(), 1);
            assert_eq!(
                test_hook_query_feature_state(FEATURE_POWERSHELL_REPLACE_CMD_A, null_mut()),
                FALSE
            );

            // #2008 TestHook_IsDeferredPrecreateAllowed (isolated HKCU + HKLM).
            let _guard = recent_test_lock().lock().unwrap_or_else(|e| e.into_inner());
            let _hkcu = IsolatedHive::new(HKCU);
            let _hklm = IsolatedHive::new(HKLM);
            let sub_w = to_wide_z(KNOWN_FOLDER_SETTINGS_KEY);
            let val_w = to_wide_z(ALLOW_DEFERRED_PRECREATE_VALUE);
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKCU,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ_WRITE,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let _ = RegDeleteValueW(hkey, val_w.as_ptr());
            assert_eq!(test_hook_is_deferred_precreate_allowed(), 0);
            let one = 1u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(hkey, val_w.as_ptr(), 0, REG_DWORD, one.as_ptr(), 4),
                err::ERROR_SUCCESS
            );
            assert_eq!(test_hook_is_deferred_precreate_allowed(), 1);
            let zero = 0u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(hkey, val_w.as_ptr(), 0, REG_DWORD, zero.as_ptr(), 4),
                err::ERROR_SUCCESS
            );
            assert_eq!(test_hook_is_deferred_precreate_allowed(), 0);
            let _ = RegCloseKey(hkey);
        }
    }

    #[test]
    fn task_add_doc_private_ownership_and_cas_single_run() {
        assert_eq!(
            std::mem::size_of::<[UnsafeCell<usize>; TASK_IFACE_COUNT]>(),
            TASK_IFACE_COUNT * std::mem::size_of::<usize>()
        );
        unsafe {
            let pid = GetCurrentProcessId();
            let tiny = [0u8; 8];
            let h = SHAllocShared(tiny.as_ptr().cast(), tiny.len() as u32, pid);
            assert!(!h.is_null());
            let mut task: *mut c_void = null_mut();
            assert_eq!(CTaskAddDoc_Create(h, pid, &mut task), S_OK);
            assert!(!task.is_null());

            // 1. Forged stack stub copying live vtables is rejected without dereferencing forged state.
            let mut forged = [0usize; TASK_IFACE_COUNT];
            std::ptr::copy_nonoverlapping(task.cast::<usize>(), forged.as_mut_ptr(), TASK_IFACE_COUNT);
            let f_run = forged.as_mut_ptr().cast::<c_void>();
            let f_sp = forged.as_mut_ptr().add(TaskFace::ServiceProvider as usize).cast::<c_void>();
            let f_qc = forged.as_mut_ptr().add(TaskFace::QueryContinue as usize).cast::<c_void>();
            let f_cancel = forged.as_mut_ptr().add(TaskFace::CancelEvent as usize).cast::<c_void>();
            let f_test = forged.as_mut_ptr().add(TaskFace::TestTask as usize).cast::<c_void>();
            let mut out: *mut c_void = null_mut();
            let mut ev: HANDLE = null_mut();
            assert_eq!(task_qi(f_run, &IID_IUnknown, &mut out), E_INVALIDARG);
            assert_eq!(task_add_ref(f_run), 0);
            assert_eq!(task_release(f_run), 0);
            assert_eq!(task_run(f_run), E_INVALIDARG);
            assert_eq!(task_kill(f_run, FALSE), E_INVALIDARG);
            assert_eq!(task_suspend(f_run), E_INVALIDARG);
            assert_eq!(task_resume(f_run), E_INVALIDARG);
            assert_eq!(task_is_running(f_run), IRTIR_TASK_NOT_RUNNING);
            assert_eq!(
                sp_query_service(f_sp, &IID_IQUERY_CONTINUE, &IID_IQUERY_CONTINUE, &mut out),
                E_INVALIDARG
            );
            assert_eq!(qc_query_continue(f_qc), E_INVALIDARG);
            assert_eq!(cancel_get_event(f_cancel, &mut ev), E_INVALIDARG);
            assert_eq!(test_task(f_test), E_INVALIDARG);

            // 2. Cross-interface pointer confusion rejected cleanly.
            let mut sp: *mut c_void = null_mut();
            assert_eq!(com_call_qi(task, &IID_ISERVICE_PROVIDER, &mut sp), S_OK);
            assert_eq!(task_run(sp), E_INVALIDARG);
            assert_eq!(task_release(sp), 0);
            assert_eq!(
                sp_query_service(task, &IID_IQUERY_CONTINUE, &IID_IQUERY_CONTINUE, &mut out),
                E_INVALIDARG
            );
            assert_eq!(test_task(task), E_INVALIDARG);
            assert_eq!(sp_release(sp), 1);

            // 3. Tampering with live vtable slot rejects dispatch; Release still retires cleanly.
            let orig_vtbl = task.cast::<usize>().read_unaligned();
            task.cast::<usize>().write_unaligned(0x1000);
            assert_eq!(task_run(task), E_INVALIDARG);
            assert_eq!(task_add_ref(task), 0);
            task.cast::<usize>().write_unaligned(orig_vtbl);

            // 4. CAS single run across ITestRunnableTask::TestTask and IRunnableTask::Run.
            let mut test_if: *mut c_void = null_mut();
            assert_eq!(com_call_qi(task, &IID_ITEST_RUNNABLE_TASK, &mut test_if), S_OK);
            assert_eq!(test_task(test_if), S_OK);
            assert_eq!(task_is_running(task), IRTIR_TASK_FINISHED);
            assert_eq!(task_run(task), E_FAIL);
            assert_eq!(test_task(test_if), E_FAIL);
            assert!(SHLockShared(h, pid).is_null());

            // 5. Reentrant/pinned Release safety + stale `this` rejection + double-Release safety.
            let active_pin = pin_task(task, TaskFace::Runnable).expect("live task pin");
            assert_eq!(test_release(test_if), 1);
            assert_eq!(task_release(task), 0);
            // Entry is immediately retired from registry, while `active_pin` keeps state alive.
            assert_eq!(active_pin.state.load(Ordering::Acquire), IRTIR_TASK_FINISHED);
            assert_eq!(task_release(task), 0);
            assert_eq!(task_add_ref(task), 0);
            assert_eq!(task_run(task), E_INVALIDARG);
            assert_eq!(task_qi(task, &IID_IUnknown, &mut out), E_INVALIDARG);
            drop(active_pin);

            // 6. Concurrent CAS single-run contention across 4 threads: exactly one S_OK.
            let h2 = SHAllocShared(tiny.as_ptr().cast(), tiny.len() as u32, pid);
            assert!(!h2.is_null());
            let mut task2: *mut c_void = null_mut();
            assert_eq!(CTaskAddDoc_Create(h2, pid, &mut task2), S_OK);
            let barrier = Arc::new(Barrier::new(4));
            let task2_addr = task2 as usize;
            let mut handles_vec = Vec::new();
            for _ in 0..4 {
                assert!(task_add_ref(task2) >= 2);
                let b = Arc::clone(&barrier);
                handles_vec.push(std::thread::spawn(move || {
                    b.wait();
                    let hr = task_run(task2_addr as *mut c_void);
                    task_release(task2_addr as *mut c_void);
                    hr
                }));
            }
            let results: Vec<HRESULT> = handles_vec.into_iter().map(|t| t.join().unwrap()).collect();
            assert_eq!(results.iter().filter(|&&hr| hr == S_OK).count(), 1);
            assert!(results.iter().all(|&hr| hr == S_OK || hr == S_FALSE || hr == E_FAIL));
            assert_eq!(task_is_running(task2), IRTIR_TASK_FINISHED);
            assert_eq!(task_release(task2), 0);
        }
    }

    #[test]
    fn task_add_doc_packet_bounds_identity_and_registry_hardening() {
        let _guard = recent_test_lock().lock().unwrap_or_else(|e| e.into_inner());
        let _hkcu = IsolatedHive::new(HKCU);
        let _hklm = IsolatedHive::new(HKLM);
        let recent_dir = r"Q:\Persist171Hardened";
        let mount = temp_mount(recent_dir);
        unsafe {
            assert_eq!(
                SHSetKnownFolderPath(
                    &FOLDERID_RECENT,
                    0x2000,
                    null_mut(),
                    to_wide_z(recent_dir).as_ptr(),
                ),
                S_OK
            );
            let doc_win = format!(r"{recent_dir}\probe.p171bad");
            std::fs::write(mount.root.join("probe.p171bad"), b"x").unwrap();

            let pid = GetCurrentProcessId();
            let valid_pkt = build_packet(
                &doc_win,
                Some(r"C:\Apps\probe_app.exe"),
                None,
                pid,
                0,
                1,
            );

            // 1. Foreign dwProcId rejected at Create; shared handle left intact.
            let h_foreign = SHAllocShared(valid_pkt.as_ptr().cast(), valid_pkt.len() as u32, pid);
            assert!(!h_foreign.is_null());
            let mut task: *mut c_void = null_mut();
            assert_eq!(CTaskAddDoc_Create(h_foreign, pid.wrapping_add(1), &mut task), E_INVALIDARG);
            assert!(task.is_null());
            let still_mapped = SHLockShared(h_foreign, pid);
            assert!(!still_mapped.is_null());
            assert_eq!(SHUnlockShared(still_mapped), TRUE);
            assert_eq!(SHFreeShared(h_foreign, pid), TRUE);

            // 2. Non-mapping kernel handle (Event) rejected at Create and not closed.
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());
            assert_eq!(CTaskAddDoc_Create(ev, pid, &mut task), E_INVALIDARG);
            assert_eq!(SetEvent(ev), TRUE);
            assert_eq!(CloseHandle(ev), TRUE);

            // 3. Closed handle before Run does not fault or touch unrelated handles.
            let h_closed = SHAllocShared(valid_pkt.as_ptr().cast(), valid_pkt.len() as u32, pid);
            assert!(!h_closed.is_null());
            assert_eq!(CTaskAddDoc_Create(h_closed, pid, &mut task), S_OK);
            assert_eq!(SHFreeShared(h_closed, pid), TRUE);
            assert_eq!(task_run(task), S_OK);
            assert_eq!(task_release(task), 0);

            let openwith_exists = |ext: &str| -> bool {
                let sub = to_wide_z(&format!(
                    r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\OpenWithList"
                ));
                let mut hk: HANDLE = null_mut();
                if RegOpenKeyExW(HKCU, sub.as_ptr(), 0, KEY_READ, &mut hk) == err::ERROR_SUCCESS {
                    let _ = RegCloseKey(hk);
                    true
                } else {
                    false
                }
            };

            // 4. Inflated hidden DWORD (SHGetSizeShared > mapping_size - 4) rejected.
            let h_inflated = SHAllocShared(valid_pkt.as_ptr().cast(), valid_pkt.len() as u32, pid);
            assert!(!h_inflated.is_null());
            let ptr_inf = SHLockShared(h_inflated, pid);
            assert!(!ptr_inf.is_null());
            ptr_inf.cast::<u8>().sub(4).cast::<u32>().write_unaligned(0x4000);
            assert_eq!(SHUnlockShared(ptr_inf), TRUE);
            assert_eq!(CTaskAddDoc_Create(h_inflated, pid, &mut task), S_OK);
            assert_eq!(task_run(task), S_OK);
            assert_eq!(task_release(task), 0);
            assert!(!openwith_exists(".p171bad"));

            // 5. Oversized mapping with small hidden DWORD: string crossing SHGetSizeShared rejected.
            let h_map = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null_mut(),
                PAGE_READWRITE,
                0,
                4096,
                null(),
            );
            assert!(!h_map.is_null());
            let view = MapViewOfFile(h_map, FILE_MAP_WRITE, 0, 0, 0);
            assert!(!view.is_null());
            // Claim hidden DWORD = PACKET_HEADER_SIZE + 8 (too short for path NUL terminator).
            let short_sz = (PACKET_HEADER_SIZE + 8) as u32;
            view.cast::<u32>().write_unaligned(short_sz);
            std::ptr::copy_nonoverlapping(
                valid_pkt.as_ptr(),
                view.cast::<u8>().add(4),
                valid_pkt.len(),
            );
            assert_eq!(UnmapViewOfFile(view), TRUE);
            assert_eq!(CTaskAddDoc_Create(h_map, pid, &mut task), S_OK);
            assert_eq!(task_run(task), S_OK);
            assert_eq!(task_release(task), 0);
            assert!(!openwith_exists(".p171bad"));

            // 6. Malformed PIDL crossing payload, forged sender_pid, and bad string offset rejected.
            let bad_pidl = [0x40u8, 0x00, 0xAA, 0xBB]; // cb=0x40 exceeds payload
            let pkt_bad_pidl = build_packet(
                &doc_win,
                Some(r"C:\Apps\probe_app.exe"),
                Some(&bad_pidl),
                pid,
                0,
                1,
            );
            let pkt_bad_sender = build_packet(
                &doc_win,
                Some(r"C:\Apps\probe_app.exe"),
                None,
                pid.wrapping_add(7),
                0,
                1,
            );
            let mut pkt_bad_off = valid_pkt.clone();
            pkt_bad_off[0x08..0x0c].copy_from_slice(&0x3FFFu32.to_le_bytes()); // proc offset past end

            for bad_pkt in [&pkt_bad_pidl, &pkt_bad_sender, &pkt_bad_off] {
                let h_bad = SHAllocShared(bad_pkt.as_ptr().cast(), bad_pkt.len() as u32, pid);
                assert!(!h_bad.is_null());
                assert_eq!(CTaskAddDoc_Create(h_bad, pid, &mut task), S_OK);
                assert_eq!(task_run(task), S_OK);
                assert_eq!(task_release(task), 0);
                assert!(!openwith_exists(".p171bad"));
            }

            // 7. Forged registry paths / traversal / excluded extensions / invalid process names rejected.
            let forged_cases = [
                (r"Q:\Persist171Hardened\..\evil.p171forg", r"C:\Apps\good.exe"),
                (r"Q:\Persist171Hardened\.p171forg", r"C:\Apps\good.exe"),
                (r"Q:\Persist171Hardened\tool.exe", r"C:\Apps\good.exe"),
                (r"Q:\Persist171Hardened\doc.p171forg", r"C:\Apps\..bad.exe"),
                (r"Q:\Persist171Hardened\doc.p171forg", r"C:\Apps\.exe"),
                (r"Q:\Persist171Hardened\doc.p171forg", r"C:\Apps\bad:name.exe"),
            ];
            for (bad_path, bad_proc) in forged_cases {
                let pkt = build_packet(bad_path, Some(bad_proc), None, pid, 0, 1);
                let h_f = SHAllocShared(pkt.as_ptr().cast(), pkt.len() as u32, pid);
                assert!(!h_f.is_null());
                assert_eq!(CTaskAddDoc_Create(h_f, pid, &mut task), S_OK);
                assert_eq!(task_run(task), S_OK);
                assert_eq!(task_release(task), 0);
            }
            assert!(!openwith_exists(".p171forg"));
            assert!(!openwith_exists(".exe"));
        }
    }

    #[test]
    fn destination_and_hook_outputs_checked_after_callbacks() {
        struct ProtectStore {
            val: String,
            protect_on_get: *mut c_void,
        }
        static PROT_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        unsafe extern "win64" fn pps_qi(
            this: *mut ComObj<ProtectStore>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            write_null_out(ppv);
            let Some(iid) = read_guid(riid) else {
                return E_POINTER;
            };
            if iid == IID_IUnknown || iid == IID_IPROPERTY_STORE {
                com_add_ref(this);
                ppv.write_unaligned(this.cast());
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn pps_unused(_: *mut ComObj<ProtectStore>) -> HRESULT {
            E_NOTIMPL
        }
        unsafe extern "win64" fn pps_get_value(
            this: *mut ComObj<ProtectStore>,
            pkey: *const PropertyKey,
            pvar: *mut u8,
        ) -> HRESULT {
            let key = pkey.read_unaligned();
            if key.fmtid != PKEY_TEST_PROP.fmtid || key.pid != PKEY_TEST_PROP.pid {
                return S_OK;
            }
            let inner = ComObj::inner(this);
            let Ok(ptr) = alloc_cotask_wide(&inner.val) else {
                return E_OUTOFMEMORY;
            };
            pvar.cast::<u16>().write_unaligned(31);
            pvar.add(8).cast::<LPWSTR>().write_unaligned(ptr);
            if !inner.protect_on_get.is_null() {
                let mut old = 0u32;
                let _ = VirtualProtect(inner.protect_on_get, 0x1000, PAGE_NOACCESS, &mut old);
            }
            S_OK
        }

        struct ProtectItem {
            protect_on_addref: *mut c_void,
            protect_on_get_val: *mut c_void,
            protect_on_attrs: *mut c_void,
        }
        static PROT_ITEM_VTBL: OnceLock<[usize; 13]> = OnceLock::new();
        unsafe extern "win64" fn pi_qi(
            this: *mut ComObj<ProtectItem>,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            write_null_out(ppv);
            let Some(iid) = read_guid(riid) else {
                return E_POINTER;
            };
            if iid == IID_IUnknown || iid == IID_IShellItem2 {
                com_add_ref(this);
                ppv.write_unaligned(this.cast());
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn pi_add_ref(this: *mut ComObj<ProtectItem>) -> u32 {
            let page = ComObj::inner(this).protect_on_addref;
            if !page.is_null() {
                let mut old = 0u32;
                let _ = VirtualProtect(page, 0x1000, PAGE_NOACCESS, &mut old);
            }
            com_add_ref(this)
        }
        unsafe extern "win64" fn pi_get_attrs(
            this: *mut ComObj<ProtectItem>,
            mask: u32,
            out: *mut u32,
        ) -> HRESULT {
            out.write_unaligned(SFGAO_CANLINK & mask);
            let page = ComObj::inner(this).protect_on_attrs;
            if !page.is_null() {
                let mut old = 0u32;
                let _ = VirtualProtect(page, 0x1000, PAGE_NOACCESS, &mut old);
            }
            S_OK
        }
        unsafe extern "win64" fn pi_get_ps_for_keys(
            this: *mut ComObj<ProtectItem>,
            _keys: *const PropertyKey,
            _ckeys: u32,
            _flags: u32,
            _riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let vtbl = register_vtable_once(&PROT_PS_VTBL, || {
                [
                    pps_qi as *const () as usize,
                    com_add_ref::<ProtectStore> as *const () as usize,
                    com_release::<ProtectStore> as *const () as usize,
                    pps_unused as *const () as usize,
                    pps_unused as *const () as usize,
                    pps_get_value as *const () as usize,
                    pps_unused as *const () as usize,
                    pps_unused as *const () as usize,
                ]
            });
            let store = ComObj::new(
                vtbl,
                ProtectStore {
                    val: "HookAfterProtect".to_owned(),
                    protect_on_get: ComObj::inner(this).protect_on_get_val,
                },
            );
            ppv.write_unaligned(store.cast());
            S_OK
        }
        unsafe extern "win64" fn pi_unused(_: *mut ComObj<ProtectItem>) -> HRESULT {
            E_NOTIMPL
        }

        let make_prot_item = |on_addref: *mut c_void, on_get: *mut c_void, on_attrs: *mut c_void| {
            let vtbl = register_vtable_once(&PROT_ITEM_VTBL, || {
                [
                    pi_qi as *const () as usize,
                    pi_add_ref as *const () as usize,
                    com_release::<ProtectItem> as *const () as usize,
                    pi_unused as *const () as usize,
                    pi_unused as *const () as usize,
                    pi_unused as *const () as usize,
                    pi_get_attrs as *const () as usize,
                    pi_unused as *const () as usize,
                    pi_unused as *const () as usize,
                    pi_unused as *const () as usize,
                    pi_get_ps_for_keys as *const () as usize,
                    pi_unused as *const () as usize,
                    pi_unused as *const () as usize,
                ]
            });
            ComObj::new(
                vtbl,
                ProtectItem {
                    protect_on_addref: on_addref,
                    protect_on_get_val: on_get,
                    protect_on_attrs: on_attrs,
                },
            )
            .cast::<c_void>()
        };

        unsafe {
            // 1. #2001 reads `pkey` BEFORE `retain_checked` invokes guest `AddRef`.
            let key_page = PageGuard::alloc();
            key_page.0.cast::<PropertyKey>().write_unaligned(PKEY_TEST_PROP);
            let mut pv = [0u8; 24];
            let item_key = make_prot_item(key_page.0, null_mut(), null_mut());
            assert_eq!(
                test_hook_cshellitem_get_property(
                    item_key,
                    key_page.0.cast::<PropertyKey>(),
                    pv.as_mut_ptr(),
                ),
                S_OK
            );
            assert_eq!(pv.as_ptr().cast::<u16>().read_unaligned(), 31);
            let s_ptr = pv.as_ptr().add(8).cast::<LPCWSTR>().read_unaligned();
            assert_eq!(read_wide_string_checked(s_ptr, 64).unwrap(), "HookAfterProtect");
            PropVariantClear(pv.as_mut_ptr());
            com_call_release(item_key);

            // 2. #2001 rejects output write when `GetValue` protects `ppropvar` to PAGE_NOACCESS.
            let pv_page = PageGuard::alloc();
            let item_pv = make_prot_item(null_mut(), pv_page.0, null_mut());
            assert_eq!(
                test_hook_cshellitem_get_property(
                    item_pv,
                    &PKEY_TEST_PROP,
                    pv_page.0.cast::<u8>(),
                ),
                E_POINTER
            );
            com_call_release(item_pv);

            // 3. STORAGE_MakeDestinationItem rechecks `ppszAppIDOut` after COM callbacks.
            let out_page = PageGuard::alloc();
            let item_dest = make_prot_item(null_mut(), null_mut(), out_page.0);
            let app_w = to_wide_z("Contoso.ProtectOut");
            assert_eq!(
                STORAGE_MakeDestinationItem(
                    item_dest,
                    null_mut(),
                    app_w.as_ptr(),
                    0,
                    null(),
                    0x8,
                    out_page.0.cast::<LPWSTR>(),
                ),
                E_POINTER
            );
            com_call_release(item_dest);
        }
    }
}
