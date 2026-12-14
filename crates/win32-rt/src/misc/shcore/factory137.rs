//! SHCore COM class factory (`DllGetClassObject`), `#189 SHCreateOplockProvider`,
//! and `#227 RegisterScaleChangeSink`.
//!
//! Static Win64 ABI contracts verified against retail x64 `shcore.dll` and
//! matched CodeView PDB public symbols:
//! - `shcore.dll` 10.0.26100.863 (`shcore26100.map` + `shcore.pdb`):
//!   - `DllGetClassObject` (RVA `0x3eaf0`): WRL `Module::GetClassObject` over
//!     `__minATLObjMap_COplockProvider_COM` (`CLSID_OplockProvider`,
//!     `{e2eb4ca4-c96e-4da4-94b1-673c8334a5bb}`) via
//!     `SimpleClassFactory<COplockProvider>` (rejects aggregation with
//!     `CLASS_E_NOAGGREGATION`). The other 8 `__minATLObjMap_*Proxy_COM` entries
//!     (`CFileRandomAccessStreamProxy`, `CFileInputStreamProxy`,
//!     `CClosableStreamWrapperProxy`, `CRandomAccessStreamOverStreamProxy`,
//!     `CSharedStreamProxy`, `CGenericFileHandleProxy`, `COplockFileHandleProxy`,
//!     `CSafeSaveHandleManagerProxy`) are internal `CFTMCrossProcClientImpl`
//!     cross-process COM unmarshalers with undocumented wire marshaling formats
//!     and are withheld (`CLASS_E_CLASSNOTAVAILABLE`).
//!   - `#189 SHCreateOplockProvider(REFIID riid, void **ppv)` (RVA `0x112b0`):
//!     instantiates `COplockProvider` implementing `IUnknown`, `IOplockProvider`
//!     (`{3119d9ab-dc96-4508-bc7d-14fbb3cb05e2}`), and `FtmBase`
//!     (`IAgileObject` + `IMarshal` via `CoCreateFreeThreadedMarshaler`).
//!     In-process read+handle (RH) oplock leases reject conflicting active opens
//!     at grant time and break via [`reserve_guest_file_open`] /
//!     [`notify_guest_file_conflict`] wired into `kernel32/file.rs`, releasing
//!     private file leases, signalling manual-reset events, and releasing
//!     verified weak callbacks outside all locks.
//! - `shcore.dll` 10.0.10240.16384 (RVA `0x5f630`) & 10.0.14393.2395 (RVA `0x5ad00`):
//!   - `#227 RegisterScaleChangeSink(DISPLAY_DEVICE_TYPE device, IScaleChangeSink *sink, DWORD *cookie)`:
//!     registers an `IScaleChangeSink` (slot 3: `HRESULT ScaleChanged(UINT)`)
//!     on `DEVICE_PRIMARY` (0) or `DEVICE_IMMERSIVE` (1), revocable via
//!     `RevokeScaleChangeNotifications(device, cookie)`.
//!
//! Intentionally withheld candidates (no invented interfaces or constant no-ops):
//! - `#117 CreateRandomAccessStreamOnPlaceholderFile` (10.0.26100 RVA `0x787e0`):
//!   requires undocumented Cloud Files placeholder hydration COM interfaces
//!   (`c8b34e60-...`, `3bbe1335-...`, `ae9d26fb-...`) and `cldflt.sys` hydration.

use crate::com::{
    com_call_qi, com_call_release, guid, register_vtable_once, Guid, IID_IAgileObject,
    IID_IClassFactory, IID_IMarshal, IID_IUnknown,
};
use crate::handles::{self, Event};
use crate::kernel32::file::{
    get_file, host_path, reserve_file_share, FileKind, FileObj, FileShareLease,
};
use crate::kernel32::memory;
use crate::misc::ole32::CoCreateFreeThreadedMarshaler;
use crate::misc::shell32::DriveType;
use crate::misc::shlwapi::{PathGetDriveNumberW, PathIsNetworkPathW};
use crate::path;
use crate::types::{
    err, errno_to_win32, BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER,
    FALSE, HANDLE, HRESULT, INVALID_HANDLE_VALUE, S_FALSE, S_OK,
};
use crate::user32::guest;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::File;
use std::mem::size_of;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// `CLSID_OplockProvider` (`__minATLObjMap_COplockProvider_COM`, retail RVA `0xa87f8`).
const CLSID_OPLOCK_PROVIDER: Guid = guid("e2eb4ca4-c96e-4da4-94b1-673c8334a5bb");
/// `IID_IOplockProvider` (retail RVA `0xa4bf0`).
const IID_IOPLOCK_PROVIDER: Guid = guid("3119d9ab-dc96-4508-bc7d-14fbb3cb05e2");
/// `IID_IWeakReferenceSource` (retail RVA `0xa4ab8`).
const IID_IWEAK_REFERENCE_SOURCE: Guid = guid("00000038-0000-0000-c000-000000000046");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const HRESULT_ERROR_INVALID_HANDLE: HRESULT = 0x8007_0006u32 as HRESULT;
const HRESULT_ERROR_SHARING_VIOLATION: HRESULT = 0x8007_0020u32 as HRESULT;
const HRESULT_ERROR_OPLOCK_NOT_GRANTED: HRESULT = 0x8007_012Cu32 as HRESULT;
const HRESULT_ERROR_INVALID_HANDLE_STATE: HRESULT = 0x8007_0649u32 as HRESULT;
const HRESULT_ERROR_INVALID_STATE: HRESULT = 0x8007_139Fu32 as HRESULT;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const FILE_READ_DATA: u32 = 0x0000_0001;
const FILE_WRITE_DATA: u32 = 0x0000_0002;
const FILE_APPEND_DATA: u32 = 0x0000_0004;
const FILE_WRITE_EA: u32 = 0x0000_0010;
const FILE_EXECUTE: u32 = 0x0000_0020;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0000_0100;
const DELETE_ACCESS: u32 = 0x0001_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;

const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_SHARE_DELETE: u32 = 0x0000_0004;
const FILE_SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

const DRIVE_REMOVABLE: i32 = 2;
const DRIVE_FIXED: i32 = 3;

const REQUEST_OPLOCK_OPEN_REPARSE_POINT: u32 = 1;

const MAX_PATH_UNITS: usize = 32768;
const MAX_LIVE_FACTORIES: usize = 4096;
const MAX_LIVE_PROVIDERS: usize = 4096;
const MAX_ACTIVE_OPLOCKS: usize = 4096;
const MAX_DEVICE_SINKS: usize = 1024;
const DEVICE_SINK_COOKIE_BIT: u32 = 0x8000_0000;

fn hresult_from_win32(code: u32) -> HRESULT {
    match code as i32 {
        0 => E_FAIL,
        hr if hr < 0 => hr,
        _ => (0x8007_0000u32 | (code & 0xffff)) as HRESULT,
    }
}

unsafe fn read_checked_guid(ptr: *const Guid) -> Option<Guid> {
    if !guest::valid(ptr as usize, size_of::<Guid>(), false) {
        return None;
    }
    Some(ptr.read_unaligned())
}

/// Validate a COM vtable method address.
///
/// - When a guest dispatcher is active, external COM callbacks must point to
///   validated executable guest code (an executable section of a live real
///   guest PE image or committed executable guest VM memory — never synthetic
///   builtin thunks, arbitrary host `__TEXT`, host dylibs, or non-executable
///   data pages).
/// - In host-only Rust unit tests (no guest dispatcher), require committed,
///   executable, non-guard memory and reject unregistered host text when a
///   checker is installed.
fn is_valid_com_method(addr: usize) -> bool {
    if addr <= u16::MAX as usize {
        return false;
    }
    if crate::has_guest_dispatcher() {
        if memory::is_guest_exec_vm_addr(addr) {
            return true;
        }
        return crate::try_loader().is_some_and(|loader| {
            loader.is_guest_pe_code(addr)
                && loader
                    .module_from_address(addr)
                    .is_some_and(|base| loader.is_module_live(base))
        });
    }
    if crate::is_unregistered_host_text(addr) {
        return false;
    }
    memory::query(addr).is_some_and(|info| {
        info.state == memory::MEM_COMMIT
            && (info.protect & memory::PAGE_GUARD) == 0
            && (info.protect & 0xFF) != memory::PAGE_NOACCESS
            && (info.protect
                & (memory::PAGE_EXECUTE
                    | memory::PAGE_EXECUTE_READ
                    | memory::PAGE_EXECUTE_READWRITE
                    | memory::PAGE_EXECUTE_WRITECOPY))
                != 0
    })
}

/// Read and validate a single vtable slot target on an external COM object.
/// Callers must invoke the returned target address directly via `call_guest8`
/// to avoid vtable re-read TOCTOU races.
unsafe fn com_method_target(obj: *mut c_void, slot: usize) -> Option<usize> {
    let ptr = obj as usize;
    if !guest::valid(ptr, size_of::<usize>(), false) {
        return None;
    }
    let vtbl = (ptr as *const usize).read_unaligned();
    let bytes = slot.checked_add(1)?.checked_mul(size_of::<usize>())?;
    if !guest::valid(vtbl, bytes, false) {
        return None;
    }
    let method = ((vtbl + slot * size_of::<usize>()) as *const usize).read_unaligned();
    if is_valid_com_method(method) {
        Some(method)
    } else {
        None
    }
}

/// Validate that `obj` exposes at least `min_slots` readable vtable entries and
/// every slot in `0..min_slots` resolves to an executable COM method target.
unsafe fn valid_com_vtable(obj: *mut c_void, min_slots: usize) -> bool {
    if min_slots == 0 {
        return false;
    }
    let ptr = obj as usize;
    if !guest::valid(ptr, size_of::<usize>(), false) {
        return false;
    }
    let vtbl = (ptr as *const usize).read_unaligned();
    let Some(bytes) = min_slots.checked_mul(size_of::<usize>()) else {
        return false;
    };
    if !guest::valid(vtbl, bytes, false) {
        return false;
    }
    for slot in 0..min_slots {
        let method = ((vtbl + slot * size_of::<usize>()) as *const usize).read_unaligned();
        if !is_valid_com_method(method) {
            return false;
        }
    }
    true
}

