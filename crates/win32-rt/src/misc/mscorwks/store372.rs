//! Guest-local user component store (`mscorwks.dll!GetUserStoreInternal`).
//!
//! Corroborated against retail Win64 `mscorwks.dll` and `mscorwks.pdb`:
//! - `GetUserStoreInternal` (RVA `0x2b9e30`) -> `isocom_GetUserStore` (RVA `0x2bccb0`):
//!   `HRESULT STDAPICALLTYPE GetUserStoreInternal(DWORD dwFlags, HANDLE hToken, REFIID riid, IUnknown **ppv)`.
//!   Validates `dwFlags == 0` (`E_INVALIDARG`), `ppv != NULL` (`E_POINTER`), and
//!   delegates to `CComponentStore::Create` (`0x376890`) / `Internal_QueryInterface`
//!   (`0x3765f0`) supporting `IID_IUnknown` and `IID_IStore`
//!   (`{a5c62f6d-5e3e-4cd9-b345-6b281d7a1d1e}`).
//! - `IStore` tear-off vtable (RVA `0x17880`, 23 slots `0..22`):
//!   - 0..2: `QueryInterface`, `AddRef`, `Release`
//!   - 3: `Transact` (`0x376110` -> `0x371340`): 16-byte `STORE_TXN_OPERATION`
//!     entries with jump table at `0x371c0c` (ops `20..=27`). Supports guest-local
//!     `STORE_TXN_OP_STAGE_COMPONENT` (`20`, 32-byte `STORE_STAGE_COMPONENT`,
//!     `0x301e40`) and `STORE_TXN_OP_STAGE_COMPONENT_FILE` (`23`, 40-byte
//!     `STORE_STAGE_COMPONENT_FILE`, `0x3020d0`), with dispositions `0..=3`
//!     (`ConvertDispositions`, `0x3710c0`).
//!   - 4: `BindReferenceToAssembly` (`0x378660` -> `0x377de0`, flags mask `0x1`,
//!     nonzero `cDeploySlice` returns `E_NOTIMPL` as in `CCSDirect::BindComponentReference` `0x2eae32`)
//!   - 5: `CalculateDelimiterOfDeploymentsBasedOnQuota` (`0x377d40`)
//!   - 6: `BindDefinitions` (`0x377da0`)
//!   - 7: `GetAssemblyInformation` (`0x376250` -> `0x371c30`, `dwFlags == 0`,
//!     accepts `IID_ICMS` or `IID_IDefinitionIdentity`, returns
//!     `0x800736b3` `ERROR_SXS_ASSEMBLY_NOT_FOUND` when absent)
//!   - 8: `EnumAssemblies` (`0x376270` -> `0x372050`, outer flags mask `0x7`,
//!     `IID_IEnumSTORE_ASSEMBLY` `{a5c637bf-6eaa-4e5f-b535-55299657e33e}`,
//!     `RtlEnumerateComponentStoreComponents` `0x2d65d8` rejects any nonzero flags
//!     with `E_INVALIDARG`; 7-slot vtable `0x16ae0`, 40-byte `STORE_ASSEMBLY` `0x2e4eb0`)
//!   - 9: `EnumFiles` (`0x376290` -> `0x372500`, flags mask `0x3`: `0` empty,
//!     `1` installed only, `2`/`3` all files; absent assembly returns `S_OK`
//!     with an empty enumerator; `IID_IEnumSTORE_ASSEMBLY_FILE`
//!     `{a5c6aaa3-03e4-478d-b9f5-2e45908d5e4f}`, 7-slot vtable `0x16ce8`,
//!     24-byte `STORE_ASSEMBLY_FILE` `0x2e59e0`)
//!   - 10..22: `EnumInstallationReferences`, `LockAssemblyPath`,
//!     `ReleaseAssemblyPath`, `QueryChangeID` (`0x37a550`, returns `E_NOTIMPL`
//!     in retail `mscorwks.dll`), `EnumCategories`, `EnumSubcategories`,
//!     `EnumCategoryInstances`, `GetDeploymentProperty`, `LockApplicationPath`,
//!     `ReleaseApplicationPath`, `EnumPrivateFiles`,
//!     `EnumInstallerDeploymentMetadata`,
//!     `EnumInstallerDeploymentMetadataProperties`.
//!
//! Security & containment boundaries:
//! - Strictly process-local, bounded in-memory guest store; never touches host
//!   users, host raw filesystem paths, user tokens (`hToken != NULL` returns
//!   `E_NOTIMPL`), or external RPC.
//! - File snapshots require regular files under a fixed guest mount, checked
//!   descriptor identity and a guest read-share lease. Manifest parsing uses
//!   the same parser as `CreateCMSFromXml` and `ParseManifest`.
//! - All published COM objects (`IStore`, `IEnumSTORE_ASSEMBLY`,
//!   `IEnumSTORE_ASSEMBLY_FILE`) use `PrivateComTable` with private headers; all
//!   guest COM callbacks are validated via `combase::interface::method` with no
//!   internal mutex held across reentry.

use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::kernel32::file::reserve_file_share;
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::strings::to_wide_z;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT,
    LPCWSTR, LPWSTR, S_FALSE, S_OK,
};
use std::collections::{BTreeMap, HashSet};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Corroborated IIDs, HRESULTs, flags, and bounded limits
// ---------------------------------------------------------------------------

const IID_ISTORE: Guid = guid("a5c62f6d-5e3e-4cd9-b345-6b281d7a1d1e");
const IID_IENUM_STORE_ASSEMBLY: Guid = guid("a5c637bf-6eaa-4e5f-b535-55299657e33e");
const IID_IENUM_STORE_ASSEMBLY_FILE: Guid = guid("a5c6aaa3-03e4-478d-b9f5-2e45908d5e4f");

const IID_IDEFINITION_IDENTITY: Guid = guid("587bf538-4d90-4a3c-9ef1-58a200a8a9e7");
const IID_IREFERENCE_IDENTITY: Guid = guid("6eaf5ace-7917-4f3c-b129-e046a9704766");
const IID_IENUM_IDENTITY_ATTRIBUTE: Guid = guid("9cdaae75-246e-4b00-a26d-b9aec137a3eb");
const IID_IDEFINITION_APPID: Guid = guid("d91e12d8-98ed-47fa-9936-39421283d59b");
const IID_IENUM_DEFINITION_IDENTITY: Guid = guid("f3549d9c-fc73-4793-9c00-1cd204254c0c");
const IID_ICMS: Guid = guid("a504e5b0-8ccf-4cb4-9902-c9d1b9abd033");
const IID_ISTREAM: Guid = guid("0000000c-0000-0000-c000-000000000046");
const E_SXS_ASSEMBLY_NOT_FOUND: HRESULT = 0x8007_36B3u32 as i32;
const E_INTERNAL_ERROR: HRESULT = 0x8007_054Fu32 as i32;
const E_SXS_MANIFEST_PARSE_ERROR: HRESULT = 0x8007_36B6u32 as i32;

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_SHARE_DELETE: u32 = 0x0000_0004;
// Verified STORE_TXN_OPERATION_TYPE values (mscorwks.dll 0x3716e3 / 0x371c0c).
const STORE_TXN_OP_STAGE_COMPONENT: u32 = 20;
const STORE_TXN_OP_PIN_DEPLOYMENT: u32 = 21;
const STORE_TXN_OP_UNPIN_DEPLOYMENT: u32 = 22;
const STORE_TXN_OP_STAGE_COMPONENT_FILE: u32 = 23;
const STORE_TXN_OP_INSTALL_DEPLOYMENT: u32 = 24;
const STORE_TXN_OP_UNINSTALL_DEPLOYMENT: u32 = 25;
const STORE_TXN_OP_SET_DEPLOYMENT_METADATA: u32 = 26;
const STORE_TXN_OP_SCAVENGE: u32 = 27;

// Verified STAGE_COMPONENT / STAGE_COMPONENT_FILE dispositions (0x371181, 0x3dc5b0, 0x3de41e).
const DISPOSITION_FAILED: u32 = 0;
const DISPOSITION_INSTALLED: u32 = 1;
const DISPOSITION_REFRESHED: u32 = 2;
const DISPOSITION_ALREADY_INSTALLED: u32 = 3;

// EnumFiles flags (0x37268b) and file status flags (0x2e5a48).
const STORE_ENUM_FILES_FLAG_INCLUDE_INSTALLED: u32 = 0x1;
const STORE_ENUM_FILES_FLAG_INCLUDE_MISSING: u32 = 0x2;
const STORE_ASSEMBLY_FILE_STATUS_PRESENT: u32 = 0x1;

// Bounded process-local resource caps.
const MAX_LIVE_STORES: usize = 128;
const MAX_LIVE_ENUMS: usize = 256;
const MAX_COMPONENTS: usize = 64;
const MAX_FILES_PER_COMPONENT: usize = 64;
const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_STAGED_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_STORE_BYTES: usize = 16 * 1024 * 1024;
const MAX_TXN_OPS: usize = 64;
const MAX_APP_PATH_ITEMS: usize = 32;
const MAX_IDENTITY_ATTRS: usize = 64;
const MAX_ENUM_FILE_RETRIES: usize = 8;
const MAX_STR_CHARS: usize = 32768;

// ---------------------------------------------------------------------------
// Corroborated Win64 ABI layouts
// ---------------------------------------------------------------------------

/// `STORE_TXN_OPERATION` (16 bytes on Win64; `IStore_Transact` stride `0x10` at `0x37199e`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct StoreTxnOperation {
    pub operation: u32,
    pub _pad: u32,
    pub data: *const c_void,
}

/// `STORE_STAGE_COMPONENT` (32 bytes on Win64; verified in `ConvertIn` `0x301e40`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct StoreStageComponent {
    pub cb_size: u32,
    pub dw_flags: u32,
    pub p_application: *mut c_void,
    pub p_component: *mut c_void,
    pub psz_manifest_path: LPCWSTR,
}

/// `STORE_STAGE_COMPONENT_FILE` (40 bytes on Win64; verified in `ConvertIn` `0x3020d0`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct StoreStageComponentFile {
    pub cb_size: u32,
    pub dw_flags: u32,
    pub p_application: *mut c_void,
    pub p_component: *mut c_void,
    pub psz_component_rel_path: LPCWSTR,
    pub psz_source_file_path: LPCWSTR,
}

/// `STORE_ASSEMBLY` (40 bytes on Win64; verified in `CopyOut` `0x2e4eb0` and `Next` `0x368bda`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct StoreAssembly {
    pub status: u32,
    pub _pad: u32,
    pub definition_identity: *mut c_void,
    pub manifest_path: LPWSTR,
    pub assembly_size: u64,
    pub change_id: u64,
}

/// `STORE_ASSEMBLY_FILE` (24 bytes on Win64; verified in `CopyOut` `0x2e59e0` and `Next` `0x36b9f7`).
#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct StoreAssemblyFile {
    pub cb_size: u32,
    pub dw_flags: u32,
    pub psz_file_name: LPWSTR,
    pub dw_file_status_flags: u32,
    pub _pad: u32,
}

/// `IDENTITY_ATTRIBUTE` (24 bytes on Win64; `IEnumIDENTITY_ATTRIBUTE::Next`).
#[repr(C)]
#[derive(Clone, Copy)]
struct IdentityAttribute {
    psz_namespace: LPCWSTR,
    psz_name: LPCWSTR,
    psz_value: LPCWSTR,
}

const _: () = assert!(size_of::<IdentityAttribute>() == 24);

const _: () = assert!(size_of::<StoreTxnOperation>() == 16);
const _: () = assert!(offset_of!(StoreTxnOperation, operation) == 0);
const _: () = assert!(offset_of!(StoreTxnOperation, data) == 8);

const _: () = assert!(size_of::<StoreStageComponent>() == 32);
const _: () = assert!(offset_of!(StoreStageComponent, cb_size) == 0);
const _: () = assert!(offset_of!(StoreStageComponent, dw_flags) == 4);
const _: () = assert!(offset_of!(StoreStageComponent, p_application) == 8);
const _: () = assert!(offset_of!(StoreStageComponent, p_component) == 16);
const _: () = assert!(offset_of!(StoreStageComponent, psz_manifest_path) == 24);

const _: () = assert!(size_of::<StoreStageComponentFile>() == 40);
const _: () = assert!(offset_of!(StoreStageComponentFile, cb_size) == 0);
const _: () = assert!(offset_of!(StoreStageComponentFile, dw_flags) == 4);
const _: () = assert!(offset_of!(StoreStageComponentFile, p_application) == 8);
const _: () = assert!(offset_of!(StoreStageComponentFile, p_component) == 16);
const _: () = assert!(offset_of!(StoreStageComponentFile, psz_component_rel_path) == 24);
const _: () = assert!(offset_of!(StoreStageComponentFile, psz_source_file_path) == 32);

const _: () = assert!(size_of::<StoreAssembly>() == 40);
const _: () = assert!(offset_of!(StoreAssembly, status) == 0);
const _: () = assert!(offset_of!(StoreAssembly, definition_identity) == 8);
const _: () = assert!(offset_of!(StoreAssembly, manifest_path) == 16);
const _: () = assert!(offset_of!(StoreAssembly, assembly_size) == 24);
const _: () = assert!(offset_of!(StoreAssembly, change_id) == 32);

const _: () = assert!(size_of::<StoreAssemblyFile>() == 24);
const _: () = assert!(offset_of!(StoreAssemblyFile, cb_size) == 0);
const _: () = assert!(offset_of!(StoreAssemblyFile, dw_flags) == 4);
const _: () = assert!(offset_of!(StoreAssemblyFile, psz_file_name) == 8);
const _: () = assert!(offset_of!(StoreAssemblyFile, dw_file_status_flags) == 16);

// ---------------------------------------------------------------------------
// Bounded process-local store state & PrivateComTables
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct IdentityRecord {
    // Keyed by lowercased null-namespace attribute name -> display value.
    attrs: BTreeMap<String, String>,
}

impl IdentityRecord {
    fn name(&self) -> Option<&str> {
        self.attrs
            .get("name")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    fn canonical_key(&self) -> String {
        let mut parts = Vec::with_capacity(self.attrs.len());
        for (k, v) in &self.attrs {
            parts.push(format!(
                "{}:{k}{}:{}",
                k.len(),
                v.len(),
                v.to_ascii_lowercase()
            ));
        }
        parts.join(",")
    }

    fn matches_reference(&self, reference: &IdentityRecord) -> bool {
        if reference.attrs.is_empty() {
            return false;
        }
        for (k, ref_val) in &reference.attrs {
            let Some(def_val) = self.attrs.get(k) else {
                return false;
            };
            if !def_val.eq_ignore_ascii_case(ref_val) {
                return false;
            }
        }
        true
    }
}

#[derive(Clone)]
struct StagedFile {
    display_name: String,
    present: bool,
    bytes: Vec<u8>,
}

#[derive(Clone)]
struct StagedComponent {
    identity: IdentityRecord,
    manifest_bytes: Vec<u8>,
    // Keyed by lowercased normalized relative file path.
    files: BTreeMap<String, StagedFile>,
}

impl StagedComponent {
    fn total_bytes(&self) -> usize {
        let mut sum = self.manifest_bytes.len();
        for f in self.files.values() {
            sum = sum.saturating_add(f.bytes.len());
        }
        sum
    }
}

#[derive(Default)]
struct UserStoreState {
    components: BTreeMap<String, StagedComponent>,
    total_bytes: usize,
}

struct StoreHandle {
    store: Arc<Mutex<UserStoreState>>,
}

struct EnumAssembliesState {
    items: Vec<IdentityRecord>,
    pos: Mutex<usize>,
}

struct EnumFilesState {
    items: Vec<(String, bool)>,
    pos: Mutex<usize>,
}

static SHARED_USER_STORE: LazyLock<Arc<Mutex<UserStoreState>>> =
    LazyLock::new(|| Arc::new(Mutex::new(UserStoreState::default())));

static LIVE_STORES: LazyLock<PrivateComTable<StoreHandle>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_STORES));

static LIVE_ENUM_ASSEMBLIES: LazyLock<PrivateComTable<EnumAssembliesState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_ENUMS));

static LIVE_ENUM_FILES: LazyLock<PrivateComTable<EnumFilesState>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_ENUMS));

// ---------------------------------------------------------------------------
// Checked guest memory, aliasing, and validated COM helpers
// ---------------------------------------------------------------------------

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

fn overlaps_own_com_header(addr: usize, len: usize) -> bool {
    LIVE_STORES.overlaps_any(addr, len)
        || LIVE_ENUM_ASSEMBLIES.overlaps_any(addr, len)
        || LIVE_ENUM_FILES.overlaps_any(addr, len)
}

#[inline]
fn readable_range(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    addr != 0 && addr.checked_add(len).is_some() && inaccessible(addr, len, false).is_none()
}

#[inline]
fn writable_range(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    addr != 0
        && addr.checked_add(len).is_some()
        && !overlaps_own_com_header(addr, len)
        && inaccessible(addr, len, true).is_none()
}

#[inline]
fn writable_out_ptr(ppv: *mut *mut c_void) -> bool {
    writable_range(ppv as usize, size_of::<*mut c_void>())
}

struct OutputSpan(crate::heap::OutputSpan);

impl OutputSpan {
    unsafe fn capture(addr: usize, len: usize) -> Option<Self> {
        crate::heap::OutputSpan::capture(addr, len, writable_range).map(Self)
    }

    fn publish(&self, other: Option<&Self>, write: impl FnOnce()) -> bool {
        self.0.publish(other.map(|out| &out.0), write)
    }
}

unsafe fn read_guid_checked(p: *const Guid) -> Result<Guid, HRESULT> {
    if !readable_range(p as usize, size_of::<Guid>()) {
        return Err(E_POINTER);
    }
    Ok(p.read_unaligned())
}

unsafe fn read_wide_required(p: LPCWSTR) -> Result<String, HRESULT> {
    if p.is_null() {
        return Err(E_POINTER);
    }
    read_terminated_text(p as usize, true, MAX_STR_CHARS).map_err(|_| E_POINTER)
}

unsafe fn zero_optional_out<T: Copy>(ptr: *mut T, zero: T) {
    if let Some(out) = OutputSpan::capture(ptr as usize, size_of::<T>()) {
        let _ = out.publish(None, || ptr.write_unaligned(zero));
    }
}

unsafe fn alloc_cotask_wide(s: &str, avoid: &[(usize, usize)]) -> Result<(LPWSTR, usize), HRESULT> {
    let words = to_wide_z(s);
    let bytes = words.len() * 2;
    let raw = CoTaskMemAlloc(bytes);
    if raw.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let addr = raw as usize;
    if !writable_range(addr, bytes)
        || avoid.iter().any(|&(a, len)| spans_overlap(addr, bytes, a, len))
    {
        CoTaskMemFree(raw);
        return Err(E_POINTER);
    }
    let copied = {
        let Some(dst) = OutputSpan::capture(addr, bytes) else {
            CoTaskMemFree(raw);
            return Err(E_POINTER);
        };
        dst.publish(None, || {
            copy_nonoverlapping(words.as_ptr().cast::<u8>(), raw.cast::<u8>(), bytes);
        })
    };
    if !copied {
        CoTaskMemFree(raw);
        return Err(E_POINTER);
    }
    Ok((raw.cast(), bytes))
}

fn hresult_from_win32(err: u32) -> HRESULT {
    if err == 0 {
        E_FAIL
    } else if (err & 0x8000_0000) != 0 {
        err as HRESULT
    } else {
        (0x8007_0000u32 | (err & 0xFFFF)) as HRESULT
    }
}

struct OwnedCom(*mut c_void);