/// Probe every WCHAR against guest memory guards before reading.
/// Returns `Some(vec_with_nul)` for a valid NUL-terminated string, or `None`
/// if any unit falls in inaccessible memory or exceeds `max_units`.
unsafe fn read_checked_wide_z(ptr: *const u16, max_units: usize) -> Option<Vec<u16>> {
    let base = ptr as usize;
    if base <= u16::MAX as usize || max_units == 0 {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..max_units {
        let addr = base.checked_add(i.checked_mul(2)?)?;
        if !guest::valid(addr, 2, false) {
            return None;
        }
        let unit = (addr as *const u16).read_unaligned();
        out.push(unit);
        if unit == 0 {
            return Some(out);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Opaque guest COM stub & private host-side object registries
// ---------------------------------------------------------------------------

/// Guest-visible COM object header: contains ONLY the vtable pointer so no
/// Rust refcounts, mutexes, handles, or raw pointers sit in guest-adjacent
/// memory.
#[repr(C)]
struct ComStub {
    vtbl: *const usize,
}

struct FactoryEntry {
    com_refs: u32,
    state: Arc<FactoryState>,
}

struct FactoryState {
    stub: usize,
}

impl Drop for FactoryState {
    fn drop(&mut self) {
        unsafe {
            drop(Box::from_raw(self.stub as *mut ComStub));
        }
    }
}

struct ProviderEntry {
    com_refs: u32,
    state: Arc<ProviderState>,
}

/// Owned host FTM interface returned directly by `CoCreateFreeThreadedMarshaler`.
struct OwnedFtm(usize);

unsafe impl Send for OwnedFtm {}
unsafe impl Sync for OwnedFtm {}

impl OwnedFtm {
    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for OwnedFtm {
    fn drop(&mut self) {
        unsafe {
            com_call_release(self.0 as *mut c_void);
        }
    }
}

/// Owned external COM pointer (weak reference or weak-source temporary) whose
/// `IUnknown::Release` is invoked outside all locks after validating slot 2.
struct WeakComRef(usize);

unsafe impl Send for WeakComRef {}
unsafe impl Sync for WeakComRef {}

impl Drop for WeakComRef {
    fn drop(&mut self) {
        unsafe {
            let obj = self.0 as *mut c_void;
            if let Some(release_fn) = com_method_target(obj, 2) {
                let _ = crate::call_guest8(release_fn, obj as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

/// Privately owned file backing for an active oplock. Neither variant ever
/// inserts or duplicates a private handle into the guest handle table.
enum FileHold {
    /// Opened directly on the host filesystem by `RequestOplock(path, ...)`.
    /// `_lease` drops before `_file` so share accounting clears while the fd
    /// still pins the inode.
    Private {
        _lease: Arc<FileShareLease>,
        _file: File,
    },
    /// Private `Arc<FileObj>` clone retained from `get_file(h_file)` for
    /// `RequestOplockOnHandle` / `RequestOplockWithoutActivityInFolder`.
    SharedObj(Arc<FileObj>),
}

impl FileHold {
    fn borrowed_fd(&self) -> BorrowedFd<'_> {
        match self {
            Self::Private { _file, .. } => _file.as_fd(),
            Self::SharedObj(obj) => obj.file().as_fd(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OplockPhase {
    Idle,
    Requesting,
    Active,
    Broken,
    Relinquished,
}

struct ProviderInner {
    phase: OplockPhase,
    retired: bool,
    lease_id: Option<u64>,
    file_hold: Option<FileHold>,
    event: Option<Arc<Event>>,
    weak_callback: Option<WeakComRef>,
    ftm: Option<Arc<OwnedFtm>>,
}

impl Default for ProviderInner {
    fn default() -> Self {
        Self {
            phase: OplockPhase::Idle,
            retired: false,
            lease_id: None,
            file_hold: None,
            event: None,
            weak_callback: None,
            ftm: None,
        }
    }
}

struct ProviderState {
    stub: usize,
    inner: Mutex<ProviderInner>,
}

impl Drop for ProviderState {
    fn drop(&mut self) {
        // Release any remaining resources before freeing the guest `ComStub`
        // so an aggregated FTM never observes a dangling outer pointer.
        let (file_hold, event, weak_cb, ftm) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.phase = OplockPhase::Relinquished;
            inner.retired = true;
            inner.lease_id = None;
            (
                inner.file_hold.take(),
                inner.event.take(),
                inner.weak_callback.take(),
                inner.ftm.take(),
            )
        };
        drop(file_hold);
        drop(event);
        drop(weak_cb);
        drop(ftm);
        unsafe {
            drop(Box::from_raw(self.stub as *mut ComStub));
        }
    }
}

type FileId = (u64, u64);

struct ActiveLease {
    lease_id: u64,
    file_id: FileId,
    watch_dir_id: Option<FileId>,
    provider: Weak<ProviderState>,
}

#[derive(Default)]
struct OplockRegistry {
    next_id: u64,
    leases: Vec<ActiveLease>,
}

// Strict lock ordering:
//   Level 1: OPLOCK_REGISTRY
//   Level 2: ProviderState::inner
//   Level 3: LIVE_PROVIDERS / LIVE_FACTORIES (leaf locks; never held while
//            acquiring Level 1 or Level 2)
// No lock is ever held across guest COM calls, FTM calls, Event::set, file I/O,
// share probes, or dropping FileHold / WeakComRef / OwnedFtm / SinkComRef.
static OPLOCK_REGISTRY: OnceLock<Mutex<OplockRegistry>> = OnceLock::new();
static ACTIVE_OPLOCK_COUNT: AtomicUsize = AtomicUsize::new(0);
static LIVE_FACTORIES: OnceLock<Mutex<HashMap<usize, FactoryEntry>>> = OnceLock::new();
static LIVE_PROVIDERS: OnceLock<Mutex<HashMap<usize, ProviderEntry>>> = OnceLock::new();
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

fn oplock_registry() -> &'static Mutex<OplockRegistry> {
    OPLOCK_REGISTRY.get_or_init(|| Mutex::new(OplockRegistry::default()))
}

fn live_factories() -> &'static Mutex<HashMap<usize, FactoryEntry>> {
    LIVE_FACTORIES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn live_providers() -> &'static Mutex<HashMap<usize, ProviderEntry>> {
    LIVE_PROVIDERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pin_factory(ptr: *const c_void) -> Option<Arc<FactoryState>> {
    if ptr.is_null() {
        return None;
    }
    live_factories()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(ptr as usize))
        .map(|entry| Arc::clone(&entry.state))
}

fn pin_provider(ptr: *const c_void) -> Option<Arc<ProviderState>> {
    if ptr.is_null() {
        return None;
    }
    live_providers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(ptr as usize))
        .map(|entry| Arc::clone(&entry.state))
}

// ---------------------------------------------------------------------------
// In-process oplock conflict detection & `kernel32/file.rs` break hook
// ---------------------------------------------------------------------------

#[inline]
fn is_mutating_access(access: u32) -> bool {
    (access
        & (GENERIC_WRITE
            | GENERIC_ALL
            | FILE_WRITE_DATA
            | FILE_APPEND_DATA
            | FILE_WRITE_EA
            | FILE_WRITE_ATTRIBUTES
            | DELETE_ACCESS
            | WRITE_DAC
            | WRITE_OWNER))
        != 0
}

#[inline]
fn is_data_read_access(access: u32) -> bool {
    (access & (GENERIC_READ | GENERIC_EXECUTE | GENERIC_ALL | FILE_READ_DATA | FILE_EXECUTE)) != 0
}

#[inline]
fn conflicts_with_rh_oplock(access: u32, share: u32) -> bool {
    is_mutating_access(access) || (is_data_read_access(access) && (share & FILE_SHARE_READ) == 0)
}

/// Serialize the final share reservation with the last grant-time probe.
/// Breaking a lease may run guest Release and install another lease, so
/// recheck after each unlocked break and bound adversarial reentry.
pub(crate) fn reserve_guest_file_open(
    fd: BorrowedFd<'_>,
    host_path: &Path,
    access: u32,
    share: u32,
) -> Result<Arc<FileShareLease>, u32> {
    if !conflicts_with_rh_oplock(access, share) {
        return reserve_file_share(fd, access, share);
    }
    let mut reg = oplock_registry().lock().unwrap_or_else(|e| e.into_inner());
    if reg.leases.is_empty() {
        return reserve_file_share(fd, access, share);
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } != 0 {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let file_id = (st.st_dev as u64, st.st_ino as u64);
    for _ in 0..16 {
        let parent = host_path.parent().filter(|_| is_mutating_access(access))
            .and_then(|dir| std::fs::metadata(dir).ok()).map(|m| (m.dev(), m.ino()));
        if !reg.leases.iter().any(|l| l.file_id == file_id ||
            (parent.is_some() && l.watch_dir_id == parent)) {
            return reserve_file_share(fd, access, share);
        }
        drop(reg);
        notify_guest_file_conflict(file_id, parent, access, share);
        reg = oplock_registry().lock().unwrap_or_else(|e| e.into_inner());
    }
    Err(err::ERROR_SHARING_VIOLATION)
}

/// Break leases by inode and optional parent directory identity.
fn notify_guest_file_conflict(
    file_id: FileId,
    parent_dir_id: Option<FileId>,
    access: u32,
    share: u32,
) {
    if ACTIVE_OPLOCK_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    let file_conflict = conflicts_with_rh_oplock(access, share);
    let folder_conflict = parent_dir_id.is_some() && is_mutating_access(access);
    if !file_conflict && !folder_conflict {
        return;
    }

    struct BrokenWork {
        _provider_pin: Arc<ProviderState>,
        file_hold: Option<FileHold>,
        event: Option<Arc<Event>>,
        weak_cb: Option<WeakComRef>,
    }

    let broken: Vec<BrokenWork> = {
        let mut reg = oplock_registry().lock().unwrap_or_else(|e| e.into_inner());
        let mut matched = Vec::new();
        let mut i = 0;
        while i < reg.leases.len() {
            let hit = (file_conflict && reg.leases[i].file_id == file_id)
                || (folder_conflict && reg.leases[i].watch_dir_id == parent_dir_id);
            if hit {
                matched.push(reg.leases.swap_remove(i));
            } else {
                i += 1;
            }
        }
        ACTIVE_OPLOCK_COUNT.store(reg.leases.len(), Ordering::Release);

        let mut work = Vec::with_capacity(matched.len());
        for lease in matched {
            let Some(provider) = lease.provider.upgrade() else {
                continue;
            };
            let mut inner = provider.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.phase == OplockPhase::Active && inner.lease_id == Some(lease.lease_id) {
                inner.phase = OplockPhase::Broken;
                inner.lease_id = None;
                let file_hold = inner.file_hold.take();
                let event = inner.event.clone();
                let weak_cb = inner.weak_callback.take();
                drop(inner);
                work.push(BrokenWork {
                    _provider_pin: provider,
                    file_hold,
                    event,
                    weak_cb,
                });
            }
        }
        work
    };

    // Execute all side effects outside locks while holding each provider pin:
    // 1. Release private file leases first so the conflicting open can proceed.
    // 2. Signal the manual-reset event so waiters wake immediately.
    // 3. Release any weak callback reference (reentry-safe, unlocked).
    for item in broken {
        drop(item.file_hold);
        if let Some(ev) = item.event {
            ev.set();
        }
        drop(item.weak_cb);
    }
}

fn unregister_lease_locked(reg: &mut OplockRegistry, lease_id: u64) {
    if let Some(pos) = reg.leases.iter().position(|l| l.lease_id == lease_id) {
        reg.leases.swap_remove(pos);
        ACTIVE_OPLOCK_COUNT.store(reg.leases.len(), Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// COplockProvider (`IOplockProvider` + aggregated FTM `IMarshal`/`IAgileObject`)
// ---------------------------------------------------------------------------

fn oplock_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            oplock_qi as *const () as usize,
            oplock_add_ref as *const () as usize,
            oplock_release as *const () as usize,
            oplock_can_produce as *const () as usize,
            oplock_request as *const () as usize,
            oplock_request_on_handle as *const () as usize,
            oplock_get_duplicate_handle as *const () as usize,
            oplock_relinquish as *const () as usize,
            oplock_request_without_activity as *const () as usize,
        ]
    })
}

unsafe fn create_oplock_provider_object() -> Result<*mut c_void, HRESULT> {
    let vtbl = oplock_vtable();
    let mut map = live_providers().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_LIVE_PROVIDERS || map.try_reserve(1).is_err() {
        return Err(E_OUTOFMEMORY);
    }
    let stub = Box::into_raw(Box::new(ComStub { vtbl })) as usize;
    let state = Arc::new(ProviderState {
        stub,
        inner: Mutex::new(ProviderInner::default()),
    });
    map.insert(stub, ProviderEntry { com_refs: 1, state });
    Ok(stub as *mut c_void)
}

unsafe fn teardown_provider(provider: &ProviderState) {
    let (file_hold, event, weak_cb, ftm) = {
        let mut reg = oplock_registry().lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = provider.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(id) = inner.lease_id.take() {
            unregister_lease_locked(&mut reg, id);
        }
        inner.phase = OplockPhase::Relinquished;
        inner.retired = true;
        (
            inner.file_hold.take(),
            inner.event.take(),
            inner.weak_callback.take(),
            inner.ftm.take(),
        )
    };
    drop(file_hold);
    drop(event);
    drop(weak_cb);
    drop(ftm);
}

unsafe fn get_or_create_ftm(provider: &Arc<ProviderState>) -> Result<Arc<OwnedFtm>, HRESULT> {
    {
        let inner = provider.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ftm) = inner.ftm.as_ref() {
            return Ok(Arc::clone(ftm));
        }
    }
    let mut created = null_mut();
    let hr = CoCreateFreeThreadedMarshaler(provider.stub as *mut c_void, &mut created);
    if hr < 0 {
        return Err(hr);
    }
    if created.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let candidate = Arc::new(OwnedFtm(created as usize));
    let (chosen, discarded) = {
        let mut inner = provider.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = inner.ftm.as_ref() {
            (Ok(Arc::clone(existing)), Some(candidate))
        } else if inner.retired {
            (Err(E_INVALIDARG), Some(candidate))
        } else {
            inner.ftm = Some(Arc::clone(&candidate));
            (Ok(candidate), None)
        }
    };
    drop(discarded);
    chosen
}

unsafe extern "win64" fn oplock_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !guest::valid(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    let Some(provider) = pin_provider(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IOPLOCK_PROVIDER {
        let added = {
            let mut map = live_providers().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get_mut(&(this as usize)) {
                entry.com_refs = entry.com_refs.saturating_add(1);
                true
            } else {
                false
            }
        };
        if !added {
            return E_INVALIDARG;
        }
        ppv.write_unaligned(this);
        return S_OK;
    }
    if iid == IID_IMarshal || iid == IID_IAgileObject {
        // Keep `provider` declared before `ftm` so `ftm` drops before `provider`
        // if a concurrent Release retires the object during QI.
        let ftm = match get_or_create_ftm(&provider) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        let mut iface = null_mut();
        let hr = com_call_qi(ftm.as_ptr(), &iid, &mut iface);
        if hr >= 0 {
            ppv.write_unaligned(iface);
        }
        return hr;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn oplock_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut map = live_providers().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return 0;
    };
    entry.com_refs = entry.com_refs.saturating_add(1);
    entry.com_refs
}

unsafe extern "win64" fn oplock_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let removed = {
        let mut map = live_providers().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return 0;
        };
        if entry.com_refs > 1 {
            entry.com_refs -= 1;
            return entry.com_refs;
        }
        map.remove(&(this as usize))
    };
    if let Some(entry) = removed {
        teardown_provider(&entry.state);
        drop(entry);
    }
    0
}

/// `IOplockProvider::CanProduceOplock(PCWSTR path)` (retail RVA `0x3a5b0`).
unsafe extern "win64" fn oplock_can_produce(this: *mut c_void, path: *const u16) -> HRESULT {
    let Some(_provider) = pin_provider(this) else {
        return E_INVALIDARG;
    };
    if path.is_null() {
        return E_INVALIDARG;
    }
    let Some(wide) = read_checked_wide_z(path, MAX_PATH_UNITS) else {
        return E_POINTER;
    };
    if PathIsNetworkPathW(wide.as_ptr()) != FALSE {
        return E_INVALIDARG;
    }
    if PathGetDriveNumberW(wide.as_ptr()) == -1 {
        return E_INVALIDARG;
    }
    S_OK
}

fn begin_oplock_request(provider: &ProviderState) -> bool {
    let mut inner = provider.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.phase != OplockPhase::Idle {
        return false;
    }
    inner.phase = OplockPhase::Requesting;
    true
}

fn abort_oplock_request(provider: &ProviderState) {
    let mut inner = provider.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.phase == OplockPhase::Requesting {
        inner.phase = OplockPhase::Idle;
    }
}

/// Probe whether any active in-process handle currently holds conflicting
/// access (write/delete or deny-read) on `fd`. Drops the temporary probe lease
/// immediately on success.
fn probe_no_conflicting_access(fd: BorrowedFd<'_>) -> Result<(), HRESULT> {
    match reserve_file_share(fd, GENERIC_READ, FILE_SHARE_READ) {
        Ok(probe_lease) => {
            drop(probe_lease);
            Ok(())
        }
        Err(_) => Err(HRESULT_ERROR_OPLOCK_NOT_GRANTED),
    }
}

/// Open a private host file descriptor + non-blocking shared-read lease for
/// `RequestOplock(path, ...)`. Never touches the guest handle table.
fn open_private_disk_file(
    host: &Path,
    open_reparse_point: bool,
) -> Result<(FileHold, FileId), HRESULT> {
    let map_io = |e: &std::io::Error| -> HRESULT {
        let code = match e.raw_os_error() {
            Some(libc::ENOENT) => {
                if host.parent().is_some_and(Path::exists) {
                    err::ERROR_FILE_NOT_FOUND
                } else {
                    err::ERROR_PATH_NOT_FOUND
                }
            }
            Some(libc::ELOOP) => err::ERROR_ACCESS_DENIED,
            Some(raw) => errno_to_win32(raw),
            None => err::ERROR_INVALID_FUNCTION,
        };
        hresult_from_win32(code)
    };

    let sym_meta = std::fs::symlink_metadata(host).map_err(|e| map_io(&e))?;
    if sym_meta.is_dir() {
        return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
    }

    let mut oo = File::options();
    oo.read(true);
    let custom = if open_reparse_point {
        libc::O_NOFOLLOW | libc::O_NONBLOCK
    } else {
        libc::O_NONBLOCK
    };
    oo.custom_flags(custom);
    let file = oo.open(host).map_err(|e| map_io(&e))?;
    let meta = file.metadata().map_err(|e| map_io(&e))?;
    if meta.is_dir() {
        return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
    }
    if !meta.is_file() {
        return Err(S_FALSE);
    }

    // Step 1: Acquire a shared-read lease (`FILE_SHARE_ALL`) so a deny-read
    // open fails with ERROR_SHARING_VIOLATION, while future conflicting opens
    // still reach `kernel32/file.rs`'s break hook cleanly.
    let hold_lease =
        reserve_file_share(file.as_fd(), GENERIC_READ, FILE_SHARE_ALL).map_err(|code| {
            if code == err::ERROR_SHARING_VIOLATION {
                HRESULT_ERROR_SHARING_VIOLATION
            } else {
                hresult_from_win32(code)
            }
        })?;

    // Step 2: Verify no existing handle holds WRITE or DELETE access.
    if let Err(hr) = probe_no_conflicting_access(file.as_fd()) {
        drop(hold_lease);
        drop(file);
        return Err(hr);
    }

    let file_id = (meta.dev(), meta.ino());
    Ok((
        FileHold::Private {
            _lease: hold_lease,
            _file: file,
        },
        file_id,
    ))
}

/// Acquire a private `Arc<FileObj>` reference from a guest file handle and
/// verify it is a regular disk file with no conflicting active access.
fn prepare_handle_oplock(
    h_file: HANDLE,
    with_folder_event: bool,
) -> Result<(FileHold, FileId, Option<FileId>), HRESULT> {
    if h_file.is_null() || h_file == INVALID_HANDLE_VALUE {
        return Err(HRESULT_ERROR_INVALID_HANDLE);
    }
    let Some(file_obj) = get_file(h_file) else {
        return Err(HRESULT_ERROR_INVALID_HANDLE);
    };
    if file_obj.kind != FileKind::Disk {
        return Err(S_FALSE);
    }
    let meta = file_obj
        .file()
        .metadata()
        .map_err(|_| HRESULT_ERROR_INVALID_HANDLE)?;
    if !meta.is_file() {
        return Err(S_FALSE);
    }
    probe_no_conflicting_access(file_obj.file().as_fd())?;
    let file_id = (meta.dev(), meta.ino());
    let watch_dir_id = if with_folder_event {
        file_obj
            .host_path
            .as_deref()
            .and_then(Path::parent)
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| (m.dev(), m.ino()))
    } else {
        None
    };
    Ok((FileHold::SharedObj(file_obj), file_id, watch_dir_id))
}

/// Retail `COplockProvider::RequestOplockOnHandleInternal` acquires an
/// `IWeakReference` via `IWeakReferenceSource::GetWeakReference` without
/// holding any internal mutex. Every vtable slot is verified executable before
/// invocation and called directly via `call_guest8`.
unsafe fn acquire_weak_callback(callback: *mut c_void) -> Result<Option<WeakComRef>, HRESULT> {
    if callback.is_null() {
        return Ok(None);
    }
    if !valid_com_vtable(callback, 3) {
        return Err(E_POINTER);
    }
    let Some(qi_fn) = com_method_target(callback, 0) else {
        return Err(E_POINTER);
    };
    let mut weak_src: *mut c_void = null_mut();
    let hr_qi = crate::call_guest8(
        qi_fn,
        callback as u64,
        &IID_IWEAK_REFERENCE_SOURCE as *const Guid as u64,
        &mut weak_src as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr_qi < 0 || weak_src.is_null() {
        return Err(if hr_qi < 0 { hr_qi } else { E_NOINTERFACE });
    }
    let _weak_src_guard = WeakComRef(weak_src as usize);
    if !valid_com_vtable(weak_src, 4) {
        return Err(E_POINTER);
    }
    let Some(get_weak_fn) = com_method_target(weak_src, 3) else {
        return Err(E_POINTER);
    };
    let mut weak_ref: *mut c_void = null_mut();
    let hr_weak = crate::call_guest8(
        get_weak_fn,
        weak_src as u64,
        &mut weak_ref as *mut *mut c_void as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    drop(_weak_src_guard);
    if hr_weak < 0 || weak_ref.is_null() {
        return Err(if hr_weak < 0 { hr_weak } else { E_FAIL });
    }
    if !valid_com_vtable(weak_ref, 3) {
        if let Some(release_fn) = com_method_target(weak_ref, 2) {
            let _ = crate::call_guest8(release_fn, weak_ref as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        return Err(E_POINTER);
    }
    Ok(Some(WeakComRef(weak_ref as usize)))
}

/// Commit a prepared oplock lease after all unlocked callbacks and conflict
/// re-checks succeed. Caller must hold an `Arc<ProviderState>` operation pin
/// and have transitioned `phase` from `Idle` to `Requesting`.
unsafe fn commit_oplock_request(
    provider: &Arc<ProviderState>,
    file_hold: FileHold,
    file_id: FileId,
    watch_dir_id: Option<FileId>,
    callback: *mut c_void,
) -> HRESULT {
    let weak_cb = match acquire_weak_callback(callback) {
        Ok(w) => w,
        Err(hr) => {
            drop(file_hold);
            abort_oplock_request(provider);
            return hr;
        }
    };

    let event = Arc::new(Event::new(true, false, None));

    let commit_err: Option<(HRESULT, FileHold, Option<WeakComRef>)> = {
        let mut reg = oplock_registry().lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = provider.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.phase != OplockPhase::Requesting {
            Some((HRESULT_ERROR_INVALID_STATE, file_hold, weak_cb))
        } else if let Err(hr) = probe_no_conflicting_access(file_hold.borrowed_fd()) {
            inner.phase = OplockPhase::Idle;
            Some((hr, file_hold, weak_cb))
        } else if reg.leases.len() >= MAX_ACTIVE_OPLOCKS || reg.leases.try_reserve(1).is_err() {
            inner.phase = OplockPhase::Idle;
            Some((E_OUTOFMEMORY, file_hold, weak_cb))
        } else {
            reg.next_id = reg.next_id.wrapping_add(1).max(1);
            let lease_id = reg.next_id;
            reg.leases.push(ActiveLease {
                lease_id,
                file_id,
                watch_dir_id,
                provider: Arc::downgrade(provider),
            });
            ACTIVE_OPLOCK_COUNT.store(reg.leases.len(), Ordering::Release);
            inner.phase = OplockPhase::Active;
            inner.lease_id = Some(lease_id);
            inner.file_hold = Some(file_hold);
            inner.event = Some(event);
            inner.weak_callback = weak_cb;
            None
        }
    };

    if let Some((hr, file_hold, weak_cb)) = commit_err {
        drop(file_hold);
        drop(weak_cb);
        return hr;
    }
    S_OK
}

/// `IOplockProvider::RequestOplock(PCWSTR path, REQUEST_OPLOCK_OPTION option, IOplockCallback *cb)`
/// (retail RVA `0x1bda0`).
unsafe extern "win64" fn oplock_request(
    this: *mut c_void,
    path_ptr: *const u16,
    option: u32,
    callback: *mut c_void,
) -> HRESULT {
    let Some(provider) = pin_provider(this) else {
        return E_INVALIDARG;
    };
    if !begin_oplock_request(&provider) {
        return HRESULT_ERROR_INVALID_STATE;
    }
    if path_ptr.is_null() {
        abort_oplock_request(&provider);
        return S_FALSE;
    }
    let Some(wide) = read_checked_wide_z(path_ptr, MAX_PATH_UNITS) else {
        abort_oplock_request(&provider);
        return E_POINTER;
    };
    if PathIsNetworkPathW(wide.as_ptr()) != FALSE {
        abort_oplock_request(&provider);
        return S_FALSE;
    }
    let drive = PathGetDriveNumberW(wide.as_ptr());
    if drive == -1 {
        abort_oplock_request(&provider);
        return S_FALSE;
    }
    let dtype = DriveType(drive);
    if dtype != DRIVE_REMOVABLE && dtype != DRIVE_FIXED {
        abort_oplock_request(&provider);
        return S_FALSE;
    }

    let raw_name = String::from_utf16_lossy(&wide[..wide.len().saturating_sub(1)]);
    let win_path = path::absolute(&raw_name);
    let host = match host_path(&win_path) {
        Ok(p) => p,
        Err(code) => {
            abort_oplock_request(&provider);
            return hresult_from_win32(code);
        }
    };

    let (file_hold, file_id) =
        match open_private_disk_file(&host, option == REQUEST_OPLOCK_OPEN_REPARSE_POINT) {
            Ok(pair) => pair,
            Err(hr) => {
                abort_oplock_request(&provider);
                return hr;
            }
        };

    commit_oplock_request(&provider, file_hold, file_id, None, callback)
}

/// `IOplockProvider::RequestOplockOnHandle(HANDLE hFile, IOplockCallback *cb)`
/// (retail RVA `0x1df00`).
unsafe extern "win64" fn oplock_request_on_handle(
    this: *mut c_void,
    h_file: HANDLE,
    callback: *mut c_void,
) -> HRESULT {
    let Some(provider) = pin_provider(this) else {
        return E_INVALIDARG;
    };
    if !begin_oplock_request(&provider) {
        return HRESULT_ERROR_INVALID_STATE;
    }
    let (file_hold, file_id, watch_dir_id) = match prepare_handle_oplock(h_file, false) {
        Ok(res) => res,
        Err(hr) => {
            abort_oplock_request(&provider);
            return hr;
        }
    };
    commit_oplock_request(&provider, file_hold, file_id, watch_dir_id, callback)
}

/// `IOplockProvider::GetDuplicateOplockHandle(HANDLE *phOut)` (retail RVA `0x58ab0`).
unsafe extern "win64" fn oplock_get_duplicate_handle(
    this: *mut c_void,
    ph_out: *mut HANDLE,
) -> HRESULT {
    if !guest::valid(ph_out as usize, size_of::<HANDLE>(), true) {
        return E_POINTER;
    }
    let Some(provider) = pin_provider(this) else {
        return E_INVALIDARG;
    };
    let event = {
        let inner = provider.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(inner.phase, OplockPhase::Active | OplockPhase::Broken) {
            return HRESULT_ERROR_INVALID_STATE;
        }
        let Some(ev) = inner.event.as_ref() else {
            return HRESULT_ERROR_INVALID_HANDLE_STATE;
        };
        Arc::clone(ev)
    };
    ph_out.write_unaligned(null_mut());
    // Mint a fresh guest handle to the provider's private `Arc<Event>`.
    let dup = handles::insert(event);
    ph_out.write_unaligned(dup);
    S_OK
}

/// `IOplockProvider::RelinquishOplock()` (retail RVA `0x58d60`).
unsafe extern "win64" fn oplock_relinquish(this: *mut c_void) -> HRESULT {
    let Some(provider) = pin_provider(this) else {
        return E_INVALIDARG;
    };
    let released = {
        let mut reg = oplock_registry().lock().unwrap_or_else(|e| e.into_inner());
        let mut inner = provider.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.phase {
            OplockPhase::Active | OplockPhase::Broken => {
                if let Some(id) = inner.lease_id.take() {
                    unregister_lease_locked(&mut reg, id);
                }
                inner.phase = OplockPhase::Relinquished;
                Ok(Some((
                    inner.file_hold.take(),
                    inner.event.take(),
                    inner.weak_callback.take(),
                )))
            }
            OplockPhase::Idle | OplockPhase::Relinquished => Ok(None),
            OplockPhase::Requesting => Err(HRESULT_ERROR_INVALID_STATE),
        }
    };
    match released {
        Ok(Some((file_hold, event, weak_cb))) => {
            // Release all resources outside locks while `_provider` keeps
            // `ProviderState` and `ComStub` pinned across reentrant callbacks.
            drop(file_hold);
            drop(event);
            drop(weak_cb);
            S_OK
        }
        Ok(None) => S_OK,
        Err(hr) => hr,
    }
}

/// `IOplockProvider::RequestOplockWithoutActivityInFolder(HANDLE hFile, IOplockCallback *cb)`
/// (retail RVA `0x81bf0`).
unsafe extern "win64" fn oplock_request_without_activity(
    this: *mut c_void,
    h_file: HANDLE,
    callback: *mut c_void,
) -> HRESULT {
    let Some(provider) = pin_provider(this) else {
        return E_INVALIDARG;
    };
    if !begin_oplock_request(&provider) {
        return HRESULT_ERROR_INVALID_STATE;
    }
    let (file_hold, file_id, watch_dir_id) = match prepare_handle_oplock(h_file, true) {
        Ok(res) => res,
        Err(hr) => {
            abort_oplock_request(&provider);
            return hr;
        }
    };
    commit_oplock_request(&provider, file_hold, file_id, watch_dir_id, callback)
}

// ---------------------------------------------------------------------------
// SimpleClassFactory<COplockProvider> (`IClassFactory`)
// ---------------------------------------------------------------------------

fn factory_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            cf_add_ref as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe fn create_factory_object() -> Result<*mut c_void, HRESULT> {
    let vtbl = factory_vtable();
    let mut map = live_factories().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_LIVE_FACTORIES || map.try_reserve(1).is_err() {
        return Err(E_OUTOFMEMORY);
    }
    let stub = Box::into_raw(Box::new(ComStub { vtbl })) as usize;
    let state = Arc::new(FactoryState { stub });
    map.insert(stub, FactoryEntry { com_refs: 1, state });
    Ok(stub as *mut c_void)
}

unsafe extern "win64" fn cf_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !guest::valid(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_checked_guid(riid) else {
        return E_POINTER;
    };
    let mut map = live_factories().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        entry.com_refs = entry.com_refs.saturating_add(1);
        drop(map);
        ppv.write_unaligned(this);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn cf_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut map = live_factories().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(this as usize)) else {
        return 0;
    };
    entry.com_refs = entry.com_refs.saturating_add(1);
    entry.com_refs
}

unsafe extern "win64" fn cf_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let removed = {
        let mut map = live_factories().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(&(this as usize)) else {
            return 0;
        };
        if entry.com_refs > 1 {
            entry.com_refs -= 1;
            return entry.com_refs;
        }
        map.remove(&(this as usize))
    };
    drop(removed);
    0
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut c_void,
    p_unk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !guest::valid(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    let Some(_factory) = pin_factory(this) else {
        return E_INVALIDARG;
    };
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    SHCreateOplockProvider(riid, ppv)
}

unsafe extern "win64" fn cf_lock_server(this: *mut c_void, lock: BOOL) -> HRESULT {
    if pin_factory(this).is_none() {
        return E_INVALIDARG;
    }
    if lock != FALSE {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_add(1))
        });
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Exported COM factory & `#189 SHCreateOplockProvider`
// ---------------------------------------------------------------------------

/// `shcore.dll!DllGetClassObject` (retail RVA `0x3eaf0`).
pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !guest::valid(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    let Some(clsid) = read_checked_guid(rclsid) else {
        return E_POINTER;
    };
    let Some(iid) = read_checked_guid(riid) else {
        return E_POINTER;
    };
    if clsid != CLSID_OPLOCK_PROVIDER {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    match create_factory_object() {
        Ok(factory) => {
            ppv.write_unaligned(factory);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// `#189` `SHCreateOplockProvider(REFIID riid, void **ppv)` (retail RVA `0x112b0`).
pub(super) unsafe extern "win64" fn SHCreateOplockProvider(
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !guest::valid(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    ppv.write_unaligned(null_mut());
    let Some(iid) = read_checked_guid(riid) else {
        return E_POINTER;
    };
    let obj = match create_oplock_provider_object() {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let hr = oplock_qi(obj, &iid, ppv);
    oplock_release(obj);
    hr
}

// ---------------------------------------------------------------------------
// `#227` `RegisterScaleChangeSink` (device-scoped `IScaleChangeSink`)
// ---------------------------------------------------------------------------

struct SinkComRef(usize);

unsafe impl Send for SinkComRef {}
unsafe impl Sync for SinkComRef {}

impl SinkComRef {
    unsafe fn acquire(obj: *mut c_void) -> Result<Arc<Self>, HRESULT> {
        if !valid_com_vtable(obj, 4) {
            return Err(E_POINTER);
        }
        let Some(add_ref_fn) = com_method_target(obj, 1) else {
            return Err(E_POINTER);
        };
        let _ = crate::call_guest8(add_ref_fn, obj as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Arc::new(Self(obj as usize)))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for SinkComRef {
    fn drop(&mut self) {
        unsafe {
            let obj = self.0 as *mut c_void;
            if let Some(release_fn) = com_method_target(obj, 2) {
                let _ = crate::call_guest8(release_fn, obj as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

struct DeviceSinkEntry {
    reg_id: u64,
    device: i32,
    cookie: u32,
    sink: Arc<SinkComRef>,
}

struct DeviceSinkState {
    next_seq: u32,
    next_reg_id: u64,
    design_scale: Option<u32>,
    last_scale: [u32; 2],
    generation: [u64; 2],
    entries: Vec<DeviceSinkEntry>,
}

static DEVICE_SINKS: OnceLock<Mutex<DeviceSinkState>> = OnceLock::new();

fn device_sinks() -> &'static Mutex<DeviceSinkState> {
    DEVICE_SINKS.get_or_init(|| {
        Mutex::new(DeviceSinkState {
            next_seq: 0,
            next_reg_id: 0,
            design_scale: None,
            last_scale: [0, 0],
            generation: [0, 0],
            entries: Vec::new(),
        })
    })
}

/// `#227` `RegisterScaleChangeSink(DISPLAY_DEVICE_TYPE device, IScaleChangeSink *sink, DWORD *cookie)`
/// (retail `shcore.dll` 10.0.10240 RVA `0x5f630`, 10.0.14393 RVA `0x5ad00`).
pub(super) unsafe extern "win64" fn RegisterScaleChangeSink(
    device: i32,
    sink: *mut c_void,
    cookie: *mut u32,
) -> HRESULT {
    if !guest::valid(cookie as usize, size_of::<u32>(), true) {
        return E_POINTER;
    }
    cookie.write_unaligned(0);
    if !matches!(device, 0 | 1) {
        return E_INVALIDARG;
    }
    let sink_ref = match SinkComRef::acquire(sink) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let current_scale = super::GetScaleFactorForDevice(device) as u32;
    let res: Result<(u32, u64), (HRESULT, Arc<SinkComRef>)> = {
        let mut state = device_sinks().lock().unwrap_or_else(|e| e.into_inner());
        if state.entries.len() >= MAX_DEVICE_SINKS || state.entries.try_reserve(1).is_err() {
            Err((E_OUTOFMEMORY, sink_ref))
        } else {
            let idx = device as usize;
            if state.last_scale[idx] == 0 {
                state.last_scale[idx] = state.design_scale.unwrap_or(current_scale);
            }
            let token = loop {
                state.next_seq = state.next_seq.wrapping_add(1) & !DEVICE_SINK_COOKIE_BIT;
                if state.next_seq == 0 {
                    state.next_seq = 1;
                }
                let candidate = DEVICE_SINK_COOKIE_BIT | state.next_seq;
                if !state.entries.iter().any(|e| e.cookie == candidate) {
                    break candidate;
                }
            };
            state.next_reg_id = state.next_reg_id.wrapping_add(1).max(1);
            let reg_id = state.next_reg_id;
            state.entries.push(DeviceSinkEntry {
                reg_id,
                device,
                cookie: token,
                sink: sink_ref,
            });
            Ok((token, reg_id))
        }
    };
    match res {
        Ok((token, reg_id)) => {
            if !guest::valid(cookie as usize, size_of::<u32>(), true) {
                let removed = {
                    let mut state = device_sinks().lock().unwrap_or_else(|e| e.into_inner());
                    state
                        .entries
                        .iter()
                        .position(|e| e.device == device && e.cookie == token && e.reg_id == reg_id)
                        .map(|pos| state.entries.swap_remove(pos))
                };
                drop(removed);
                return E_POINTER;
            }
            cookie.write_unaligned(token);
            S_OK
        }
        Err((hr, unused_sink)) => {
            // Release sink reference explicitly outside the registration lock.
            drop(unused_sink);
            hr
        }
    }
}

/// Integration hook for `scales::RevokeScaleChangeNotifications(device, cookie)`.
#[allow(dead_code)]
pub(super) unsafe fn revoke_device_sink(device: i32, cookie: u32) -> HRESULT {
    if !matches!(device, 0 | 1) || (cookie & DEVICE_SINK_COOKIE_BIT) == 0 {
        return E_INVALIDARG;
    }
    let removed = {
        let mut state = device_sinks().lock().unwrap_or_else(|e| e.into_inner());
        let Some(pos) = state
            .entries
            .iter()
            .position(|e| e.device == device && e.cookie == cookie)
        else {
            return E_INVALIDARG;
        };
        state.entries.swap_remove(pos)
    };
    // Release sink reference outside the lock for callback reentry safety.
    drop(removed);
    S_OK
}

struct PendingScaleDelivery {
    dev: usize,
    cookie: u32,
    reg_id: u64,
    generation: u64,
    scale: u32,
}

unsafe fn dispatch_device_scale_changes(deliveries: Vec<PendingScaleDelivery>) {
    for item in deliveries {
        // Re-check generation and live registration before each callback so
        // reentrant revokes skip removed sinks and newer scale updates suppress
        // superseded deliveries. Hold an operation pin (`Arc<SinkComRef>`)
        // across the unlocked `ScaleChanged` call.
        let sink_pin = {
            let state = device_sinks().lock().unwrap_or_else(|e| e.into_inner());
            if state.generation[item.dev] != item.generation {
                continue;
            }
            let Some(entry) = state.entries.iter().find(|e| {
                e.device as usize == item.dev
                    && e.cookie == item.cookie
                    && e.reg_id == item.reg_id
            }) else {
                continue;
            };
            Arc::clone(&entry.sink)
        };
        let obj = sink_pin.as_ptr();
        if let Some(scale_changed_fn) = com_method_target(obj, 3) {
            let _ = crate::call_guest8(
                scale_changed_fn,
                obj as u64,
                item.scale as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
        }
        drop(sink_pin);
    }
}

/// Integration hook for `scale54::SetDesignModeScaleFactor`.
#[allow(dead_code)]
pub(super) unsafe fn notify_device_sinks(scale: u32) {
    let deliveries: Vec<PendingScaleDelivery> = {
        let mut state = device_sinks().lock().unwrap_or_else(|e| e.into_inner());
        state.design_scale = Some(scale);
        let mut out = Vec::new();
        for dev in 0..2usize {
            if state.last_scale[dev] != scale {
                state.last_scale[dev] = scale;
                state.generation[dev] = state.generation[dev].wrapping_add(1);
                let generation = state.generation[dev];
                for entry in &state.entries {
                    if entry.device as usize == dev {
                        out.push(PendingScaleDelivery {
                            dev,
                            cookie: entry.cookie,
                            reg_id: entry.reg_id,
                            generation,
                            scale,
                        });
                    }
                }
            }
        }
        out
    };
    dispatch_device_scale_changes(deliveries);
}

/// Integration hook for `scales::display_scales_changed` and
/// `scale54::UpdateScalingInfoCache`.
#[allow(dead_code)]
pub(super) unsafe fn refresh_device_sinks() {
    let primary = super::GetScaleFactorForDevice(0) as u32;
    let immersive = super::GetScaleFactorForDevice(1) as u32;
    let deliveries: Vec<PendingScaleDelivery> = {
        let mut state = device_sinks().lock().unwrap_or_else(|e| e.into_inner());
        let scales = [
            state.design_scale.unwrap_or(primary),
            state.design_scale.unwrap_or(immersive),
        ];
        let mut out = Vec::new();
        for dev in 0..2usize {
            if state.last_scale[dev] != scales[dev] {
                state.last_scale[dev] = scales[dev];
                state.generation[dev] = state.generation[dev].wrapping_add(1);
                let generation = state.generation[dev];
                for entry in &state.entries {
                    if entry.device as usize == dev {
                        out.push(PendingScaleDelivery {
                            dev,
                            cookie: entry.cookie,
                            reg_id: entry.reg_id,
                            generation,
                            scale: scales[dev],
                        });
                    }
                }
            }
        }
        out
    };
    dispatch_device_scale_changes(deliveries);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot, register_vtable};
    use crate::kernel32::file::{CreateFileW, DeleteFileW, WriteFile};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, MEM_COMMIT, PAGE_READWRITE};
    use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
    use crate::types::TRUE;
    use std::ptr::null;
    use std::sync::atomic::{AtomicI32, AtomicPtr};

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    const CREATE_ALWAYS: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;

    #[repr(C)]
    struct MockWeakRef {
        vtbl: *const usize,
        refs: AtomicI32,
        reenter_provider: AtomicPtr<c_void>,
        reenter_hr: AtomicI32,
        reenter_dup_signaled: AtomicI32,
    }

    unsafe extern "win64" fn weak_qi(
        this: *mut MockWeakRef,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if !riid.is_null() && riid.read_unaligned() == IID_IUnknown {
            weak_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn weak_add_ref(this: *mut MockWeakRef) -> u32 {
        ((*this).refs.fetch_add(1, Ordering::SeqCst) + 1) as u32
    }

    unsafe extern "win64" fn weak_release(this: *mut MockWeakRef) -> u32 {
        let prov = (*this)
            .reenter_provider
            .swap(null_mut(), Ordering::AcqRel);
        if !prov.is_null() {
            let mut dup: HANDLE = null_mut();
            let dup_hr = com_call_slot(prov, 6, &mut dup as *mut HANDLE as u64, 0, 0);
            if dup_hr == S_OK && !dup.is_null() {
                let w = WaitForSingleObject(dup, 0);
                (*this)
                    .reenter_dup_signaled
                    .store(if w == WAIT_OBJECT_0 { 1 } else { 0 }, Ordering::SeqCst);
                CloseHandle(dup);
            }
            let hr = com_call_slot(prov, 7, 0, 0, 0); // RelinquishOplock reentrant
            (*this).reenter_hr.store(hr, Ordering::SeqCst);
        }
        ((*this).refs.fetch_sub(1, Ordering::SeqCst) - 1) as u32
    }

    #[repr(C)]
    struct MockCallback {
        vtbl: *const usize,
        refs: AtomicI32,
        weak: *mut MockWeakRef,
        support_weak: bool,
        reenter_provider: *mut c_void,
        reenter_hr: AtomicI32,
    }

    unsafe extern "win64" fn cb_qi(
        this: *mut MockCallback,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if riid.is_null() {
            return E_POINTER;
        }
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || (iid == IID_IWEAK_REFERENCE_SOURCE && (*this).support_weak) {
            cb_add_ref(this);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn cb_add_ref(this: *mut MockCallback) -> u32 {
        ((*this).refs.fetch_add(1, Ordering::SeqCst) + 1) as u32
    }

    unsafe extern "win64" fn cb_release(this: *mut MockCallback) -> u32 {
        ((*this).refs.fetch_sub(1, Ordering::SeqCst) - 1) as u32
    }

    unsafe extern "win64" fn cb_get_weak(
        this: *mut MockCallback,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !(*this).reenter_provider.is_null() {
            // Reentering RelinquishOplock while RequestOplock is in progress
            // must return ERROR_INVALID_STATE without deadlocking.
            let hr = com_call_slot((*this).reenter_provider, 7, 0, 0, 0);
            (*this).reenter_hr.store(hr, Ordering::SeqCst);
        }
        if out.is_null() || (*this).weak.is_null() {
            return E_POINTER;
        }
        weak_add_ref((*this).weak);
        out.write_unaligned((*this).weak.cast());
        S_OK
    }

    #[repr(C)]
    struct MockScaleSink {
        vtbl: *const usize,
        refs: AtomicI32,
        calls: AtomicU32,
        last_scale: AtomicU32,
        revoke_target_device: AtomicI32,
        revoke_target_cookie: AtomicU32,
        reenter_scale: AtomicU32,
    }

    unsafe extern "win64" fn scale_sink_qi(
        _this: *mut MockScaleSink,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !ppv.is_null() {
            ppv.write_unaligned(null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn scale_sink_add_ref(this: *mut MockScaleSink) -> u32 {
        ((*this).refs.fetch_add(1, Ordering::SeqCst) + 1) as u32
    }

    unsafe extern "win64" fn scale_sink_release(this: *mut MockScaleSink) -> u32 {
        ((*this).refs.fetch_sub(1, Ordering::SeqCst) - 1) as u32
    }

    unsafe extern "win64" fn scale_sink_changed(this: *mut MockScaleSink, scale: u32) -> HRESULT {
        (*this).last_scale.store(scale, Ordering::SeqCst);
        (*this).calls.fetch_add(1, Ordering::SeqCst);
        let cookie = (*this).revoke_target_cookie.swap(0, Ordering::AcqRel);
        if cookie != 0 {
            let dev = (*this).revoke_target_device.load(Ordering::Acquire);
            assert_eq!(revoke_device_sink(dev, cookie), S_OK);
        }
        let next_scale = (*this).reenter_scale.swap(0, Ordering::AcqRel);
        if next_scale != 0 {
            notify_device_sinks(next_scale);
        }
        S_OK
    }

    unsafe fn make_temp_win_file(tag: &str) -> Vec<u16> {
        let path_buf: Vec<u16> = format!("O:\\shcore_factory137_{tag}.bin\0").encode_utf16().collect();
        let h = CreateFileW(
            path_buf.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ,
            null_mut(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        assert!(h != INVALID_HANDLE_VALUE && !h.is_null());
        let payload = b"shcore-oplock-test";
        let mut written = 0u32;
        assert_ne!(
            WriteFile(
                h,
                payload.as_ptr().cast(),
                payload.len() as u32,
                &mut written,
                null_mut(),
            ),
            FALSE
        );
        assert_ne!(CloseHandle(h), FALSE);
        path_buf
    }

    #[test]
    fn dll_get_class_object_and_oplock_com_identity_and_lifecycle() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Parameter & unknown-CLSID validation with unaligned output slot.
            let mut raw = [0x5au8; 10];
            let unaligned_out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                DllGetClassObject(&CLSID_OPLOCK_PROVIDER, &IID_IClassFactory, null_mut()),
                E_POINTER
            );
            assert_eq!(
                DllGetClassObject(null(), &IID_IClassFactory, unaligned_out),
                E_POINTER
            );
            assert!(unaligned_out.read_unaligned().is_null());
            assert_eq!((raw[0], raw[9]), (0x5a, 0x5a));

            let unknown_clsid = guid("7e57f418-1f71-4411-9e09-45884f4f4714");
            assert_eq!(
                DllGetClassObject(&unknown_clsid, &IID_IClassFactory, unaligned_out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert_eq!(
                DllGetClassObject(&CLSID_OPLOCK_PROVIDER, &IID_IOPLOCK_PROVIDER, unaligned_out),
                E_NOINTERFACE
            );

            // Obtain IClassFactory for CLSID_OplockProvider.
            assert_eq!(
                DllGetClassObject(&CLSID_OPLOCK_PROVIDER, &IID_IClassFactory, unaligned_out),
                S_OK
            );
            let factory = unaligned_out.read_unaligned();
            assert!(!factory.is_null());
            assert_eq!((raw[0], raw[9]), (0x5a, 0x5a));

            // LockServer + non-aggregatable CreateInstance check.
            assert_eq!(com_call_slot(factory, 4, 1, 0, 0), S_OK);
            assert_eq!(com_call_slot(factory, 4, 0, 0, 0), S_OK);
            let mut inst: *mut c_void = null_mut();
            assert_eq!(
                com_call_slot(
                    factory,
                    3,
                    factory as u64,
                    &IID_IOPLOCK_PROVIDER as *const Guid as u64,
                    &mut inst as *mut *mut c_void as u64,
                ),
                CLASS_E_NOAGGREGATION
            );
            assert!(inst.is_null());

            // Create COplockProvider via factory and check COM identity across
            // IUnknown, IOplockProvider, IAgileObject, and aggregated IMarshal.
            assert_eq!(
                com_call_slot(
                    factory,
                    3,
                    0,
                    &IID_IOPLOCK_PROVIDER as *const Guid as u64,
                    &mut inst as *mut *mut c_void as u64,
                ),
                S_OK
            );
            assert!(!inst.is_null());

            let mut unk1 = null_mut();
            let mut agile = null_mut();
            let mut marshal = null_mut();
            let mut unk_from_marshal = null_mut();
            let mut unk_from_agile = null_mut();
            assert_eq!(com_call_qi(inst, &IID_IUnknown, &mut unk1), S_OK);
            assert_eq!(com_call_qi(inst, &IID_IAgileObject, &mut agile), S_OK);
            assert_eq!(com_call_qi(inst, &IID_IMarshal, &mut marshal), S_OK);
            assert!(!agile.is_null() && !marshal.is_null());
            assert_eq!(com_call_qi(marshal, &IID_IUnknown, &mut unk_from_marshal), S_OK);
            assert_eq!(com_call_qi(agile, &IID_IUnknown, &mut unk_from_agile), S_OK);
            assert_eq!(unk1, inst);
            assert_eq!(unk_from_marshal, unk1);
            assert_eq!(unk_from_agile, unk1);
            let mut missing = null_mut();
            assert_eq!(
                com_call_qi(inst, &IID_IClassFactory, &mut missing),
                E_NOINTERFACE
            );
            assert!(missing.is_null());

            com_call_release(unk_from_agile);
            com_call_release(unk_from_marshal);
            com_call_release(marshal);
            com_call_release(agile);
            com_call_release(unk1);
            assert_eq!(com_call_release(inst), 0);
            assert_eq!(com_call_release(factory), 0);
        }
    }

    #[test]
    fn oplock_provider_path_handle_weak_callback_reentry_and_relinquish() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _mount = crate::path::tests::temp_mount(r"O:\");
            let file_path = make_temp_win_file("oplock_flow");

            // #189 SHCreateOplockProvider direct creation.
            let mut prov = null_mut();
            assert_eq!(SHCreateOplockProvider(null(), &mut prov), E_POINTER);
            assert_eq!(SHCreateOplockProvider(&IID_IOPLOCK_PROVIDER, null_mut()), E_POINTER);
            assert_eq!(
                SHCreateOplockProvider(&IID_IClassFactory, &mut prov),
                E_NOINTERFACE
            );
            assert_eq!(SHCreateOplockProvider(&IID_IOPLOCK_PROVIDER, &mut prov), S_OK);
            assert!(!prov.is_null());

            // CanProduceOplock checks.
            let unc = crate::strings::to_wide_z("\\\\server\\share\\file.txt");
            let rel = crate::strings::to_wide_z("relative.txt");
            assert_eq!(com_call_slot(prov, 3, 0, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(prov, 3, unc.as_ptr() as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(prov, 3, rel.as_ptr() as u64, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(prov, 3, file_path.as_ptr() as u64, 0, 0), S_OK);

            // Idle state: GetDuplicateOplockHandle -> ERROR_INVALID_STATE; Relinquish -> S_OK.
            let mut dup_h: HANDLE = null_mut();
            assert_eq!(
                com_call_slot(prov, 6, &mut dup_h as *mut HANDLE as u64, 0, 0),
                HRESULT_ERROR_INVALID_STATE
            );
            assert_eq!(com_call_slot(prov, 7, 0, 0, 0), S_OK);

            // RequestOplock on UNC returns S_FALSE and leaves state Idle.
            assert_eq!(com_call_slot(prov, 4, unc.as_ptr() as u64, 0, 0), S_FALSE);

            // Callback without IWeakReferenceSource fails E_NOINTERFACE and stays Idle.
            let weak_vtbl = register_vtable([
                weak_qi as *const () as usize,
                weak_add_ref as *const () as usize,
                weak_release as *const () as usize,
            ]);
            let cb_vtbl = register_vtable([
                cb_qi as *const () as usize,
                cb_add_ref as *const () as usize,
                cb_release as *const () as usize,
                cb_get_weak as *const () as usize,
            ]);
            let mut weak_obj = MockWeakRef {
                vtbl: weak_vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                reenter_provider: AtomicPtr::new(null_mut()),
                reenter_hr: AtomicI32::new(-1),
                reenter_dup_signaled: AtomicI32::new(-1),
            };
            let mut bad_cb = MockCallback {
                vtbl: cb_vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                weak: &mut weak_obj,
                support_weak: false,
                reenter_provider: null_mut(),
                reenter_hr: AtomicI32::new(0),
            };
            assert_eq!(
                com_call_slot(
                    prov,
                    4,
                    file_path.as_ptr() as u64,
                    0,
                    (&mut bad_cb as *mut MockCallback) as u64,
                ),
                E_NOINTERFACE
            );
            assert_eq!(bad_cb.refs.load(Ordering::SeqCst), 1);

            // Non-executable callback vtable slot must be rejected with E_POINTER.
            let rw_page = VirtualAlloc(null_mut(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!rw_page.is_null());
            let non_exec_vtbl = [
                rw_page as usize,
                cb_add_ref as *const () as usize,
                cb_release as *const () as usize,
                cb_get_weak as *const () as usize,
            ];
            let mut non_exec_cb = MockCallback {
                vtbl: non_exec_vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                weak: &mut weak_obj,
                support_weak: true,
                reenter_provider: null_mut(),
                reenter_hr: AtomicI32::new(0),
            };
            assert_eq!(
                com_call_slot(
                    prov,
                    4,
                    file_path.as_ptr() as u64,
                    0,
                    (&mut non_exec_cb as *mut MockCallback) as u64,
                ),
                E_POINTER
            );
            assert_ne!(VirtualFree(rw_page, 0, MEM_RELEASE), FALSE);

            // RequestOplock with weak callback + reentrant RelinquishOplock probe.
            let mut good_cb = MockCallback {
                vtbl: cb_vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                weak: &mut weak_obj,
                support_weak: true,
                reenter_provider: prov,
                reenter_hr: AtomicI32::new(0),
            };
            assert_eq!(
                com_call_slot(
                    prov,
                    4,
                    file_path.as_ptr() as u64,
                    REQUEST_OPLOCK_OPEN_REPARSE_POINT as u64,
                    (&mut good_cb as *mut MockCallback) as u64,
                ),
                S_OK
            );
            assert_eq!(good_cb.reenter_hr.load(Ordering::SeqCst), HRESULT_ERROR_INVALID_STATE);
            assert_eq!(good_cb.refs.load(Ordering::SeqCst), 1);
            assert_eq!(weak_obj.refs.load(Ordering::SeqCst), 2);

            // Second RequestOplock while Active returns ERROR_INVALID_STATE.
            assert_eq!(
                com_call_slot(prov, 4, file_path.as_ptr() as u64, 0, 0),
                HRESULT_ERROR_INVALID_STATE
            );

            // GetDuplicateOplockHandle returns a live unsignaled manual-reset event.
            let mut raw_h = [0xbbu8; 10];
            let unaligned_h = raw_h.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(com_call_slot(prov, 6, unaligned_h as u64, 0, 0), S_OK);
            let ev = unaligned_h.read_unaligned();
            assert!(!ev.is_null() && ev != INVALID_HANDLE_VALUE);
            assert_eq!((raw_h[0], raw_h[9]), (0xbb, 0xbb));
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);
            assert_ne!(CloseHandle(ev), FALSE);

            // RelinquishOplock releases weak callback (testing reentrant Relinquish
            // from inside weak_release) and enters terminal Relinquished state.
            weak_obj.reenter_provider.store(prov, Ordering::Release);
            assert_eq!(com_call_slot(prov, 7, 0, 0, 0), S_OK);
            assert_eq!(weak_obj.reenter_hr.load(Ordering::SeqCst), S_OK);
            assert_eq!(weak_obj.refs.load(Ordering::SeqCst), 1);
            assert_eq!(com_call_slot(prov, 7, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(prov, 6, &mut dup_h as *mut HANDLE as u64, 0, 0),
                HRESULT_ERROR_INVALID_STATE
            );
            assert_eq!(
                com_call_slot(prov, 4, file_path.as_ptr() as u64, 0, 0),
                HRESULT_ERROR_INVALID_STATE
            );
            assert_eq!(com_call_release(prov), 0);

            // RequestOplockWithoutActivityInFolder with real file handle vs event handle.
            let mut prov2 = null_mut();
            assert_eq!(SHCreateOplockProvider(&IID_IOPLOCK_PROVIDER, &mut prov2), S_OK);
            let bogus_ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert_eq!(
                com_call_slot(prov2, 8, bogus_ev as u64, 0, 0),
                HRESULT_ERROR_INVALID_HANDLE
            );
            assert_ne!(CloseHandle(bogus_ev), FALSE);

            let fh = CreateFileW(
                file_path.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            assert!(fh != INVALID_HANDLE_VALUE && !fh.is_null());
            assert_eq!(com_call_slot(prov2, 8, fh as u64, 0, 0), S_OK);
            assert_ne!(CloseHandle(fh), FALSE);
            assert_eq!(
                com_call_slot(prov2, 6, &mut dup_h as *mut HANDLE as u64, 0, 0),
                S_OK
            );
            assert_eq!(WaitForSingleObject(dup_h, 0), WAIT_TIMEOUT);
            assert_ne!(CloseHandle(dup_h), FALSE);
            assert_eq!(com_call_release(prov2), 0);

            DeleteFileW(file_path.as_ptr());
        }
    }

    #[test]
    fn oplock_rejects_conflicting_opens_and_breaks_with_event_signalling_and_reentry() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _mount = crate::path::tests::temp_mount(r"O:\");
            let file_path = make_temp_win_file("oplock_break");
            let sibling_path = make_temp_win_file("oplock_break_sibling");
            let file_win = String::from_utf16_lossy(&file_path[..file_path.len() - 1]);
            let file_host = host_path(&path::absolute(&file_win)).unwrap();
            let sibling_win = String::from_utf16_lossy(&sibling_path[..sibling_path.len() - 1]);
            let sibling_host = host_path(&path::absolute(&sibling_win)).unwrap();

            let mut prov = null_mut();
            assert_eq!(SHCreateOplockProvider(&IID_IOPLOCK_PROVIDER, &mut prov), S_OK);

            // 1. Conflicting existing writer prevents granting an oplock.
            let writer = CreateFileW(
                file_path.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert!(writer != INVALID_HANDLE_VALUE && !writer.is_null());
            assert_eq!(
                com_call_slot(prov, 4, file_path.as_ptr() as u64, 0, 0),
                HRESULT_ERROR_OPLOCK_NOT_GRANTED
            );
            // Also rejected on RequestOplockOnHandle when another handle has write access.
            let reader_while_writer = CreateFileW(
                file_path.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            assert!(reader_while_writer != INVALID_HANDLE_VALUE && !reader_while_writer.is_null());
            assert_eq!(
                com_call_slot(prov, 5, reader_while_writer as u64, 0, 0),
                HRESULT_ERROR_OPLOCK_NOT_GRANTED
            );
            assert_ne!(CloseHandle(reader_while_writer), FALSE);
            assert_ne!(CloseHandle(writer), FALSE);

            // 2. Conflicting exclusive (deny-read) handle fails with ERROR_SHARING_VIOLATION.
            let excl = CreateFileW(
                file_path.as_ptr(),
                GENERIC_READ,
                0,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert!(excl != INVALID_HANDLE_VALUE && !excl.is_null());
            assert_eq!(
                com_call_slot(prov, 4, file_path.as_ptr() as u64, 0, 0),
                HRESULT_ERROR_SHARING_VIOLATION
            );
            assert_ne!(CloseHandle(excl), FALSE);

            // 3. Once conflicting handles close, RequestOplock succeeds (provider stayed Idle).
            let weak_vtbl = register_vtable([
                weak_qi as *const () as usize,
                weak_add_ref as *const () as usize,
                weak_release as *const () as usize,
            ]);
            let cb_vtbl = register_vtable([
                cb_qi as *const () as usize,
                cb_add_ref as *const () as usize,
                cb_release as *const () as usize,
                cb_get_weak as *const () as usize,
            ]);
            let mut weak = MockWeakRef {
                vtbl: weak_vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                reenter_provider: AtomicPtr::new(null_mut()),
                reenter_hr: AtomicI32::new(-1),
                reenter_dup_signaled: AtomicI32::new(-1),
            };
            let mut cb = MockCallback {
                vtbl: cb_vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                weak: &mut weak,
                support_weak: true,
                reenter_provider: null_mut(),
                reenter_hr: AtomicI32::new(0),
            };
            assert_eq!(
                com_call_slot(
                    prov,
                    4,
                    file_path.as_ptr() as u64,
                    0,
                    (&mut cb as *mut MockCallback) as u64,
                ),
                S_OK
            );
            assert_eq!(weak.refs.load(Ordering::SeqCst), 2);

            let mut ev1: HANDLE = null_mut();
            let mut ev2: HANDLE = null_mut();
            assert_eq!(com_call_slot(prov, 6, &mut ev1 as *mut HANDLE as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(prov, 6, &mut ev2 as *mut HANDLE as u64, 0, 0), S_OK);
            assert_ne!(ev1, ev2);
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_TIMEOUT);
            // Closing one duplicate handle leaves the other and private event intact.
            assert_ne!(CloseHandle(ev1), FALSE);

            // 4. Non-conflicting shared read does NOT break the RH oplock.
            let probe_fd = File::open(&file_host).unwrap();
            drop(reserve_guest_file_open(
                probe_fd.as_fd(),
                &file_host,
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
            ).unwrap());
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_TIMEOUT);
            assert_eq!(weak.refs.load(Ordering::SeqCst), 2);

            // 5. Conflicting write breaks the oplock, releases the private file lease
            //    immediately, signals the event, and invokes unlocked weak Release.
            weak.reenter_provider.store(prov, Ordering::Release);
            drop(reserve_guest_file_open(
                probe_fd.as_fd(),
                &file_host,
                GENERIC_WRITE,
                FILE_SHARE_ALL,
            ).unwrap());
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_OBJECT_0);
            assert_eq!(weak.reenter_dup_signaled.load(Ordering::SeqCst), 1);
            assert_eq!(weak.reenter_hr.load(Ordering::SeqCst), S_OK);
            assert_eq!(weak.refs.load(Ordering::SeqCst), 1);
            // Private share lease was dropped before returning, so an exclusive write lease succeeds.
            let excl_lease = reserve_file_share(probe_fd.as_fd(), GENERIC_WRITE, 0);
            assert!(excl_lease.is_ok());
            drop(excl_lease);
            drop(probe_fd);
            assert_ne!(CloseHandle(ev2), FALSE);
            assert_eq!(com_call_release(prov), 0);

            // 6. RequestOplockWithoutActivityInFolder breaks on mutating sibling open,
            //    but ignores read-only sibling open.
            let mut prov_dir = null_mut();
            assert_eq!(
                SHCreateOplockProvider(&IID_IOPLOCK_PROVIDER, &mut prov_dir),
                S_OK
            );
            let h_read = CreateFileW(
                file_path.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            assert!(h_read != INVALID_HANDLE_VALUE && !h_read.is_null());
            assert_eq!(com_call_slot(prov_dir, 8, h_read as u64, 0, 0), S_OK);
            assert_ne!(CloseHandle(h_read), FALSE);

            let mut ev_dir: HANDLE = null_mut();
            assert_eq!(
                com_call_slot(prov_dir, 6, &mut ev_dir as *mut HANDLE as u64, 0, 0),
                S_OK
            );
            assert_eq!(WaitForSingleObject(ev_dir, 0), WAIT_TIMEOUT);

            let sib_fd = File::open(&sibling_host).unwrap();
            drop(reserve_guest_file_open(
                sib_fd.as_fd(),
                &sibling_host,
                GENERIC_READ,
                FILE_SHARE_READ,
            ).unwrap());
            assert_eq!(WaitForSingleObject(ev_dir, 0), WAIT_TIMEOUT);

            drop(reserve_guest_file_open(
                sib_fd.as_fd(),
                &sibling_host,
                GENERIC_WRITE,
                FILE_SHARE_ALL,
            ).unwrap());
            assert_eq!(WaitForSingleObject(ev_dir, 0), WAIT_OBJECT_0);
            // GetDuplicateOplockHandle while Broken (before Relinquish) yields signaled event.
            let mut ev_after: HANDLE = null_mut();
            assert_eq!(
                com_call_slot(prov_dir, 6, &mut ev_after as *mut HANDLE as u64, 0, 0),
                S_OK
            );
            assert_eq!(WaitForSingleObject(ev_after, 0), WAIT_OBJECT_0);
            assert_ne!(CloseHandle(ev_after), FALSE);
            assert_ne!(CloseHandle(ev_dir), FALSE);
            drop(sib_fd);
            assert_eq!(com_call_release(prov_dir), 0);

            DeleteFileW(file_path.as_ptr());
            DeleteFileW(sibling_path.as_ptr());
        }
    }

    #[test]
    fn register_scale_change_sink_notify_reentry_and_revoke() {
        let _user_serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            {
                let mut state = device_sinks().lock().unwrap_or_else(|e| e.into_inner());
                state.design_scale = None;
                state.last_scale = [0, 0];
                state.generation = [0, 0];
                state.entries.clear();
            }

            let vtbl = register_vtable([
                scale_sink_qi as *const () as usize,
                scale_sink_add_ref as *const () as usize,
                scale_sink_release as *const () as usize,
                scale_sink_changed as *const () as usize,
            ]);
            let mut sink = MockScaleSink {
                vtbl: vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                calls: AtomicU32::new(0),
                last_scale: AtomicU32::new(0),
                revoke_target_device: AtomicI32::new(0),
                revoke_target_cookie: AtomicU32::new(0),
                reenter_scale: AtomicU32::new(0),
            };
            let sink_ptr = (&mut sink as *mut MockScaleSink).cast::<c_void>();

            // Invalid device / pointer / non-executable slot guards.
            let mut raw = [0xccu8; 6];
            let unaligned_cookie = raw.as_mut_ptr().add(1).cast::<u32>();
            unaligned_cookie.write_unaligned(0x1234_5678);
            assert_eq!(RegisterScaleChangeSink(0, sink_ptr, null_mut()), E_POINTER);
            assert_eq!(RegisterScaleChangeSink(2, sink_ptr, unaligned_cookie), E_INVALIDARG);
            assert_eq!(unaligned_cookie.read_unaligned(), 0);
            assert_eq!(RegisterScaleChangeSink(0, null_mut(), unaligned_cookie), E_POINTER);
            assert_eq!((raw[0], raw[5]), (0xcc, 0xcc));

            let rw_page = VirtualAlloc(null_mut(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!rw_page.is_null());
            let bad_exec_vtbl = [
                scale_sink_qi as *const () as usize,
                scale_sink_add_ref as *const () as usize,
                scale_sink_release as *const () as usize,
                rw_page as usize,
            ];
            let mut bad_exec_sink = MockScaleSink {
                vtbl: bad_exec_vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                calls: AtomicU32::new(0),
                last_scale: AtomicU32::new(0),
                revoke_target_device: AtomicI32::new(0),
                revoke_target_cookie: AtomicU32::new(0),
                reenter_scale: AtomicU32::new(0),
            };
            assert_eq!(
                RegisterScaleChangeSink(
                    0,
                    (&mut bad_exec_sink as *mut MockScaleSink).cast(),
                    unaligned_cookie,
                ),
                E_POINTER
            );
            assert_eq!(bad_exec_sink.refs.load(Ordering::SeqCst), 1);
            assert_ne!(VirtualFree(rw_page, 0, MEM_RELEASE), FALSE);

            // Positive registration on DEVICE_PRIMARY (0).
            assert_eq!(RegisterScaleChangeSink(0, sink_ptr, unaligned_cookie), S_OK);
            let cookie = unaligned_cookie.read_unaligned();
            assert_ne!(cookie, 0);
            assert_ne!(cookie & DEVICE_SINK_COOKIE_BIT, 0);
            assert_eq!(sink.refs.load(Ordering::SeqCst), 2);
            assert_eq!((raw[0], raw[5]), (0xcc, 0xcc));

            // Scale notification fires only on change.
            let initial = super::super::GetScaleFactorForDevice(0) as u32;
            let next = if initial == 200 { 150 } else { 200 };
            notify_device_sinks(next);
            assert_eq!(sink.calls.load(Ordering::SeqCst), 1);
            assert_eq!(sink.last_scale.load(Ordering::SeqCst), next);
            notify_device_sinks(next);
            assert_eq!(sink.calls.load(Ordering::SeqCst), 1);

            // Wrong device revoke fails without dropping sink.
            assert_eq!(revoke_device_sink(1, cookie), E_INVALIDARG);
            assert_eq!(sink.refs.load(Ordering::SeqCst), 2);

            // Reentrant self-revoke inside ScaleChanged must not deadlock or drop early.
            sink.revoke_target_device.store(0, Ordering::Release);
            sink.revoke_target_cookie.store(cookie, Ordering::Release);
            let third = if next == 200 { 125 } else { 200 };
            notify_device_sinks(third);
            assert_eq!(sink.calls.load(Ordering::SeqCst), 2);
            assert_eq!(sink.last_scale.load(Ordering::SeqCst), third);
            assert_eq!(sink.refs.load(Ordering::SeqCst), 1);
            assert_eq!(revoke_device_sink(0, cookie), E_INVALIDARG);

            // Reentrant cross-revoke: sink_a revokes sink_b before sink_b is dispatched.
            let mut sink_a = MockScaleSink {
                vtbl: vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                calls: AtomicU32::new(0),
                last_scale: AtomicU32::new(0),
                revoke_target_device: AtomicI32::new(1),
                revoke_target_cookie: AtomicU32::new(0),
                reenter_scale: AtomicU32::new(0),
            };
            let mut sink_b = MockScaleSink {
                vtbl: vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                calls: AtomicU32::new(0),
                last_scale: AtomicU32::new(0),
                revoke_target_device: AtomicI32::new(0),
                revoke_target_cookie: AtomicU32::new(0),
                reenter_scale: AtomicU32::new(0),
            };
            let mut c_a = 0u32;
            let mut c_b = 0u32;
            assert_eq!(
                RegisterScaleChangeSink(0, (&mut sink_a as *mut MockScaleSink).cast(), &mut c_a),
                S_OK
            );
            assert_eq!(
                RegisterScaleChangeSink(1, (&mut sink_b as *mut MockScaleSink).cast(), &mut c_b),
                S_OK
            );
            sink_a.revoke_target_cookie.store(c_b, Ordering::Release);
            let fourth = 175u32;
            notify_device_sinks(fourth);
            assert_eq!(sink_a.calls.load(Ordering::SeqCst), 1);
            assert_eq!(sink_b.calls.load(Ordering::SeqCst), 0);
            assert_eq!(sink_b.refs.load(Ordering::SeqCst), 1);

            // Generation-aware dispatch: sink_a reentrantly triggers a newer scale;
            // sink_b receives only the newer scale and never the superseded older one.
            assert_eq!(
                RegisterScaleChangeSink(1, (&mut sink_b as *mut MockScaleSink).cast(), &mut c_b),
                S_OK
            );
            sink_a.calls.store(0, Ordering::SeqCst);
            sink_b.calls.store(0, Ordering::SeqCst);
            sink_a.reenter_scale.store(225, Ordering::Release);
            notify_device_sinks(150);
            assert_eq!(sink_a.calls.load(Ordering::SeqCst), 2);
            assert_eq!(sink_a.last_scale.load(Ordering::SeqCst), 225);
            assert_eq!(sink_b.calls.load(Ordering::SeqCst), 1);
            assert_eq!(sink_b.last_scale.load(Ordering::SeqCst), 225);

            assert_eq!(revoke_device_sink(0, c_a), S_OK);
            assert_eq!(revoke_device_sink(1, c_b), S_OK);
            assert_eq!(sink_a.refs.load(Ordering::SeqCst), 1);
            assert_eq!(sink_b.refs.load(Ordering::SeqCst), 1);

            // Reset design_scale state cleanly for other tests.
            {
                let mut state = device_sinks().lock().unwrap_or_else(|e| e.into_inner());
                state.design_scale = None;
                state.last_scale = [0, 0];
                state.generation = [0, 0];
            }
        }
    }
}