impl OwnedCom {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    fn into_raw(self) -> *mut c_void {
        let p = self.0;
        std::mem::forget(self);
        p
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                if let Ok(release) = validated_com_method(self.0, 2) {
                    crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

unsafe fn com_qi_checked(obj: *mut c_void, iid: &Guid) -> Result<OwnedCom, HRESULT> {
    if obj.is_null() {
        return Err(E_POINTER);
    }
    let qi = validated_com_method(obj, 0)?;
    let mut out: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        qi,
        obj as u64,
        iid as *const Guid as u64,
        &mut out as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if out.is_null() {
        return Err(E_NOINTERFACE);
    }
    validated_com_method(out, 2)?;
    Ok(OwnedCom(out))
}

// Open a regular file on a fixed guest mount with the same share arbitration
// as CreateFile. Compare the descriptor with the checked path before reading.
fn read_guest_file_bounded(
    path: &str,
    max_bytes: usize,
    allow_empty: bool,
) -> Result<Vec<u8>, HRESULT> {
    use std::io::Read;
    use std::os::fd::AsFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let denied = hresult_from_win32(5);
    let missing = hresult_from_win32(2);
    if !path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || !path.get(1..3).is_some_and(|s| s == r":\")
        || path[3..].contains(':')
    {
        return Err(E_INVALIDARG);
    }
    let full = crate::path::normalize(path);
    let root = crate::path::fixed_mount_root(&full)
        .and_then(|p| p.canonicalize().ok())
        .ok_or(denied)?;
    let target = crate::path::to_host(&full)
        .and_then(|p| p.canonicalize().ok())
        .ok_or(missing)?;
    if !target.starts_with(root) {
        return Err(denied);
    }
    let before = target.metadata().map_err(|_| missing)?;
    if !before.is_file() || before.mode() & 0o444 == 0 {
        return Err(denied);
    }
    let mut file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(target)
        .map_err(|_| denied)?;
    let meta = file.metadata().map_err(|_| denied)?;
    if (meta.dev(), meta.ino()) != (before.dev(), before.ino()) {
        return Err(denied);
    }
    let _lease = reserve_file_share(
        file.as_fd(),
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
    )
    .map_err(hresult_from_win32)?;
    if meta.len() > max_bytes as u64 {
        return Err(E_OUTOFMEMORY);
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.by_ref()
        .take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| E_FAIL)?;
    if bytes.len() > max_bytes {
        return Err(E_OUTOFMEMORY);
    }
    if !allow_empty && bytes.is_empty() {
        return Err(E_INVALIDARG);
    }
    Ok(bytes)
}

fn normalize_rel_component_path(raw: &str) -> Result<(String, String), HRESULT> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('\\')
        || trimmed.starts_with('/')
        || trimmed.contains(':')
    {
        return Err(E_INVALIDARG);
    }
    let mut segments = Vec::new();
    for seg in trimmed.split(['\\', '/']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(E_INVALIDARG);
        }
        segments.push(seg);
    }
    if segments.is_empty() {
        return Err(E_INVALIDARG);
    }
    let display = segments.join("\\");
    let key = display.to_ascii_lowercase();
    Ok((key, display))
}

// ---------------------------------------------------------------------------
// Validated COM helpers for IDefinitionIdentity / IReferenceIdentity /
// IDefinitionAppId / ICMS
// ---------------------------------------------------------------------------

/// Read attributes from any guest or builtin `IDefinitionIdentity` or
/// `IReferenceIdentity` via validated COM slot 5 (`EnumAttributes`), falling
/// back to slot 3 (`GetAttribute`) when a guest implementation returns
/// `E_NOTIMPL` for `EnumAttributes`.
unsafe fn read_identity_via_com(
    obj: *mut c_void,
    expected_iid: &Guid,
) -> Result<IdentityRecord, HRESULT> {
    let iface = com_qi_checked(obj, expected_iid)?;
    let mut attrs = BTreeMap::new();

    // Prefer slot 5 (`EnumAttributes`) so all <assemblyIdentity> attributes
    // preserved by `clr53::store_manifest` round-trip without dropping custom
    // attributes.
    let enum_attrs = validated_com_method(iface.as_ptr(), 5)?;
    let mut enum_raw: *mut c_void = null_mut();
    let hr_enum = crate::call_guest8(
        enum_attrs,
        iface.as_ptr() as u64,
        &mut enum_raw as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr_enum >= 0 {
        if enum_raw.is_null() {
            return Ok(IdentityRecord { attrs });
        }
        validated_com_method(enum_raw, 2)?;
        let enum_obj = OwnedCom(enum_raw);
        let enum_iface = com_qi_checked(enum_obj.as_ptr(), &IID_IENUM_IDENTITY_ATTRIBUTE)?;
        for i in 0..=MAX_IDENTITY_ATTRS {
            let next_fn = validated_com_method(enum_iface.as_ptr(), 3)?;
            let mut item = IdentityAttribute {
                psz_namespace: null(),
                psz_name: null(),
                psz_value: null(),
            };
            let mut fetched: usize = 0;
            let hr_next = crate::call_guest8(
                next_fn,
                enum_iface.as_ptr() as u64,
                1,
                &mut item as *mut IdentityAttribute as u64,
                &mut fetched as *mut usize as u64,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if hr_next < 0 {
                return Err(hr_next);
            }
            if fetched == 0 {
                break;
            }
            if i == MAX_IDENTITY_ATTRS || fetched != 1 {
                return Err(E_INVALIDARG);
            }
            let ns = if item.psz_namespace.is_null() {
                String::new()
            } else {
                read_terminated_text(item.psz_namespace as usize, true, MAX_STR_CHARS)
                    .map_err(|_| E_POINTER)?
            };
            let name = read_wide_required(item.psz_name)?;
            if name.is_empty() {
                return Err(E_INVALIDARG);
            }
            let key = if ns.is_empty() {
                name.to_ascii_lowercase()
            } else {
                format!("{}:{}", ns.to_ascii_lowercase(), name.to_ascii_lowercase())
            };
            if !item.psz_value.is_null() {
                let val = read_terminated_text(item.psz_value as usize, true, MAX_STR_CHARS)
                    .map_err(|_| E_POINTER)?;
                attrs.insert(key, val);
            }
            if hr_next == S_FALSE {
                break;
            }
        }
        return Ok(IdentityRecord { attrs });
    }
    if hr_enum != E_NOTIMPL {
        return Err(hr_enum);
    }

    for attr_name in [
        "Name",
        "Version",
        "Culture",
        "Language",
        "PublicKeyToken",
        "ProcessorArchitecture",
        "Type",
        "VersionScope",
    ] {
        let get_attr = validated_com_method(iface.as_ptr(), 3)?;
        let name_w = to_wide_z(attr_name);
        let mut out_w: LPWSTR = null_mut();
        let hr = crate::call_guest8(
            get_attr,
            iface.as_ptr() as u64,
            0,
            name_w.as_ptr() as u64,
            &mut out_w as *mut LPWSTR as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        if !out_w.is_null() {
            let bytes = crate::misc::combase::malloc::extent(out_w.cast()).ok_or(E_POINTER)?;
            let val = read_terminated_text(out_w as usize, true, MAX_STR_CHARS.min(bytes / 2));
            CoTaskMemFree(out_w.cast());
            let val = val.map_err(|_| E_POINTER)?;
            if !val.is_empty() {
                attrs.insert(attr_name.to_ascii_lowercase(), val);
            }
        }
    }
    Ok(IdentityRecord { attrs })
}

/// Validate an `IDefinitionAppId` and read its bounded `EnumAppPath` identities.
unsafe fn read_app_id_via_com(obj: *mut c_void) -> Result<Vec<IdentityRecord>, HRESULT> {
    let app = com_qi_checked(obj, &IID_IDEFINITION_APPID)?;
    // IDefinitionAppId slot 7 = EnumAppPath(this, IEnumDefinitionIdentity **ppEnum)
    let enum_app_path = validated_com_method(app.as_ptr(), 7)?;
    let mut enum_raw: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        enum_app_path,
        app.as_ptr() as u64,
        &mut enum_raw as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if enum_raw.is_null() {
        return Ok(Vec::new());
    }
    validated_com_method(enum_raw, 2)?;
    let enum_obj = OwnedCom(enum_raw);
    let enum_iface = com_qi_checked(enum_obj.as_ptr(), &IID_IENUM_DEFINITION_IDENTITY)?;
    let mut out = Vec::new();
    for i in 0..=MAX_APP_PATH_ITEMS {
        let next_fn = validated_com_method(enum_iface.as_ptr(), 3)?;
        let mut item_raw: *mut c_void = null_mut();
        let mut fetched: usize = 0;
        let hr_next = crate::call_guest8(
            next_fn,
            enum_iface.as_ptr() as u64,
            1,
            &mut item_raw as *mut *mut c_void as u64,
            &mut fetched as *mut usize as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr_next < 0 {
            return Err(hr_next);
        }
        if fetched == 0 || item_raw.is_null() {
            break;
        }
        validated_com_method(item_raw, 2)?;
        let item = OwnedCom(item_raw);
        if i == MAX_APP_PATH_ITEMS || fetched != 1 {
            return Err(E_INVALIDARG);
        }
        let id = read_identity_via_com(item.as_ptr(), &IID_IDEFINITION_IDENTITY)?;
        out.push(id);
        if hr_next == S_FALSE {
            break;
        }
    }
    Ok(out)
}

fn build_definition_identity(id: &IdentityRecord) -> Result<OwnedCom, HRESULT> {
    crate::misc::mscoree::isolation::create_manifest_identity(&id.attrs, true).map(OwnedCom)
}

fn parse_manifest_snapshot(
    manifest_bytes: &[u8],
) -> Result<(IdentityRecord, Vec<(String, String)>), HRESULT> {
    let (attrs, names) = super::clr53::store_manifest(manifest_bytes)?;
    let identity = IdentityRecord { attrs };
    if identity.name().is_none() {
        return Err(E_SXS_MANIFEST_PARSE_ERROR);
    }
    if names.len() > MAX_FILES_PER_COMPONENT {
        return Err(E_OUTOFMEMORY);
    }
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for name in names {
        let pair = normalize_rel_component_path(&name)?;
        if !seen.insert(pair.0.clone()) {
            return Err(E_SXS_MANIFEST_PARSE_ERROR);
        }
        files.push(pair);
    }
    Ok((identity, files))
}

unsafe fn materialize_component_interface(
    comp: &StagedComponent,
    iid: &Guid,
) -> Result<OwnedCom, HRESULT> {
    if *iid == IID_ICMS {
        let mut cms_raw: *mut c_void = null_mut();
        let hr = super::clr53::CreateCMSFromXml(
            comp.manifest_bytes.as_ptr(),
            comp.manifest_bytes.len() as u32,
            null_mut(),
            &IID_ICMS,
            &mut cms_raw,
        );
        if hr < 0 || cms_raw.is_null() {
            return Err(if hr < 0 { hr } else { E_FAIL });
        }
        validated_com_method(cms_raw, 2)?;
        Ok(OwnedCom(cms_raw))
    } else if *iid == IID_IDEFINITION_IDENTITY {
        build_definition_identity(&comp.identity)
    } else {
        Err(E_NOINTERFACE)
    }
}

// ---------------------------------------------------------------------------
// IEnumSTORE_ASSEMBLY (7 slots, {a5c637bf-6eaa-4e5f-b535-55299657e33e})
// ---------------------------------------------------------------------------

unsafe extern "win64" fn enum_asm_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_ENUM_ASSEMBLIES.query_interface(
        this,
        riid,
        ppv,
        &[IID_IENUM_STORE_ASSEMBLY],
        writable_out_ptr,
    )
}

unsafe extern "win64" fn enum_asm_add_ref(this: *mut c_void) -> u32 {
    LIVE_ENUM_ASSEMBLIES.add_ref(this)
}

unsafe extern "win64" fn enum_asm_release(this: *mut c_void) -> u32 {
    LIVE_ENUM_ASSEMBLIES.release(this).0
}

unsafe extern "win64" fn enum_asm_next(
    this: *mut c_void,
    celt: u32,
    rgelt: *mut StoreAssembly,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    let Some(state) = LIVE_ENUM_ASSEMBLIES.pin(this) else {
        return E_INVALIDARG;
    };
    // Verified in CEnumSTORE_ASSEMBLY::IEnumSTORE_ASSEMBLY_Next (0x368b25..0x368b6c):
    // pcelt_fetched is required even when celt == 1, and zeroed up front.
    let Some(fetched_out) = OutputSpan::capture(pcelt_fetched as usize, size_of::<u32>()) else {
        return E_POINTER;
    };
    if !fetched_out.publish(None, || pcelt_fetched.write_unaligned(0)) {
        return E_POINTER;
    }
    if celt > 0 && rgelt.is_null() {
        return E_INVALIDARG;
    }
    let out_bytes = match (celt as usize).checked_mul(size_of::<StoreAssembly>()) {
        Some(n) => n,
        None => return E_INVALIDARG,
    };
    if celt == 0 {
        return S_OK;
    }
    let Some(rgelt_out) = OutputSpan::capture(rgelt as usize, out_bytes) else {
        return E_POINTER;
    };
    if spans_overlap(
        rgelt as usize,
        out_bytes,
        pcelt_fetched as usize,
        size_of::<u32>(),
    ) {
        return E_INVALIDARG;
    }

    // Construction uses local allocations only. Serialize selection and
    // advancement with Skip, Reset, Clone and concurrent Next calls.
    let mut pos = state.pos.lock().unwrap_or_else(|e| e.into_inner());
    let start = (*pos).min(state.items.len());
    let take = (celt as usize).min(state.items.len() - start);
    let snapshot = &state.items[start..start + take];

    let mut built: Vec<OwnedCom> = Vec::with_capacity(snapshot.len());
    for rec in snapshot {
        match build_definition_identity(rec) {
            Ok(obj) => built.push(obj),
            Err(hr) => {
                drop(pos);
                drop(built);
                return hr;
            }
        }
    }

    let count = built.len();
    if !rgelt_out.publish(Some(&fetched_out), || {
        for (i, id_obj) in built.iter().enumerate() {
            rgelt.add(i).write_unaligned(StoreAssembly {
                status: 0,
                _pad: 0,
                definition_identity: id_obj.as_ptr(),
                manifest_path: null_mut(),
                assembly_size: 0,
                change_id: 0,
            });
        }
        pcelt_fetched.write_unaligned(count as u32);
    }) {
        drop(pos);
        drop(built);
        return E_POINTER;
    }
    *pos = start + count;
    for id_obj in built {
        let _ = id_obj.into_raw();
    }
    if count == celt as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_asm_skip(this: *mut c_void, celt: u32) -> HRESULT {
    let Some(state) = LIVE_ENUM_ASSEMBLIES.pin(this) else {
        return E_INVALIDARG;
    };
    let mut pos = state.pos.lock().unwrap_or_else(|e| e.into_inner());
    let rem = state.items.len().saturating_sub(*pos);
    if (celt as usize) <= rem {
        *pos += celt as usize;
        S_OK
    } else {
        *pos = state.items.len();
        S_FALSE
    }
}

unsafe extern "win64" fn enum_asm_reset(this: *mut c_void) -> HRESULT {
    let Some(state) = LIVE_ENUM_ASSEMBLIES.pin(this) else {
        return E_INVALIDARG;
    };
    *state.pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn enum_asm_clone(this: *mut c_void, pp_enum: *mut *mut c_void) -> HRESULT {
    let Some(output) = OutputSpan::capture(pp_enum as usize, size_of::<*mut c_void>()) else {
        return E_POINTER;
    };
    if !output.publish(None, || pp_enum.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    let Some(state) = LIVE_ENUM_ASSEMBLIES.pin(this) else {
        return E_INVALIDARG;
    };
    let cur = *state.pos.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = Arc::new(EnumAssembliesState {
        items: state.items.clone(),
        pos: Mutex::new(cur),
    });
    match LIVE_ENUM_ASSEMBLIES.alloc(enum_asm_vtable(), cloned) {
        Ok(raw) => {
            if !output.publish(None, || pp_enum.write_unaligned(raw)) {
                LIVE_ENUM_ASSEMBLIES.revoke(raw);
                return E_POINTER;
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

fn enum_asm_vtable() -> *const usize {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            enum_asm_qi as *const () as usize,
            enum_asm_add_ref as *const () as usize,
            enum_asm_release as *const () as usize,
            enum_asm_next as *const () as usize,
            enum_asm_skip as *const () as usize,
            enum_asm_reset as *const () as usize,
            enum_asm_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IEnumSTORE_ASSEMBLY_FILE (7 slots, {a5c6aaa3-03e4-478d-b9f5-2e45908d5e4f})
// ---------------------------------------------------------------------------

unsafe extern "win64" fn enum_file_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_ENUM_FILES.query_interface(
        this,
        riid,
        ppv,
        &[IID_IENUM_STORE_ASSEMBLY_FILE],
        writable_out_ptr,
    )
}

unsafe extern "win64" fn enum_file_add_ref(this: *mut c_void) -> u32 {
    LIVE_ENUM_FILES.add_ref(this)
}

unsafe extern "win64" fn enum_file_release(this: *mut c_void) -> u32 {
    LIVE_ENUM_FILES.release(this).0
}

unsafe extern "win64" fn enum_file_next(
    this: *mut c_void,
    celt: u32,
    rgelt: *mut StoreAssemblyFile,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    let Some(state) = LIVE_ENUM_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(fetched_out) = OutputSpan::capture(pcelt_fetched as usize, size_of::<u32>()) else {
        return E_POINTER;
    };
    if !fetched_out.publish(None, || pcelt_fetched.write_unaligned(0)) {
        return E_POINTER;
    }
    if celt > 0 && rgelt.is_null() {
        return E_INVALIDARG;
    }
    let out_bytes = match (celt as usize).checked_mul(size_of::<StoreAssemblyFile>()) {
        Some(n) => n,
        None => return E_INVALIDARG,
    };
    if celt == 0 {
        return S_OK;
    }
    let Some(rgelt_out) = OutputSpan::capture(rgelt as usize, out_bytes) else {
        return E_POINTER;
    };
    if spans_overlap(
        rgelt as usize,
        out_bytes,
        pcelt_fetched as usize,
        size_of::<u32>(),
    ) {
        return E_INVALIDARG;
    }

    // CoTaskMemAlloc/CoTaskMemFree invoke guest IMallocSpy callbacks. Snapshot
    // under state.pos.lock(), drop the lock across allocations and frees, and
    // re-validate object liveness, cursor position, and output spans before commit.
    for _ in 0..MAX_ENUM_FILE_RETRIES {
        let (start, snapshot): (usize, Vec<(String, bool)>) = {
            let pos = state.pos.lock().unwrap_or_else(|e| e.into_inner());
            let start = (*pos).min(state.items.len());
            let take = (celt as usize).min(state.items.len() - start);
            (start, state.items[start..start + take].to_vec())
        };

        if snapshot.is_empty() {
            if !LIVE_ENUM_FILES
                .pin(this)
                .is_some_and(|live| Arc::ptr_eq(&live, &state))
            {
                return E_INVALIDARG;
            }
            if !fetched_out.publish(None, || pcelt_fetched.write_unaligned(0)) {
                return E_POINTER;
            }
            return S_FALSE;
        }

        let mut allocs: Vec<(LPWSTR, bool)> = Vec::with_capacity(snapshot.len());
        let mut avoid: Vec<(usize, usize)> = Vec::with_capacity(snapshot.len() + 2);
        avoid.push((rgelt as usize, out_bytes));
        avoid.push((pcelt_fetched as usize, size_of::<u32>()));
        let mut alloc_err = None;
        for (name, present) in &snapshot {
            match alloc_cotask_wide(name, &avoid) {
                Ok((w, byte_len)) => {
                    avoid.push((w as usize, byte_len));
                    allocs.push((w, *present));
                }
                Err(hr) => {
                    alloc_err = Some(hr);
                    break;
                }
            }
        }
        if let Some(hr) = alloc_err {
            for (p, _) in allocs {
                CoTaskMemFree(p.cast());
            }
            return hr;
        }

        if !LIVE_ENUM_FILES
            .pin(this)
            .is_some_and(|live| Arc::ptr_eq(&live, &state))
        {
            for (p, _) in allocs {
                CoTaskMemFree(p.cast());
            }
            return E_INVALIDARG;
        }

        let commit = {
            let mut pos = state.pos.lock().unwrap_or_else(|e| e.into_inner());
            let cur = (*pos).min(state.items.len());
            if cur != start {
                Err(None)
            } else {
                let count = allocs.len();
                let published = rgelt_out.publish(Some(&fetched_out), || {
                    for (i, &(w, present)) in allocs.iter().enumerate() {
                        rgelt.add(i).write_unaligned(StoreAssemblyFile {
                            cb_size: size_of::<StoreAssemblyFile>() as u32,
                            dw_flags: 0,
                            psz_file_name: w,
                            dw_file_status_flags: if present {
                                STORE_ASSEMBLY_FILE_STATUS_PRESENT
                            } else {
                                0
                            },
                            _pad: 0,
                        });
                    }
                    pcelt_fetched.write_unaligned(count as u32);
                });
                if published {
                    *pos = start + count;
                    Ok(if count == celt as usize { S_OK } else { S_FALSE })
                } else {
                    Err(Some(E_POINTER))
                }
            }
        };

        match commit {
            Ok(hr) => return hr,
            Err(Some(hr)) => {
                for (p, _) in allocs {
                    CoTaskMemFree(p.cast());
                }
                return hr;
            }
            Err(None) => {
                for (p, _) in allocs {
                    CoTaskMemFree(p.cast());
                }
            }
        }
    }

    E_FAIL
}

unsafe extern "win64" fn enum_file_skip(this: *mut c_void, celt: u32) -> HRESULT {
    let Some(state) = LIVE_ENUM_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    let mut pos = state.pos.lock().unwrap_or_else(|e| e.into_inner());
    let rem = state.items.len().saturating_sub(*pos);
    if (celt as usize) <= rem {
        *pos += celt as usize;
        S_OK
    } else {
        *pos = state.items.len();
        S_FALSE
    }
}

unsafe extern "win64" fn enum_file_reset(this: *mut c_void) -> HRESULT {
    let Some(state) = LIVE_ENUM_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    *state.pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn enum_file_clone(this: *mut c_void, pp_enum: *mut *mut c_void) -> HRESULT {
    let Some(output) = OutputSpan::capture(pp_enum as usize, size_of::<*mut c_void>()) else {
        return E_POINTER;
    };
    if !output.publish(None, || pp_enum.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    let Some(state) = LIVE_ENUM_FILES.pin(this) else {
        return E_INVALIDARG;
    };
    let cur = *state.pos.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = Arc::new(EnumFilesState {
        items: state.items.clone(),
        pos: Mutex::new(cur),
    });
    match LIVE_ENUM_FILES.alloc(enum_file_vtable(), cloned) {
        Ok(raw) => {
            if !output.publish(None, || pp_enum.write_unaligned(raw)) {
                LIVE_ENUM_FILES.revoke(raw);
                return E_POINTER;
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

fn enum_file_vtable() -> *const usize {
    static VT: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            enum_file_qi as *const () as usize,
            enum_file_add_ref as *const () as usize,
            enum_file_release as *const () as usize,
            enum_file_next as *const () as usize,
            enum_file_skip as *const () as usize,
            enum_file_reset as *const () as usize,
            enum_file_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IStore (23 slots, {a5c62f6d-5e3e-4cd9-b345-6b281d7a1d1e})
// ---------------------------------------------------------------------------

enum PreparedTxnOp {
    StageComponent {
        key: String,
        identity: IdentityRecord,
        manifest_bytes: Vec<u8>,
        declared_files: Vec<(String, String)>,
    },
    StageComponentFile {
        component_key: String,
        rel_key: String,
        rel_display: String,
        file_bytes: Vec<u8>,
    },
}

struct CapturedStage {
    app: *mut c_void,
    component: *mut c_void,
    path: String,
    relative: Option<(String, String)>,
}

impl CapturedStage {
    unsafe fn capture(op: StoreTxnOperation) -> Result<Self, HRESULT> {
        let (app, component, path, relative) = match op.operation {
            STORE_TXN_OP_STAGE_COMPONENT => {
                let size = size_of::<StoreStageComponent>();
                if !readable_range(op.data as usize, size) {
                    return Err(E_POINTER);
                }
                let d = op.data.cast::<StoreStageComponent>().read_unaligned();
                if (d.cb_size as usize) < size || d.dw_flags != 0 {
                    return Err(E_INVALIDARG);
                }
                (d.p_application, d.p_component, d.psz_manifest_path, None)
            }
            STORE_TXN_OP_STAGE_COMPONENT_FILE => {
                let size = size_of::<StoreStageComponentFile>();
                if !readable_range(op.data as usize, size) {
                    return Err(E_POINTER);
                }
                let d = op.data.cast::<StoreStageComponentFile>().read_unaligned();
                if (d.cb_size as usize) < size || d.dw_flags != 0 {
                    return Err(E_INVALIDARG);
                }
                let relative =
                    normalize_rel_component_path(&read_wide_required(d.psz_component_rel_path)?)?;
                (
                    d.p_application,
                    d.p_component,
                    d.psz_source_file_path,
                    Some(relative),
                )
            }
            STORE_TXN_OP_PIN_DEPLOYMENT
            | STORE_TXN_OP_UNPIN_DEPLOYMENT
            | STORE_TXN_OP_INSTALL_DEPLOYMENT
            | STORE_TXN_OP_UNINSTALL_DEPLOYMENT
            | STORE_TXN_OP_SET_DEPLOYMENT_METADATA
            | STORE_TXN_OP_SCAVENGE => return Err(E_NOTIMPL),
            _ => return Err(E_INTERNAL_ERROR),
        };
        if app.is_null() {
            return Err(E_POINTER);
        }
        let path = read_wide_required(path)?;
        if path.is_empty() {
            return Err(E_INVALIDARG);
        }
        Ok(Self {
            app,
            component,
            path,
            relative,
        })
    }

    unsafe fn prepare(self, budget: &mut usize) -> Result<PreparedTxnOp, HRESULT> {
        let app = read_app_id_via_com(self.app)?;
        let component = if self.component.is_null() {
            None
        } else {
            Some(read_identity_via_com(
                self.component,
                &IID_IDEFINITION_IDENTITY,
            )?)
        };
        if let Some((rel_key, rel_display)) = self.relative {
            let target = component
                .as_ref()
                .or_else(|| app.last())
                .ok_or(E_INVALIDARG)?;
            if target.name().is_none() {
                return Err(E_INVALIDARG);
            }
            let file_bytes =
                read_guest_file_bounded(&self.path, (*budget).min(MAX_STAGED_FILE_BYTES), true)?;
            *budget -= file_bytes.len();
            Ok(PreparedTxnOp::StageComponentFile {
                component_key: target.canonical_key(),
                rel_key,
                rel_display,
                file_bytes,
            })
        } else {
            // Verified in CCSDirectTransaction::InstallPrivateComponent (0x3da499..0x3da9ff):
            // when pComponent is NULL, retail resolves expected = app_path.last(), and
            // rejects missing/mismatched identities with STATUS_INVALID_PARAMETER -> E_INVALIDARG.
            let expected = component
                .as_ref()
                .or_else(|| app.last())
                .ok_or(E_INVALIDARG)?;
            if expected.name().is_none() {
                return Err(E_INVALIDARG);
            }
            let manifest_bytes =
                read_guest_file_bounded(&self.path, (*budget).min(MAX_MANIFEST_BYTES), false)?;
            *budget -= manifest_bytes.len();
            let (identity, declared_files) = parse_manifest_snapshot(&manifest_bytes)?;
            let key = identity.canonical_key();
            if expected.canonical_key() != key {
                return Err(E_INVALIDARG);
            }
            Ok(PreparedTxnOp::StageComponent {
                key,
                identity,
                manifest_bytes,
                declared_files,
            })
        }
    }
}

unsafe extern "win64" fn istore_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    LIVE_STORES.query_interface(this, riid, ppv, &[IID_ISTORE], writable_out_ptr)
}

unsafe extern "win64" fn istore_add_ref(this: *mut c_void) -> u32 {
    LIVE_STORES.add_ref(this)
}

unsafe extern "win64" fn istore_release(this: *mut c_void) -> u32 {
    LIVE_STORES.release(this).0
}

/// Slot 3: `Transact(SIZE_T cOperation, const STORE_TXN_OPERATION *rgOperations, ULONG *rgDispositions, HRESULT *rgResults)`
unsafe extern "win64" fn istore_transact(
    this: *mut c_void,
    c_operation: usize,
    rg_operations: *const StoreTxnOperation,
    rg_dispositions: *mut u32,
    rg_results: *mut HRESULT,
) -> HRESULT {
    let Some(handle) = LIVE_STORES.pin(this) else {
        return E_INVALIDARG;
    };
    if c_operation == 0 {
        return E_INVALIDARG;
    }
    if c_operation > MAX_TXN_OPS {
        return E_OUTOFMEMORY;
    }
    let Some(op_bytes) = c_operation.checked_mul(size_of::<StoreTxnOperation>()) else {
        return E_INVALIDARG;
    };
    let Some(u32_bytes) = c_operation.checked_mul(size_of::<u32>()) else {
        return E_INVALIDARG;
    };
    let outputs_overlap = !rg_dispositions.is_null()
        && !rg_results.is_null()
        && spans_overlap(
            rg_dispositions as usize,
            u32_bytes,
            rg_results as usize,
            u32_bytes,
        );

    // Snapshot operation descriptors before zeroing output arrays (handles aliasing).
    if rg_operations.is_null() || !readable_range(rg_operations as usize, op_bytes) {
        if !outputs_overlap {
            if let Some(disp_out) = OutputSpan::capture(rg_dispositions as usize, u32_bytes) {
                let _ = disp_out.publish(None, || {
                    for i in 0..c_operation {
                        rg_dispositions.add(i).write_unaligned(DISPOSITION_FAILED);
                    }
                });
            }
            if let Some(result_out) = OutputSpan::capture(rg_results as usize, u32_bytes) {
                let _ = result_out.publish(None, || {
                    for i in 0..c_operation {
                        rg_results.add(i).write_unaligned(S_FALSE);
                    }
                });
            }
        }
        return E_POINTER;
    }
    let mut ops = Vec::with_capacity(c_operation);
    for i in 0..c_operation {
        ops.push(rg_operations.add(i).read_unaligned());
    }

    if outputs_overlap {
        return E_INVALIDARG;
    }
    let Some(disp_out) = OutputSpan::capture(rg_dispositions as usize, u32_bytes) else {
        if let Some(result_out) = OutputSpan::capture(rg_results as usize, u32_bytes) {
            let _ = result_out.publish(None, || {
                for i in 0..c_operation {
                    rg_results.add(i).write_unaligned(S_FALSE);
                }
            });
        }
        return E_POINTER;
    };
    let Some(result_out) = OutputSpan::capture(rg_results as usize, u32_bytes) else {
        let _ = disp_out.publish(None, || {
            for i in 0..c_operation {
                rg_dispositions.add(i).write_unaligned(DISPOSITION_FAILED);
            }
        });
        return E_POINTER;
    };
    let fail = |idx: usize, hr| {
        if disp_out.publish(Some(&result_out), || {
            for i in 0..c_operation {
                rg_dispositions.add(i).write_unaligned(DISPOSITION_FAILED);
                rg_results
                    .add(i)
                    .write_unaligned(if i == idx { hr } else { S_FALSE });
            }
        }) {
            hr
        } else {
            E_POINTER
        }
    };
    // Snapshot every indirect descriptor and string before output initialization
    // or the first QueryInterface callback can modify the remaining inputs.
    let mut captured = Vec::with_capacity(c_operation);
    for op in ops {
        match CapturedStage::capture(op) {
            Ok(stage) => captured.push(stage),
            // No operation has executed when descriptor conversion fails.
            Err(hr) => return fail(c_operation, hr),
        }
    }
    if fail(c_operation, S_OK) != S_OK {
        return E_POINTER;
    }
    let mut budget = MAX_TOTAL_STORE_BYTES;
    let mut prepared = Vec::with_capacity(c_operation);
    for (idx, stage) in captured.into_iter().enumerate() {
        match stage.prepare(&mut budget) {
            Ok(op) => prepared.push(op),
            Err(hr) => return fail(idx, hr),
        }
    }
    if !LIVE_STORES
        .pin(this)
        .is_some_and(|live| Arc::ptr_eq(&live, &handle))
    {
        return E_INVALIDARG;
    }

    // Phase 2: Atomic overlay validation & commit under the store mutex (zero callbacks).
    let mut store = handle.store.lock().unwrap_or_else(|e| e.into_inner());
    let mut overlay: BTreeMap<String, StagedComponent> = BTreeMap::new();
    let mut pending_total = store.total_bytes;
    let mut pending_comp_count = store.components.len();
    let mut dispositions = Vec::with_capacity(prepared.len());

    for (idx, op) in prepared.into_iter().enumerate() {
        match op {
            PreparedTxnOp::StageComponent {
                key,
                identity,
                manifest_bytes,
                declared_files,
            } => {
                let existing = overlay
                    .get(&key)
                    .or_else(|| store.components.get(&key))
                    .cloned();
                let (disp, mut comp, old_bytes) = match existing {
                    Some(prev) => {
                        let old = prev.total_bytes();
                        let d = if prev.manifest_bytes == manifest_bytes {
                            DISPOSITION_ALREADY_INSTALLED
                        } else {
                            DISPOSITION_REFRESHED
                        };
                        (d, prev, Some(old))
                    }
                    None => {
                        if pending_comp_count >= MAX_COMPONENTS {
                            drop(store);
                            return fail(idx, E_OUTOFMEMORY);
                        }
                        pending_comp_count += 1;
                        (
                            DISPOSITION_INSTALLED,
                            StagedComponent {
                                identity: identity.clone(),
                                manifest_bytes: Vec::new(),
                                files: BTreeMap::new(),
                            },
                            None,
                        )
                    }
                };
                comp.identity = identity;
                comp.manifest_bytes = manifest_bytes;
                comp.files
                    .retain(|key, _| declared_files.iter().any(|(fk, _)| fk == key));
                for (fk, fdisp) in declared_files {
                    if !comp.files.contains_key(&fk) && comp.files.len() < MAX_FILES_PER_COMPONENT {
                        comp.files.insert(
                            fk,
                            StagedFile {
                                display_name: fdisp,
                                present: false,
                                bytes: Vec::new(),
                            },
                        );
                    }
                }
                let new_bytes = comp.total_bytes();
                let updated_total = pending_total
                    .saturating_sub(old_bytes.unwrap_or(0))
                    .saturating_add(new_bytes);
                if updated_total > MAX_TOTAL_STORE_BYTES {
                    drop(store);
                    return fail(idx, E_OUTOFMEMORY);
                }
                pending_total = updated_total;
                overlay.insert(key, comp);
                dispositions.push(disp);
            }
            PreparedTxnOp::StageComponentFile {
                component_key,
                rel_key,
                rel_display,
                file_bytes,
            } => {
                let Some(mut comp) = overlay
                    .get(&component_key)
                    .or_else(|| store.components.get(&component_key))
                    .cloned()
                else {
                    drop(store);
                    return fail(idx, E_SXS_ASSEMBLY_NOT_FOUND);
                };
                let old_bytes = comp.total_bytes();
                let disp = if let Some(existing_file) = comp.files.get_mut(&rel_key) {
                    let d = if existing_file.present {
                        if existing_file.bytes == file_bytes {
                            DISPOSITION_ALREADY_INSTALLED
                        } else {
                            DISPOSITION_REFRESHED
                        }
                    } else {
                        DISPOSITION_INSTALLED
                    };
                    existing_file.display_name = rel_display;
                    existing_file.present = true;
                    existing_file.bytes = file_bytes;
                    d
                } else {
                    drop(store);
                    return fail(idx, E_INVALIDARG);
                };
                let new_bytes = comp.total_bytes();
                let updated_total = pending_total
                    .saturating_sub(old_bytes)
                    .saturating_add(new_bytes);
                if updated_total > MAX_TOTAL_STORE_BYTES {
                    drop(store);
                    return fail(idx, E_OUTOFMEMORY);
                }
                pending_total = updated_total;
                overlay.insert(component_key, comp);
                dispositions.push(disp);
            }
        }
    }

    // Publish results while the store is still locked. A retired output
    // discards the entire overlay, including already prepared components.
    if !disp_out.publish(Some(&result_out), || {
        for (i, disp) in dispositions.iter().copied().enumerate() {
            rg_dispositions.add(i).write_unaligned(disp);
            rg_results.add(i).write_unaligned(S_OK);
        }
    }) {
        return E_POINTER;
    }
    store.components.append(&mut overlay);
    store.total_bytes = pending_total;
    S_OK
}

/// Slot 4: `BindReferenceToAssembly(DWORD dwFlags, IReferenceIdentity *pRef, DWORD cDeploySlice, IDefinitionIdentity * const *rgpDeploySlice, REFIID riid, IUnknown **ppv)`
unsafe extern "win64" fn istore_bind_reference_to_assembly(
    this: *mut c_void,
    dw_flags: u32,
    p_reference_identity: *mut c_void,
    c_deploy_slice: u32,
    rgp_deploy_slice: *const *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(handle) = LIVE_STORES.pin(this) else {
        return E_INVALIDARG;
    };
    let iid_res = read_guid_checked(riid);
    let Some(output) = OutputSpan::capture(ppv as usize, size_of::<*mut c_void>()) else {
        return E_POINTER;
    };
    if !output.publish(None, || ppv.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    // Verified at 0x377f80: only bit 0 is valid.
    if (dw_flags & !0x1) != 0 {
        return E_INVALIDARG;
    }
    if p_reference_identity.is_null() {
        return E_POINTER;
    }
    if c_deploy_slice != 0 && rgp_deploy_slice.is_null() {
        return E_INVALIDARG;
    }
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };

    let ref_id = match read_identity_via_com(p_reference_identity, &IID_IREFERENCE_IDENTITY) {
        Ok(r) => r,
        Err(hr) => return hr,
    };

    // Verified in CCSDirect::BindComponentReference (0x2eae32): any nonzero
    // cDeploySlice returns STATUS_NOT_IMPLEMENTED -> E_NOTIMPL.
    if c_deploy_slice != 0 {
        let slice_bytes = match (c_deploy_slice as usize).checked_mul(size_of::<*mut c_void>()) {
            Some(n) => n,
            None => return E_INVALIDARG,
        };
        if !readable_range(rgp_deploy_slice as usize, slice_bytes) {
            return E_POINTER;
        }
        return E_NOTIMPL;
    }

    let matched: Option<StagedComponent> = {
        let store = handle.store.lock().unwrap_or_else(|e| e.into_inner());
        let mut matches = store
            .components
            .values()
            .filter(|comp| comp.identity.matches_reference(&ref_id));
        let first = matches.next();
        // Partial references may match several versions. Key order is not
        // binding policy, and this store has no deployment policy resolver.
        if matches.next().is_some() {
            return E_NOTIMPL;
        }
        first.cloned()
    };

    let Some(comp) = matched else {
        // Retail BindReferenceToAssembly attempts CopyOut on a null CDF.
        return E_INTERNAL_ERROR;
    };
    if iid == IID_ISTREAM {
        return E_NOTIMPL;
    }

    let obj = match materialize_component_interface(&comp, &iid) {
        Ok(o) => o,
        Err(hr) => return hr,
    };
    if !writable_out_ptr(ppv) {
        return E_POINTER;
    }
    if !LIVE_STORES
        .pin(this)
        .is_some_and(|live| Arc::ptr_eq(&live, &handle))
    {
        return E_INVALIDARG;
    }
    if !output.publish(None, || ppv.write_unaligned(obj.as_ptr())) {
        return E_POINTER;
    }
    obj.into_raw();
    S_OK
}

/// Slot 5: `CalculateDelimiterOfDeploymentsBasedOnQuota` (unimplemented; verified 9-arg Win64 ABI `0x377d40`).
unsafe extern "win64" fn istore_calculate_delimiter_based_on_quota(
    this: *mut c_void,
    _dw_flags: u32,
    _c_deployments: usize,
    _rgp_deployments: *const *mut c_void,
    _p_installer_ref: *const c_void,
    _ul_quota: u64,
    p_delimiter: *mut usize,
    p_shared_size: *mut u64,
    p_non_shared_size: *mut u64,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(p_delimiter, 0usize);
    zero_optional_out(p_shared_size, 0u64);
    zero_optional_out(p_non_shared_size, 0u64);
    E_NOTIMPL
}

/// Slot 6: `BindDefinitions` (unimplemented; verified 7-arg Win64 ABI `0x377da0`).
unsafe extern "win64" fn istore_bind_definitions(
    this: *mut c_void,
    _dw_flags: u32,
    _c_count: usize,
    _rgp_def_ids: *const *mut c_void,
    _c_deploy_slice: u32,
    _rgp_deploy_slice: *const *mut c_void,
    _rg_results: *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

/// Slot 7: `GetAssemblyInformation(DWORD dwFlags, IDefinitionIdentity *pDefId, REFIID riid, IUnknown **ppv)`
unsafe extern "win64" fn istore_get_assembly_information(
    this: *mut c_void,
    dw_flags: u32,
    p_def_id: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(handle) = LIVE_STORES.pin(this) else {
        return E_INVALIDARG;
    };
    let iid_res = read_guid_checked(riid);
    let Some(output) = OutputSpan::capture(ppv as usize, size_of::<*mut c_void>()) else {
        return E_POINTER;
    };
    if !output.publish(None, || ppv.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    // Verified at 0x371db6..0x371e98: dwFlags == 0, pDefId != NULL, riid in {IID_ICMS, IID_IDefinitionIdentity}.
    if dw_flags != 0 {
        return E_INVALIDARG;
    }
    if p_def_id.is_null() {
        return E_POINTER;
    }
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid != IID_ICMS && iid != IID_IDEFINITION_IDENTITY {
        return E_INVALIDARG;
    }

    let def_id = match read_identity_via_com(p_def_id, &IID_IDEFINITION_IDENTITY) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let key = def_id.canonical_key();
    let comp = {
        let store = handle.store.lock().unwrap_or_else(|e| e.into_inner());
        store.components.get(&key).cloned()
    };
    let Some(comp) = comp else {
        return E_SXS_ASSEMBLY_NOT_FOUND;
    };

    let obj = match materialize_component_interface(&comp, &iid) {
        Ok(o) => o,
        Err(hr) => return hr,
    };
    if !writable_out_ptr(ppv) {
        return E_POINTER;
    }
    if !LIVE_STORES
        .pin(this)
        .is_some_and(|live| Arc::ptr_eq(&live, &handle))
    {
        return E_INVALIDARG;
    }
    if !output.publish(None, || ppv.write_unaligned(obj.as_ptr())) {
        return E_POINTER;
    }
    obj.into_raw();
    S_OK
}

/// Slot 8: `EnumAssemblies(DWORD dwFlags, IReferenceIdentity *pRefId, REFIID riid, IUnknown **ppv)`
unsafe extern "win64" fn istore_enum_assemblies(
    this: *mut c_void,
    dw_flags: u32,
    p_ref_id: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(handle) = LIVE_STORES.pin(this) else {
        return E_INVALIDARG;
    };
    let iid_res = read_guid_checked(riid);
    let Some(output) = OutputSpan::capture(ppv as usize, size_of::<*mut c_void>()) else {
        return E_POINTER;
    };
    if !output.publish(None, || ppv.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    // Verified at 0x3721ee..0x372361 and RtlEnumerateComponentStoreComponents (0x2d65d8):
    // wrapper rejects bits outside 0x7 with E_INVALIDARG, checks riid == IID_IEnumSTORE_ASSEMBLY
    // (else E_NOINTERFACE), converts pRefId, then rejects any nonzero dwFlags with E_INVALIDARG.
    if (dw_flags & !0x7) != 0 {
        return E_INVALIDARG;
    }
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid != IID_IENUM_STORE_ASSEMBLY {
        return E_NOINTERFACE;
    }
    let filter = if !p_ref_id.is_null() {
        match read_identity_via_com(p_ref_id, &IID_IREFERENCE_IDENTITY) {
            Ok(r) => Some(r),
            Err(hr) => return hr,
        }
    } else {
        None
    };
    if dw_flags != 0 {
        return E_INVALIDARG;
    }

    let items: Vec<IdentityRecord> = {
        let store = handle.store.lock().unwrap_or_else(|e| e.into_inner());
        store
            .components
            .values()
            .filter(|comp| {
                filter
                    .as_ref()
                    .is_none_or(|r| comp.identity.matches_reference(r))
            })
            .map(|comp| comp.identity.clone())
            .collect()
    };

    if !writable_out_ptr(ppv) {
        return E_POINTER;
    }
    if !LIVE_STORES
        .pin(this)
        .is_some_and(|live| Arc::ptr_eq(&live, &handle))
    {
        return E_INVALIDARG;
    }
    let state = Arc::new(EnumAssembliesState {
        items,
        pos: Mutex::new(0),
    });
    match LIVE_ENUM_ASSEMBLIES.alloc(enum_asm_vtable(), state) {
        Ok(raw) => {
            if !output.publish(None, || ppv.write_unaligned(raw)) {
                LIVE_ENUM_ASSEMBLIES.revoke(raw);
                return E_POINTER;
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

/// Slot 9: `EnumFiles(DWORD dwFlags, IDefinitionIdentity *pDefId, REFIID riid, IUnknown **ppv)`
unsafe extern "win64" fn istore_enum_files(
    this: *mut c_void,
    dw_flags: u32,
    p_def_id: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(handle) = LIVE_STORES.pin(this) else {
        return E_INVALIDARG;
    };
    let iid_res = read_guid_checked(riid);
    let Some(output) = OutputSpan::capture(ppv as usize, size_of::<*mut c_void>()) else {
        return E_POINTER;
    };
    if !output.publish(None, || ppv.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    // Verified at 0x37268b..0x372797: flags mask 0x3, pDefId != NULL, riid == IID_IEnumSTORE_ASSEMBLY_FILE.
    if (dw_flags & !0x3) != 0 {
        return E_INVALIDARG;
    }
    if p_def_id.is_null() {
        return E_POINTER;
    }
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid != IID_IENUM_STORE_ASSEMBLY_FILE {
        return E_NOINTERFACE;
    }

    let def_id = match read_identity_via_com(p_def_id, &IID_IDEFINITION_IDENTITY) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let key = def_id.canonical_key();

    // Verified in CCSDirectFileEnumerator::Initialize / Fetch (0x3cd100, 0x3ccea1):
    // 0 -> empty; 1 -> installed only; 2 or 3 -> all files (installed + missing).
    // Absent assembly returns S_OK with an empty enumerator (0x3cd1db..0x3cd2e1).
    let include_installed = (dw_flags & STORE_ENUM_FILES_FLAG_INCLUDE_INSTALLED) != 0;
    let include_missing = (dw_flags & STORE_ENUM_FILES_FLAG_INCLUDE_MISSING) != 0;

    let items: Vec<(String, bool)> = {
        let store = handle.store.lock().unwrap_or_else(|e| e.into_inner());
        store
            .components
            .get(&key)
            .map(|comp| {
                comp.files
                    .values()
                    .filter(|f| include_missing || (include_installed && f.present))
                    .map(|f| (f.display_name.clone(), f.present))
                    .collect()
            })
            .unwrap_or_default()
    };

    if !writable_out_ptr(ppv) {
        return E_POINTER;
    }
    if !LIVE_STORES
        .pin(this)
        .is_some_and(|live| Arc::ptr_eq(&live, &handle))
    {
        return E_INVALIDARG;
    }
    let state = Arc::new(EnumFilesState {
        items,
        pos: Mutex::new(0),
    });
    match LIVE_ENUM_FILES.alloc(enum_file_vtable(), state) {
        Ok(raw) => {
            if !output.publish(None, || ppv.write_unaligned(raw)) {
                LIVE_ENUM_FILES.revoke(raw);
                return E_POINTER;
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

/// Slot 10: `EnumInstallationReferences` (unimplemented; verified 5-arg Win64 ABI `0x3762e0`).
unsafe extern "win64" fn istore_enum_installation_references(
    this: *mut c_void,
    _dw_flags: u32,
    _p_def_id: *mut c_void,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(ppv, null_mut());
    E_NOTIMPL
}

/// Slot 11: `LockAssemblyPath` (unimplemented; no host store directory paths; verified `0x376300`).
unsafe extern "win64" fn istore_lock_assembly_path(
    this: *mut c_void,
    _dw_flags: u32,
    _p_def_id: *mut c_void,
    pp_lock_cookie: *mut *mut c_void,
    ppsz_path: *mut LPWSTR,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(pp_lock_cookie, null_mut());
    zero_optional_out(ppsz_path, null_mut());
    E_NOTIMPL
}

/// Slot 12: `ReleaseAssemblyPath` (unimplemented; verified `0x376320`).
unsafe extern "win64" fn istore_release_assembly_path(
    this: *mut c_void,
    _p_lock_cookie: *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

/// Slot 13: `QueryChangeID` (returns `E_NOTIMPL`, matching retail `mscorwks.dll` `0x37a550`).
unsafe extern "win64" fn istore_query_change_id(
    this: *mut c_void,
    _p_def_id: *mut c_void,
    p_change_id: *mut u64,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(p_change_id, 0u64);
    E_NOTIMPL
}

/// Slot 14: `EnumCategories` (unimplemented; verified `0x376330`).
unsafe extern "win64" fn istore_enum_categories(
    this: *mut c_void,
    _dw_flags: u32,
    _p_ref_id: *mut c_void,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(ppv, null_mut());
    E_NOTIMPL
}

/// Slot 15: `EnumSubcategories` (unimplemented; verified `0x376350`).
unsafe extern "win64" fn istore_enum_subcategories(
    this: *mut c_void,
    _dw_flags: u32,
    _p_def_id: *mut c_void,
    _psz_subcat_path: LPCWSTR,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(ppv, null_mut());
    E_NOTIMPL
}

/// Slot 16: `EnumCategoryInstances` (unimplemented; verified `0x376380`).
unsafe extern "win64" fn istore_enum_category_instances(
    this: *mut c_void,
    _dw_flags: u32,
    _p_def_id: *mut c_void,
    _psz_subcat_path: LPCWSTR,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(ppv, null_mut());
    E_NOTIMPL
}

/// Slot 17: `GetDeploymentProperty` (unimplemented; verified `0x3763b0`).
unsafe extern "win64" fn istore_get_deployment_property(
    this: *mut c_void,
    _dw_flags: u32,
    _p_app_id: *mut c_void,
    _p_installer_ref: *const c_void,
    _rguid_prop_set: *const Guid,
    _psz_prop_name: LPCWSTR,
    _p_blob: *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

/// Slot 18: `LockApplicationPath` (unimplemented; verified `0x3763f0`).
unsafe extern "win64" fn istore_lock_application_path(
    this: *mut c_void,
    _dw_flags: u32,
    _p_app_id: *mut c_void,
    pp_lock_cookie: *mut *mut c_void,
    ppsz_path: *mut LPWSTR,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(pp_lock_cookie, null_mut());
    zero_optional_out(ppsz_path, null_mut());
    E_NOTIMPL
}

/// Slot 19: `ReleaseApplicationPath` (unimplemented; verified `0x376410`).
unsafe extern "win64" fn istore_release_application_path(
    this: *mut c_void,
    _p_lock_cookie: *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

/// Slot 20: `EnumPrivateFiles` (unimplemented; verified `0x3762b0`).
unsafe extern "win64" fn istore_enum_private_files(
    this: *mut c_void,
    _dw_flags: u32,
    _p_app_id: *mut c_void,
    _p_def_id: *mut c_void,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(ppv, null_mut());
    E_NOTIMPL
}

/// Slot 21: `EnumInstallerDeploymentMetadata` (unimplemented; verified `0x376420`).
unsafe extern "win64" fn istore_enum_installer_deployment_metadata(
    this: *mut c_void,
    _dw_flags: u32,
    _p_installer_ref: *const c_void,
    _p_ref_app_id: *mut c_void,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(ppv, null_mut());
    E_NOTIMPL
}

/// Slot 22: `EnumInstallerDeploymentMetadataProperties` (unimplemented; verified `0x376450`).
unsafe extern "win64" fn istore_enum_installer_deployment_metadata_properties(
    this: *mut c_void,
    _dw_flags: u32,
    _p_installer_ref: *const c_void,
    _p_def_app_id: *mut c_void,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if LIVE_STORES.pin(this).is_none() {
        return E_INVALIDARG;
    }
    zero_optional_out(ppv, null_mut());
    E_NOTIMPL
}

fn istore_vtable() -> *const usize {
    static VT: OnceLock<[usize; 23]> = OnceLock::new();
    register_vtable_once(&VT, || {
        [
            istore_qi as *const () as usize,
            istore_add_ref as *const () as usize,
            istore_release as *const () as usize,
            istore_transact as *const () as usize,
            istore_bind_reference_to_assembly as *const () as usize,
            istore_calculate_delimiter_based_on_quota as *const () as usize,
            istore_bind_definitions as *const () as usize,
            istore_get_assembly_information as *const () as usize,
            istore_enum_assemblies as *const () as usize,
            istore_enum_files as *const () as usize,
            istore_enum_installation_references as *const () as usize,
            istore_lock_assembly_path as *const () as usize,
            istore_release_assembly_path as *const () as usize,
            istore_query_change_id as *const () as usize,
            istore_enum_categories as *const () as usize,
            istore_enum_subcategories as *const () as usize,
            istore_enum_category_instances as *const () as usize,
            istore_get_deployment_property as *const () as usize,
            istore_lock_application_path as *const () as usize,
            istore_release_application_path as *const () as usize,
            istore_enum_private_files as *const () as usize,
            istore_enum_installer_deployment_metadata as *const () as usize,
            istore_enum_installer_deployment_metadata_properties as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported mscorwks.dll!GetUserStoreInternal
// ---------------------------------------------------------------------------

/// `STDAPI GetUserStoreInternal(DWORD dwFlags, HANDLE hToken, REFIID riid, IUnknown **ppv)`
pub unsafe extern "win64" fn GetUserStoreInternal(
    dw_flags: u32,
    h_token: HANDLE,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    // Snapshot `riid` before zeroing `*ppv` in case `riid` and `ppv` alias.
    let iid_res = read_guid_checked(riid);
    let Some(output) = OutputSpan::capture(ppv as usize, size_of::<*mut c_void>()) else {
        return E_POINTER;
    };
    if !output.publish(None, || ppv.write_unaligned(null_mut())) {
        return E_POINTER;
    }
    if dw_flags != 0 {
        return E_INVALIDARG;
    }
    if !h_token.is_null() {
        return E_NOTIMPL;
    }
    let iid = match iid_res {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if iid != IID_IUnknown && iid != IID_ISTORE {
        return E_NOINTERFACE;
    }
    let handle = Arc::new(StoreHandle {
        store: Arc::clone(&SHARED_USER_STORE),
    });
    match LIVE_STORES.alloc(istore_vtable(), handle) {
        Ok(raw) => {
            if !output.publish(None, || ppv.write_unaligned(raw)) {
                LIVE_STORES.revoke(raw);
                return E_POINTER;
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IID_BOGUS: Guid = guid("11223344-5566-7788-99aa-bbccddeeff00");

    unsafe fn make_def_id(text: &str) -> OwnedCom {
        let mut auth_raw: *mut c_void = null_mut();
        assert_eq!(super::super::GetIdentityAuthority(&mut auth_raw), S_OK);
        let auth = OwnedCom(auth_raw);
        let f = validated_com_method(auth.as_ptr(), 3).unwrap();
        let wide = to_wide_z(text);
        let mut out: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            f,
            auth.as_ptr() as u64,
            0,
            wide.as_ptr() as u64,
            &mut out as *mut *mut c_void as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        assert_eq!(hr, S_OK);
        assert!(!out.is_null());
        OwnedCom(out)
    }

    unsafe fn make_ref_id(text: &str) -> OwnedCom {
        let mut auth_raw: *mut c_void = null_mut();
        assert_eq!(super::super::GetIdentityAuthority(&mut auth_raw), S_OK);
        let auth = OwnedCom(auth_raw);
        let f = validated_com_method(auth.as_ptr(), 4).unwrap();
        let wide = to_wide_z(text);
        let mut out: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            f,
            auth.as_ptr() as u64,
            0,
            wide.as_ptr() as u64,
            &mut out as *mut *mut c_void as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        assert_eq!(hr, S_OK);
        assert!(!out.is_null());
        OwnedCom(out)
    }

    unsafe fn make_def_app_id(text: &str) -> OwnedCom {
        let mut auth_raw: *mut c_void = null_mut();
        assert_eq!(super::super::GetAppIdAuthority(&mut auth_raw), S_OK);
        let auth = OwnedCom(auth_raw);
        let f = validated_com_method(auth.as_ptr(), 3).unwrap();
        let wide = to_wide_z(text);
        let mut out: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            f,
            auth.as_ptr() as u64,
            0,
            wide.as_ptr() as u64,
            &mut out as *mut *mut c_void as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        assert_eq!(hr, S_OK);
        assert!(!out.is_null());
        OwnedCom(out)
    }

    unsafe fn make_empty_def_app_id() -> OwnedCom {
        let mut auth_raw: *mut c_void = null_mut();
        assert_eq!(super::super::GetAppIdAuthority(&mut auth_raw), S_OK);
        let auth = OwnedCom(auth_raw);
        // IAppIdAuthority slot 17 = CreateDefinition(this, IDefinitionAppId **ppNew)
        let f = validated_com_method(auth.as_ptr(), 17).unwrap();
        let mut out: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            f,
            auth.as_ptr() as u64,
            &mut out as *mut *mut c_void as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        assert_eq!(hr, S_OK);
        assert!(!out.is_null());
        OwnedCom(out)
    }

    #[test]
    fn get_user_store_validates_args_and_com_identity() {
        unsafe {
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                GetUserStoreInternal(1, null_mut(), &IID_ISTORE, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());

            out = 0x1234usize as *mut c_void;
            assert_eq!(
                GetUserStoreInternal(0, 1usize as HANDLE, &IID_ISTORE, &mut out),
                E_NOTIMPL
            );
            assert!(out.is_null());

            assert_eq!(
                GetUserStoreInternal(0, null_mut(), &IID_ISTORE, null_mut()),
                E_POINTER
            );
            assert_eq!(
                GetUserStoreInternal(0, null_mut(), std::ptr::null(), &mut out),
                E_POINTER
            );
            assert_eq!(
                GetUserStoreInternal(0, null_mut(), &IID_BOGUS, &mut out),
                E_NOINTERFACE
            );

            let mut store_raw: *mut c_void = null_mut();
            assert_eq!(
                GetUserStoreInternal(0, null_mut(), &IID_ISTORE, &mut store_raw),
                S_OK
            );
            assert!(!store_raw.is_null());
            let store = OwnedCom(store_raw);

            let mut unk: *mut c_void = null_mut();
            assert_eq!(istore_qi(store.as_ptr(), &IID_IUnknown, &mut unk), S_OK);
            assert_eq!(unk, store.as_ptr());
            assert_eq!(istore_release(unk), 1);

            let mut bogus: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                istore_qi(store.as_ptr(), &IID_BOGUS, &mut bogus),
                E_NOINTERFACE
            );
            assert!(bogus.is_null());

            assert_eq!(
                istore_query_change_id(store.as_ptr(), null_mut(), null_mut()),
                E_NOTIMPL
            );
        }
    }

    #[test]
    fn stage_manifest_and_consume_via_get_assembly_info_bind_and_enums() {
        let mount = crate::path::tests::temp_mount(r"S:\store372_unit");
        let manifest_v1 = r#"<?xml version="1.0" encoding="utf-8"?>
<assembly manifestVersion="1.0">
  <assemblyIdentity name="UnitStore372App" version="1.2.3.4" processorArchitecture="amd64" publicKeyToken="0123456789abcdef" language="neutral" />
  <file name="payload.dll" size="12" hashalg="SHA1" />
  <file name="missing.dat" size="4" hashalg="SHA1" />
</assembly>"#;
        let manifest_v2 = r#"<?xml version="1.0" encoding="utf-8"?>
<assembly manifestVersion="1.0">
  <assemblyIdentity name="UnitStore372App" version="1.2.3.4" processorArchitecture="amd64" publicKeyToken="0123456789abcdef" language="neutral" />
  <file name="payload.dll" size="12" hashalg="SHA1" />
  <file name="missing.dat" size="4" hashalg="SHA1" />
  <!-- refreshed -->
</assembly>"#;
        let manifest_host = mount.root.join("UnitStore372App.manifest");
        let payload_host = mount.root.join("payload.dll");
        let bad_host = mount.root.join("bad.manifest");
        std::fs::write(&manifest_host, manifest_v1).unwrap();
        std::fs::write(&payload_host, b"HELLO_STORE!").unwrap();
        std::fs::write(&bad_host, b"<assembly><broken>").unwrap();

        let manifest_guest = to_wide_z(r"S:\store372_unit\UnitStore372App.manifest");
        let payload_guest = to_wide_z(r"S:\store372_unit\payload.dll");
        let bad_guest = to_wide_z(r"S:\store372_unit\bad.manifest");
        let rel_payload = to_wide_z("payload.dll");

        unsafe {
            let mut store_raw: *mut c_void = null_mut();
            assert_eq!(
                GetUserStoreInternal(0, null_mut(), &IID_ISTORE, &mut store_raw),
                S_OK
            );
            let store = OwnedCom(store_raw);

            let id_text = "UnitStore372App, Version=1.2.3.4, ProcessorArchitecture=amd64, PublicKeyToken=0123456789abcdef, Language=neutral";
            let app_id = make_def_app_id(id_text);
            let comp_id = make_def_id(id_text);

            // Stage component + component file atomically.
            let stage_comp = StoreStageComponent {
                cb_size: size_of::<StoreStageComponent>() as u32,
                dw_flags: 0,
                p_application: app_id.as_ptr(),
                p_component: comp_id.as_ptr(),
                psz_manifest_path: manifest_guest.as_ptr(),
            };
            let stage_file = StoreStageComponentFile {
                cb_size: size_of::<StoreStageComponentFile>() as u32,
                dw_flags: 0,
                p_application: app_id.as_ptr(),
                p_component: comp_id.as_ptr(),
                psz_component_rel_path: rel_payload.as_ptr(),
                psz_source_file_path: payload_guest.as_ptr(),
            };
            let ops = [
                StoreTxnOperation {
                    operation: STORE_TXN_OP_STAGE_COMPONENT,
                    _pad: 0,
                    data: (&stage_comp as *const StoreStageComponent).cast(),
                },
                StoreTxnOperation {
                    operation: STORE_TXN_OP_STAGE_COMPONENT_FILE,
                    _pad: 0,
                    data: (&stage_file as *const StoreStageComponentFile).cast(),
                },
            ];
            let mut disps = [99u32; 2];
            let mut results = [E_FAIL; 2];
            assert_eq!(
                istore_transact(
                    store.as_ptr(),
                    2,
                    ops.as_ptr(),
                    disps.as_mut_ptr(),
                    results.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(disps, [DISPOSITION_INSTALLED, DISPOSITION_INSTALLED]);
            assert_eq!(results, [S_OK, S_OK]);

            // Re-staging identical bytes yields ALREADY_INSTALLED.
            assert_eq!(
                istore_transact(
                    store.as_ptr(),
                    2,
                    ops.as_ptr(),
                    disps.as_mut_ptr(),
                    results.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(
                disps,
                [DISPOSITION_ALREADY_INSTALLED, DISPOSITION_ALREADY_INSTALLED]
            );

            // Updating manifest yields REFRESHED.
            std::fs::write(&manifest_host, manifest_v2).unwrap();
            let mut d1 = [0u32; 1];
            let mut r1 = [E_FAIL; 1];
            assert_eq!(
                istore_transact(
                    store.as_ptr(),
                    1,
                    ops.as_ptr(),
                    d1.as_mut_ptr(),
                    r1.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(d1, [DISPOSITION_REFRESHED]);
            assert_eq!(r1, [S_OK]);

            // Remove temp manifest file to prove GetAssemblyInformation serves staged state.
            std::fs::remove_file(&manifest_host).unwrap();

            // Consumer 1: GetAssemblyInformation -> ICMS + IDefinitionIdentity.
            let mut cms_raw: *mut c_void = null_mut();
            assert_eq!(
                istore_get_assembly_information(
                    store.as_ptr(),
                    0,
                    comp_id.as_ptr(),
                    &IID_ICMS,
                    &mut cms_raw
                ),
                S_OK
            );
            let cms = OwnedCom(cms_raw);
            let get_id = validated_com_method(cms.as_ptr(), 3).unwrap();
            let mut cms_id_raw: *mut c_void = null_mut();
            assert_eq!(
                crate::call_guest8(
                    get_id,
                    cms.as_ptr() as u64,
                    &mut cms_id_raw as *mut *mut c_void as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0
                ) as HRESULT,
                S_OK
            );
            let cms_id = OwnedCom(cms_id_raw);
            let parsed_id =
                read_identity_via_com(cms_id.as_ptr(), &IID_IDEFINITION_IDENTITY).unwrap();
            assert_eq!(parsed_id.name(), Some("UnitStore372App"));
            assert_eq!(
                parsed_id.attrs.get("version").map(String::as_str),
                Some("1.2.3.4")
            );

            let mut def_out_raw: *mut c_void = null_mut();
            assert_eq!(
                istore_get_assembly_information(
                    store.as_ptr(),
                    0,
                    comp_id.as_ptr(),
                    &IID_IDEFINITION_IDENTITY,
                    &mut def_out_raw
                ),
                S_OK
            );
            let def_out = OwnedCom(def_out_raw);
            let parsed_def =
                read_identity_via_com(def_out.as_ptr(), &IID_IDEFINITION_IDENTITY).unwrap();
            assert_eq!(parsed_def.canonical_key(), parsed_id.canonical_key());

            // Unsupported IID on GetAssemblyInformation returns E_INVALIDARG (0x371e98).
            assert_eq!(
                istore_get_assembly_information(
                    store.as_ptr(),
                    0,
                    comp_id.as_ptr(),
                    &IID_BOGUS,
                    &mut def_out_raw
                ),
                E_INVALIDARG
            );

            // Consumer 2: BindReferenceToAssembly with partial reference, flags, and deploy slice.
            let partial_ref = make_ref_id("UnitStore372App, ProcessorArchitecture=amd64");
            let mut bound_raw: *mut c_void = null_mut();
            assert_eq!(
                istore_bind_reference_to_assembly(
                    store.as_ptr(),
                    0,
                    partial_ref.as_ptr(),
                    0,
                    std::ptr::null(),
                    &IID_IDEFINITION_IDENTITY,
                    &mut bound_raw
                ),
                S_OK
            );
            let bound = OwnedCom(bound_raw);
            assert_eq!(
                read_identity_via_com(bound.as_ptr(), &IID_IDEFINITION_IDENTITY)
                    .unwrap()
                    .name(),
                Some("UnitStore372App")
            );

            // dwFlags == 1 with cDeploySlice == 0 succeeds; nonzero cDeploySlice returns E_NOTIMPL.
            bound_raw = null_mut();
            assert_eq!(
                istore_bind_reference_to_assembly(
                    store.as_ptr(),
                    1,
                    partial_ref.as_ptr(),
                    0,
                    std::ptr::null(),
                    &IID_ICMS,
                    &mut bound_raw
                ),
                S_OK
            );
            let _drop_bound_cms = OwnedCom(bound_raw);

            let slice = [comp_id.as_ptr()];
            assert_eq!(
                istore_bind_reference_to_assembly(
                    store.as_ptr(),
                    0,
                    partial_ref.as_ptr(),
                    1,
                    std::ptr::null(),
                    &IID_ICMS,
                    &mut bound_raw
                ),
                E_INVALIDARG
            );
            assert_eq!(
                istore_bind_reference_to_assembly(
                    store.as_ptr(),
                    0,
                    partial_ref.as_ptr(),
                    1,
                    slice.as_ptr(),
                    &IID_ICMS,
                    &mut bound_raw
                ),
                E_NOTIMPL
            );
            assert_eq!(
                istore_bind_reference_to_assembly(
                    store.as_ptr(),
                    0,
                    partial_ref.as_ptr(),
                    0,
                    std::ptr::null(),
                    &IID_ISTREAM,
                    &mut bound_raw
                ),
                E_NOTIMPL
            );

            // Consumer 3: EnumAssemblies filtered by reference + retail flag check order.
            let mut enum_a_raw: *mut c_void = null_mut();
            assert_eq!(
                istore_enum_assemblies(
                    store.as_ptr(),
                    8,
                    partial_ref.as_ptr(),
                    &IID_BOGUS,
                    &mut enum_a_raw
                ),
                E_INVALIDARG
            );
            assert_eq!(
                istore_enum_assemblies(
                    store.as_ptr(),
                    1,
                    partial_ref.as_ptr(),
                    &IID_BOGUS,
                    &mut enum_a_raw
                ),
                E_NOINTERFACE
            );
            for flag in [1u32, 2, 4, 7] {
                assert_eq!(
                    istore_enum_assemblies(
                        store.as_ptr(),
                        flag,
                        partial_ref.as_ptr(),
                        &IID_IENUM_STORE_ASSEMBLY,
                        &mut enum_a_raw
                    ),
                    E_INVALIDARG
                );
            }
            assert_eq!(
                istore_enum_assemblies(
                    store.as_ptr(),
                    0,
                    partial_ref.as_ptr(),
                    &IID_IENUM_STORE_ASSEMBLY,
                    &mut enum_a_raw
                ),
                S_OK
            );
            let enum_a = OwnedCom(enum_a_raw);
            let mut item = StoreAssembly {
                status: 9,
                _pad: 0,
                definition_identity: null_mut(),
                manifest_path: null_mut(),
                assembly_size: 9,
                change_id: 9,
            };
            let mut fetched = 0u32;
            assert_eq!(
                enum_asm_next(enum_a.as_ptr(), 1, &mut item, &mut fetched),
                S_OK
            );
            assert_eq!(fetched, 1);
            assert_eq!(item.status, 0);
            assert!(!item.definition_identity.is_null());
            let _drop_id = OwnedCom(item.definition_identity);
            assert_eq!(
                enum_asm_next(enum_a.as_ptr(), 1, &mut item, &mut fetched),
                S_FALSE
            );
            assert_eq!(fetched, 0);

            // Consumer 4: EnumFiles retail truth table (0=empty, 1=installed, 2/3=all) + absent assembly.
            let mut enum_f_raw: *mut c_void = null_mut();
            let mut files = [StoreAssemblyFile {
                cb_size: 0,
                dw_flags: 0,
                psz_file_name: null_mut(),
                dw_file_status_flags: 0,
                _pad: 0,
            }; 2];

            // dwFlags == 0 emits 0 files.
            assert_eq!(
                istore_enum_files(
                    store.as_ptr(),
                    0,
                    comp_id.as_ptr(),
                    &IID_IENUM_STORE_ASSEMBLY_FILE,
                    &mut enum_f_raw
                ),
                S_OK
            );
            let enum_f0 = OwnedCom(enum_f_raw);
            assert_eq!(
                enum_file_next(enum_f0.as_ptr(), 2, files.as_mut_ptr(), &mut fetched),
                S_FALSE
            );
            assert_eq!(fetched, 0);

            // dwFlags == 1 emits installed only.
            assert_eq!(
                istore_enum_files(
                    store.as_ptr(),
                    STORE_ENUM_FILES_FLAG_INCLUDE_INSTALLED,
                    comp_id.as_ptr(),
                    &IID_IENUM_STORE_ASSEMBLY_FILE,
                    &mut enum_f_raw
                ),
                S_OK
            );
            let enum_f = OwnedCom(enum_f_raw);
            assert_eq!(
                enum_file_next(enum_f.as_ptr(), 2, files.as_mut_ptr(), &mut fetched),
                S_FALSE
            );
            assert_eq!(fetched, 1);
            assert_eq!(files[0].cb_size, 24);
            assert_eq!(
                files[0].dw_file_status_flags,
                STORE_ASSEMBLY_FILE_STATUS_PRESENT
            );
            let fname = read_terminated_text(files[0].psz_file_name as usize, true, 128).unwrap();
            assert_eq!(fname, "payload.dll");
            CoTaskMemFree(files[0].psz_file_name.cast());

            // dwFlags == 2 and dwFlags == 3 emit all files (installed + missing).
            for flag in [
                STORE_ENUM_FILES_FLAG_INCLUDE_MISSING,
                STORE_ENUM_FILES_FLAG_INCLUDE_INSTALLED | STORE_ENUM_FILES_FLAG_INCLUDE_MISSING,
            ] {
                assert_eq!(
                    istore_enum_files(
                        store.as_ptr(),
                        flag,
                        comp_id.as_ptr(),
                        &IID_IENUM_STORE_ASSEMBLY_FILE,
                        &mut enum_f_raw
                    ),
                    S_OK
                );
                let enum_all = OwnedCom(enum_f_raw);
                assert_eq!(
                    enum_file_next(enum_all.as_ptr(), 2, files.as_mut_ptr(), &mut fetched),
                    S_OK
                );
                assert_eq!(fetched, 2);
                let f0 = read_terminated_text(files[0].psz_file_name as usize, true, 128).unwrap();
                let f1 = read_terminated_text(files[1].psz_file_name as usize, true, 128).unwrap();
                assert_eq!(f0, "missing.dat");
                assert_eq!(files[0].dw_file_status_flags, 0);
                assert_eq!(f1, "payload.dll");
                assert_eq!(
                    files[1].dw_file_status_flags,
                    STORE_ASSEMBLY_FILE_STATUS_PRESENT
                );
                CoTaskMemFree(files[0].psz_file_name.cast());
                CoTaskMemFree(files[1].psz_file_name.cast());
            }

            // Absent assembly returns S_OK with an empty enumerator.
            let absent_id = make_def_id("AbsentUnitStore372App, Version=1.0.0.0");
            assert_eq!(
                istore_enum_files(
                    store.as_ptr(),
                    STORE_ENUM_FILES_FLAG_INCLUDE_INSTALLED | STORE_ENUM_FILES_FLAG_INCLUDE_MISSING,
                    absent_id.as_ptr(),
                    &IID_IENUM_STORE_ASSEMBLY_FILE,
                    &mut enum_f_raw
                ),
                S_OK
            );
            let enum_absent = OwnedCom(enum_f_raw);
            assert_eq!(
                enum_file_next(enum_absent.as_ptr(), 2, files.as_mut_ptr(), &mut fetched),
                S_FALSE
            );
            assert_eq!(fetched, 0);
            assert_eq!(
                istore_enum_files(
                    store.as_ptr(),
                    4,
                    comp_id.as_ptr(),
                    &IID_IENUM_STORE_ASSEMBLY_FILE,
                    &mut enum_f_raw
                ),
                E_INVALIDARG
            );

            // StageComponent NULL pComponent uses app_path.last(), and mismatches return E_INVALIDARG.
            std::fs::write(&manifest_host, manifest_v2).unwrap();
            let multi_app = make_def_app_id(&format!(
                "OuterApp372, Version=1.0.0.0/{id_text}"
            ));
            let stage_null_match = StoreStageComponent {
                cb_size: size_of::<StoreStageComponent>() as u32,
                dw_flags: 0,
                p_application: multi_app.as_ptr(),
                p_component: null_mut(),
                psz_manifest_path: manifest_guest.as_ptr(),
            };
            let op_null_match = StoreTxnOperation {
                operation: STORE_TXN_OP_STAGE_COMPONENT,
                _pad: 0,
                data: (&stage_null_match as *const StoreStageComponent).cast(),
            };
            assert_eq!(
                istore_transact(
                    store.as_ptr(),
                    1,
                    &op_null_match,
                    d1.as_mut_ptr(),
                    r1.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(d1[0], DISPOSITION_ALREADY_INSTALLED);
            assert_eq!(r1[0], S_OK);

            let other_app = make_def_app_id("WrongUnitApp372, Version=1.0.0.0");
            let stage_null_mismatch = StoreStageComponent {
                cb_size: size_of::<StoreStageComponent>() as u32,
                dw_flags: 0,
                p_application: other_app.as_ptr(),
                p_component: null_mut(),
                psz_manifest_path: manifest_guest.as_ptr(),
            };
            let op_null_mismatch = StoreTxnOperation {
                operation: STORE_TXN_OP_STAGE_COMPONENT,
                _pad: 0,
                data: (&stage_null_mismatch as *const StoreStageComponent).cast(),
            };
            assert_eq!(
                istore_transact(
                    store.as_ptr(),
                    1,
                    &op_null_mismatch,
                    d1.as_mut_ptr(),
                    r1.as_mut_ptr()
                ),
                E_INVALIDARG
            );
            assert_eq!(d1[0], DISPOSITION_FAILED);
            assert_eq!(r1[0], E_INVALIDARG);

            let empty_app = make_empty_def_app_id();
            let stage_empty_app = StoreStageComponent {
                cb_size: size_of::<StoreStageComponent>() as u32,
                dw_flags: 0,
                p_application: empty_app.as_ptr(),
                p_component: null_mut(),
                psz_manifest_path: manifest_guest.as_ptr(),
            };
            let op_empty_app = StoreTxnOperation {
                operation: STORE_TXN_OP_STAGE_COMPONENT,
                _pad: 0,
                data: (&stage_empty_app as *const StoreStageComponent).cast(),
            };
            assert_eq!(
                istore_transact(
                    store.as_ptr(),
                    1,
                    &op_empty_app,
                    d1.as_mut_ptr(),
                    r1.as_mut_ptr()
                ),
                E_INVALIDARG
            );

            let stage_explicit_mismatch = StoreStageComponent {
                cb_size: size_of::<StoreStageComponent>() as u32,
                dw_flags: 0,
                p_application: app_id.as_ptr(),
                p_component: absent_id.as_ptr(),
                psz_manifest_path: manifest_guest.as_ptr(),
            };
            let op_explicit_mismatch = StoreTxnOperation {
                operation: STORE_TXN_OP_STAGE_COMPONENT,
                _pad: 0,
                data: (&stage_explicit_mismatch as *const StoreStageComponent).cast(),
            };
            assert_eq!(
                istore_transact(
                    store.as_ptr(),
                    1,
                    &op_explicit_mismatch,
                    d1.as_mut_ptr(),
                    r1.as_mut_ptr()
                ),
                E_INVALIDARG
            );

            // Overlapping rgDispositions/rgResults on early rgOperations==NULL must not clobber.
            let mut aliased = [0x5555_5555u32; 1];
            assert_eq!(
                istore_transact(
                    store.as_ptr(),
                    1,
                    std::ptr::null(),
                    aliased.as_mut_ptr(),
                    aliased.as_mut_ptr().cast()
                ),
                E_POINTER
            );
            assert_eq!(aliased[0], 0x5555_5555u32);

            // Rollback check: bad manifest in batch must not stage anything.
            let stage_bad = StoreStageComponent {
                cb_size: size_of::<StoreStageComponent>() as u32,
                dw_flags: 0,
                p_application: app_id.as_ptr(),
                p_component: null_mut(),
                psz_manifest_path: bad_guest.as_ptr(),
            };
            let bad_op = StoreTxnOperation {
                operation: STORE_TXN_OP_STAGE_COMPONENT,
                _pad: 0,
                data: (&stage_bad as *const StoreStageComponent).cast(),
            };
            assert_eq!(
                istore_transact(store.as_ptr(), 1, &bad_op, d1.as_mut_ptr(), r1.as_mut_ptr()),
                E_SXS_MANIFEST_PARSE_ERROR
            );
            assert_eq!(d1[0], DISPOSITION_FAILED);
            assert_eq!(r1[0], E_SXS_MANIFEST_PARSE_ERROR);
        }
    }

    #[test]
    fn custom_manifest_attrs_round_trip_and_file_reader_bounds() {
        use crate::com::{com_add_ref, com_release, qi_helper, ComObj};

        let mount = crate::path::tests::temp_mount(r"S:\store372_custom");
        let manifest_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<assembly manifestVersion="1.0">
  <assemblyIdentity name="CustomAttr372" version="1.0.0.0" custom="extraVal" />
  <file name="extra.bin" size="4" hashalg="SHA1" />
</assembly>"#;
        let manifest_host = mount.root.join("CustomAttr372.manifest");
        let empty_host = mount.root.join("empty.bin");
        let big_host = mount.root.join("big.bin");
        std::fs::write(&manifest_host, manifest_xml).unwrap();
        std::fs::write(&empty_host, b"").unwrap();
        std::fs::write(&big_host, b"123456789").unwrap();

        // Bounded file reader checks: drive prefix, empty rejection, and size cap.
        assert_eq!(
            read_guest_file_bounded(r"1:\store372_custom\CustomAttr372.manifest", 4096, false),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            read_guest_file_bounded(r"S:\store372_custom\empty.bin", 4096, false),
            Err(E_INVALIDARG)
        );
        assert_eq!(
            read_guest_file_bounded(r"S:\store372_custom\empty.bin", 4096, true),
            Ok(Vec::new())
        );
        assert_eq!(
            read_guest_file_bounded(r"S:\store372_custom\big.bin", 4, true),
            Err(E_OUTOFMEMORY)
        );
        assert_eq!(
            read_guest_file_bounded(r"S:\store372_custom\big.bin", 9, false),
            Ok(b"123456789".to_vec())
        );

        let manifest_guest = to_wide_z(r"S:\store372_custom\CustomAttr372.manifest");
        unsafe {
            let mut store_raw: *mut c_void = null_mut();
            assert_eq!(
                GetUserStoreInternal(0, null_mut(), &IID_ISTORE, &mut store_raw),
                S_OK
            );
            let store = OwnedCom(store_raw);

            let custom_app = make_def_app_id("CustomAttr372, Version=1.0.0.0, Custom=extraVal");
            let stage = StoreStageComponent {
                cb_size: size_of::<StoreStageComponent>() as u32,
                dw_flags: 0,
                p_application: custom_app.as_ptr(),
                p_component: null_mut(),
                psz_manifest_path: manifest_guest.as_ptr(),
            };
            let op = StoreTxnOperation {
                operation: STORE_TXN_OP_STAGE_COMPONENT,
                _pad: 0,
                data: (&stage as *const StoreStageComponent).cast(),
            };
            let mut disp = [0u32; 1];
            let mut res = [E_FAIL; 1];
            assert_eq!(
                istore_transact(store.as_ptr(), 1, &op, disp.as_mut_ptr(), res.as_mut_ptr()),
                S_OK
            );

            // Round-trip lookup using the IDefinitionIdentity returned by EnumAssemblies.
            let ref_id = make_ref_id("CustomAttr372");
            let mut enum_a_raw: *mut c_void = null_mut();
            assert_eq!(
                istore_enum_assemblies(
                    store.as_ptr(),
                    0,
                    ref_id.as_ptr(),
                    &IID_IENUM_STORE_ASSEMBLY,
                    &mut enum_a_raw
                ),
                S_OK
            );
            let enum_a = OwnedCom(enum_a_raw);
            let mut row = StoreAssembly {
                status: 0,
                _pad: 0,
                definition_identity: null_mut(),
                manifest_path: null_mut(),
                assembly_size: 0,
                change_id: 0,
            };
            let mut fetched = 0u32;
            assert_eq!(
                enum_asm_next(enum_a.as_ptr(), 1, &mut row, &mut fetched),
                S_OK
            );
            assert_eq!(fetched, 1);
            let roundtrip_def = OwnedCom(row.definition_identity);

            let mut cms_raw: *mut c_void = null_mut();
            assert_eq!(
                istore_get_assembly_information(
                    store.as_ptr(),
                    0,
                    roundtrip_def.as_ptr(),
                    &IID_ICMS,
                    &mut cms_raw
                ),
                S_OK
            );
            let _drop_cms = OwnedCom(cms_raw);

            let mut enum_f_raw: *mut c_void = null_mut();
            assert_eq!(
                istore_enum_files(
                    store.as_ptr(),
                    STORE_ENUM_FILES_FLAG_INCLUDE_MISSING,
                    roundtrip_def.as_ptr(),
                    &IID_IENUM_STORE_ASSEMBLY_FILE,
                    &mut enum_f_raw
                ),
                S_OK
            );
            let enum_f = OwnedCom(enum_f_raw);
            let mut frow = StoreAssemblyFile {
                cb_size: 0,
                dw_flags: 0,
                psz_file_name: null_mut(),
                dw_file_status_flags: 0,
                _pad: 0,
            };
            assert_eq!(
                enum_file_next(enum_f.as_ptr(), 1, &mut frow, &mut fetched),
                S_OK
            );
            assert_eq!(fetched, 1);
            let fname = read_terminated_text(frow.psz_file_name as usize, true, 128).unwrap();
            assert_eq!(fname, "extra.bin");
            CoTaskMemFree(frow.psz_file_name.cast());

            // Fallback GetAttribute returning hr < 0 with a bogus out_w must NOT call CoTaskMemFree.
            struct ErrDefId;
            unsafe extern "win64" fn err_qi(
                this: *mut ComObj<ErrDefId>,
                iid: *const Guid,
                out: *mut *mut c_void,
            ) -> HRESULT {
                qi_helper(this, iid, out, &[IID_IDEFINITION_IDENTITY])
            }
            unsafe extern "win64" fn err_get_attr(
                _this: *mut ComObj<ErrDefId>,
                _ns: LPCWSTR,
                _name: LPCWSTR,
                out: *mut LPWSTR,
            ) -> HRESULT {
                out.write_unaligned(0xdead_beef_usize as LPWSTR);
                E_FAIL
            }
            unsafe extern "win64" fn err_notimpl(_this: *mut ComObj<ErrDefId>) -> HRESULT {
                E_NOTIMPL
            }
            static ERR_VT: OnceLock<[usize; 7]> = OnceLock::new();
            let vt = register_vtable_once(&ERR_VT, || {
                [
                    err_qi as *const () as usize,
                    com_add_ref::<ErrDefId> as *const () as usize,
                    com_release::<ErrDefId> as *const () as usize,
                    err_get_attr as *const () as usize,
                    err_notimpl as *const () as usize,
                    err_notimpl as *const () as usize,
                    err_notimpl as *const () as usize,
                ]
            });
            let mock = ComObj::new(vt, ErrDefId);
            assert_eq!(
                read_identity_via_com(mock.cast(), &IID_IDEFINITION_IDENTITY),
                Err(E_FAIL)
            );
            assert_eq!(ComObj::release(mock), 0);
        }
    }

    #[test]
    fn enum_file_next_imallocspy_reentry_and_retire_safety() {
        use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
        use crate::misc::combase::{CoRegisterMallocSpy, CoRevokeMallocSpy};
        use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

        const IID_MALLOC_SPY: Guid = guid("0000001d-0000-0000-c000-000000000046");
        const MODE_NONE: u32 = 0;
        const MODE_SKIP: u32 = 1;
        const MODE_FREE_RGELT: u32 = 2;
        const MODE_RELEASE_ENUM: u32 = 3;

        struct FileEnumSpy {
            mode: AtomicU32,
            target: AtomicPtr<c_void>,
        }
        type SpyObj = *mut ComObj<FileEnumSpy>;

        unsafe extern "win64" fn spy_qi(
            this: SpyObj,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[IID_MALLOC_SPY])
        }
        unsafe extern "win64" fn spy_pre_alloc(this: SpyObj, cb: usize) -> usize {
            let inner = ComObj::inner(this);
            let mode = inner.mode.swap(MODE_NONE, Ordering::AcqRel);
            let target = inner.target.load(Ordering::Acquire);
            match mode {
                MODE_SKIP => {
                    assert_eq!(enum_file_skip(target, 1), S_OK);
                }
                MODE_FREE_RGELT => {
                    assert!(crate::heap::free(target));
                }
                MODE_RELEASE_ENUM => {
                    assert_eq!(enum_file_release(target), 0);
                }
                _ => {}
            }
            cb
        }
        unsafe extern "win64" fn spy_post_alloc(_this: SpyObj, p: *mut c_void) -> *mut c_void {
            p
        }
        unsafe extern "win64" fn spy_pre_ptr(
            _this: SpyObj,
            p: *mut c_void,
            _spyed: i32,
        ) -> *mut c_void {
            p
        }
        unsafe extern "win64" fn spy_post_free(_this: SpyObj, _spyed: i32) {}
        unsafe extern "win64" fn spy_pre_realloc(
            _this: SpyObj,
            p: *mut c_void,
            cb: usize,
            pp_new: *mut *mut c_void,
            _spyed: i32,
        ) -> usize {
            pp_new.write_unaligned(p);
            cb
        }
        unsafe extern "win64" fn spy_post_realloc(
            _this: SpyObj,
            p: *mut c_void,
            _spyed: i32,
        ) -> *mut c_void {
            p
        }
        unsafe extern "win64" fn spy_post_size(
            _this: SpyObj,
            cb: usize,
            _spyed: i32,
        ) -> usize {
            cb
        }
        unsafe extern "win64" fn spy_post_did(
            _this: SpyObj,
            _p: *mut c_void,
            _spyed: i32,
            actual: i32,
        ) -> i32 {
            actual
        }
        unsafe extern "win64" fn spy_min(_this: SpyObj) {}

        struct RevokeGuard;
        impl Drop for RevokeGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CoRevokeMallocSpy();
                }
            }
        }

        static SPY_VT: OnceLock<[usize; 15]> = OnceLock::new();
        let vt = register_vtable_once(&SPY_VT, || {
            [
                spy_qi as *const () as usize,
                com_add_ref::<FileEnumSpy> as *const () as usize,
                com_release::<FileEnumSpy> as *const () as usize,
                spy_pre_alloc as *const () as usize,
                spy_post_alloc as *const () as usize,
                spy_pre_ptr as *const () as usize,
                spy_post_free as *const () as usize,
                spy_pre_realloc as *const () as usize,
                spy_post_realloc as *const () as usize,
                spy_pre_ptr as *const () as usize,
                spy_post_size as *const () as usize,
                spy_pre_ptr as *const () as usize,
                spy_post_did as *const () as usize,
                spy_min as *const () as usize,
                spy_min as *const () as usize,
            ]
        });

        unsafe {
            let spy = ComObj::new(
                vt,
                FileEnumSpy {
                    mode: AtomicU32::new(MODE_NONE),
                    target: AtomicPtr::new(null_mut()),
                },
            );
            assert_eq!(CoRegisterMallocSpy(spy.cast()), S_OK);
            let revoke_guard = RevokeGuard;

            let state = Arc::new(EnumFilesState {
                items: vec![
                    ("alpha.dll".to_string(), true),
                    ("beta.dll".to_string(), false),
                ],
                pos: Mutex::new(0),
            });
            let enum_raw = LIVE_ENUM_FILES.alloc(enum_file_vtable(), state).unwrap();
            let enum_f = OwnedCom(enum_raw);

            // 1. Reentrant Skip(1) during PreAlloc must not deadlock; Next retries cleanly.
            let inner = ComObj::inner(spy);
            inner.target.store(enum_f.as_ptr(), Ordering::Release);
            inner.mode.store(MODE_SKIP, Ordering::Release);
            let mut rows = [StoreAssemblyFile {
                cb_size: 0,
                dw_flags: 0,
                psz_file_name: null_mut(),
                dw_file_status_flags: 0,
                _pad: 0,
            }; 2];
            let mut fetched = 99u32;
            assert_eq!(
                enum_file_next(enum_f.as_ptr(), 2, rows.as_mut_ptr(), &mut fetched),
                S_FALSE
            );
            assert_eq!(fetched, 1);
            let name = read_terminated_text(rows[0].psz_file_name as usize, true, 128).unwrap();
            assert_eq!(name, "beta.dll");
            assert_eq!(rows[0].dw_file_status_flags, 0);
            CoTaskMemFree(rows[0].psz_file_name.cast());

            // 2. Retiring rgelt via HeapFree during PreAlloc fails with E_POINTER and preserves cursor.
            assert_eq!(enum_file_reset(enum_f.as_ptr()), S_OK);
            let heap_rows =
                crate::heap::alloc(2 * size_of::<StoreAssemblyFile>(), true).cast::<StoreAssemblyFile>();
            assert!(!heap_rows.is_null());
            inner.target.store(heap_rows.cast(), Ordering::Release);
            inner.mode.store(MODE_FREE_RGELT, Ordering::Release);
            assert_eq!(
                enum_file_next(enum_f.as_ptr(), 2, heap_rows, &mut fetched),
                E_POINTER
            );
            assert_eq!(
                enum_file_next(enum_f.as_ptr(), 2, rows.as_mut_ptr(), &mut fetched),
                S_OK
            );
            assert_eq!(fetched, 2);
            CoTaskMemFree(rows[0].psz_file_name.cast());
            CoTaskMemFree(rows[1].psz_file_name.cast());

            // 3. Releasing `this` during PreAlloc fails with E_INVALIDARG and frees temp strings.
            assert_eq!(enum_file_reset(enum_f.as_ptr()), S_OK);
            let mut clone_raw: *mut c_void = null_mut();
            assert_eq!(enum_file_clone(enum_f.as_ptr(), &mut clone_raw), S_OK);
            assert!(!clone_raw.is_null());
            inner.target.store(clone_raw, Ordering::Release);
            inner.mode.store(MODE_RELEASE_ENUM, Ordering::Release);
            assert_eq!(
                enum_file_next(clone_raw, 2, rows.as_mut_ptr(), &mut fetched),
                E_INVALIDARG
            );

            drop(enum_f);
            // S_OK from CoRevokeMallocSpy also confirms zero tracked CoTaskMem blocks leaked.
            std::mem::forget(revoke_guard);
            assert_eq!(CoRevokeMallocSpy(), S_OK);
            assert_eq!(ComObj::release(spy), 0);
        }
    }
}
