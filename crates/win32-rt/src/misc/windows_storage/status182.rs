//! Verified `windows.storage.dll` info-bar status provider and file-operation
//! recorder factory exports:
//! - `STORAGE_CStatusProvider_CreateInstance`
//!   (retail Win11 `#537`, RVA `0x51e9e0` -> `CStatusProvider_CreateInstance` RVA `0x4df914`;
//!    Wine 12 `@ stub`)
//! - `CFileOperationRecorder_CreateInstance`
//!   (retail Win11 `#112`, RVA `0x36d7e0`; Wine 12 `@ stub`)
//!
//! Consumers & ABI verified read-only against retail x64 `windows.storage.dll` +
//! `Windows.Storage.pdb` and `shell32.dll` + `shell32.pdb`:
//! - `STORAGE_CStatusProvider_CreateInstance` constructs `CStatusProvider`
//!   implementing `IInfoBarMessage` (`{b38db1eb-acc8-4259-a7de-3d17290c43a1}`),
//!   consumed by `CDefCollection::_ShowInfoBar`, `CLibraryFolder::ShowInfoBarsIfNecessary`,
//!   `shell32!CInfoBarHostModuleInner::Inform`, `CInfoBar::SetInfoBarMessage`,
//!   `CInfoBar::_DoPopupMenu`, and `CInfoBarManager`.
//! - `CFileOperationRecorder_CreateInstance` constructs `CFileOperationRecorder`
//!   implementing `IFileOperationProgressSink` (`{04b0f1a7-9490-44bc-96e1-4296a31252e2}`)
//!   and `IFileOperationRecorder` (`{d1fe07fb-0bed-4440-9530-8f7ea1718a37}`),
//!   consumed by `windows.storage!RenameWithOperationsEngine` and
//!   `shell32!CFSDropTargetHelper::_MoveCopyHIDA` / `CSummaryPage::_RemoveProperties`.

use crate::com::{guid, register_vtable_once, Guid, IID_IUnknown};
use crate::kernel32::module::{
    FindResourceExW, FreeLibrary, LoadLibraryExW, LoadResource, LockResource, SizeofResource,
    LOAD_LIBRARY_AS_DATAFILE,
};
use crate::misc::combase::interface;
use crate::misc::ole32::{CoCreateInstance, CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shell32;
use crate::misc::shlwapi::SHStringFromGUIDW;
use crate::teb;
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, FALSE, HMODULE, HRESULT,
    LPCWSTR, LPWSTR, S_OK,
};
use crate::user32::misc::{DestroyMenu, GetSubMenu, LoadMenuW, RemoveMenu};
use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const HRESULT_ERROR_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as i32;

const CLSCTX_INPROC_SERVER: u32 = 1;
const MF_BYPOSITION: u32 = 0x0400;
const RT_STRING_ID: usize = 6;
const ERROR_MOD_NOT_FOUND: u32 = 126;

const RECORDER_FLAG_COPY: u32 = 1;
const RECORDER_FLAG_MOVE: u32 = 2;
const RECORDER_FLAG_RENAME: u32 = 4;
const RECORDER_FLAG_NEW: u32 = 8;

const MAX_PIDL_BYTES: usize = 65_536;
const MAX_PIDL_ITEMS: usize = 4_096;
const MAX_RESOURCE_STR_UNITS: usize = 32_768;
const MAX_LIVE_STATUS_PROVIDERS: usize = 4_096;
const MAX_LIVE_RECORDERS: usize = 4_096;
const MAX_RECORDED_ITEMS: usize = 4_096;
const MAX_RECORDER_PIDL_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_RECORDER_PIDL_BYTES: usize = 32 * 1024 * 1024;
const MAX_REFCOUNT: u32 = i32::MAX as u32;

const STATUS_IFACE_COUNT: usize = 1;
const STATUS_HEADER_BYTES: usize = STATUS_IFACE_COUNT * size_of::<usize>();
const RECORDER_IFACE_COUNT: usize = 2;
const RECORDER_HEADER_BYTES: usize = RECORDER_IFACE_COUNT * size_of::<usize>();

// Verified COM/Shell IIDs and CLSIDs from retail `windows.storage.dll` + `shell32.dll`.
const IID_IINFOBAR_MESSAGE: Guid = guid("b38db1eb-acc8-4259-a7de-3d17290c43a1");
const IID_IINFOBAR_MANAGER: Guid = guid("9040e4e1-1ef9-4949-a379-36bc095d1ce4");
const CLSID_INFOBAR_MANAGER: Guid = guid("819d1334-9d74-4254-9ac8-dc745ebc5386");

const IID_IFILE_OPERATION_PROGRESS_SINK: Guid = guid("04b0f1a7-9490-44bc-96e1-4296a31252e2");
const IID_IFILE_OPERATION_RECORDER: Guid = guid("d1fe07fb-0bed-4440-9530-8f7ea1718a37");
const IID_IPARENT_AND_ITEM: Guid = guid("b3a4b685-b685-4805-99d9-5dead2873236");
const IID_ISHELL_ITEM: Guid = guid("43826d1e-e718-42ee-bc55-a1e261c37bfe");
const IID_IIDENTITY_NAME: Guid = guid("7d903fca-d6f9-4810-8332-946c0177e247");
const BHID_SFOBJECT: Guid = guid("3981e224-f559-11d3-8e3a-00c04f6837d5");

static SHELL32_WIDE: [u16; 12] = [
    b's' as u16,
    b'h' as u16,
    b'e' as u16,
    b'l' as u16,
    b'l' as u16,
    b'3' as u16,
    b'2' as u16,
    b'.' as u16,
    b'd' as u16,
    b'l' as u16,
    b'l' as u16,
    0,
];

// ---------------------------------------------------------------------------
// Checked unaligned memory, overlap detection, validated COM, and private PIDL helpers
// ---------------------------------------------------------------------------

#[inline]
fn is_accessible(addr: usize, len: usize, write: bool) -> bool {
    addr != 0
        && addr.checked_add(len).is_some()
        && shell32::accessible(addr as *const u8, len, write)
}

#[inline]
fn spans_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b.checked_add(b_len) else {
        return true;
    };
    a < b_end && b < a_end
}

#[inline]
unsafe fn read_guid_checked(ptr: *const u8) -> Option<Guid> {
    if !is_accessible(ptr as usize, size_of::<Guid>(), false) {
        return None;
    }
    let mut raw = [0u8; 16];
    std::ptr::copy_nonoverlapping(ptr, raw.as_mut_ptr(), 16);
    Some(Guid::from_bytes(raw))
}

fn hresult_from_win32(err: u32) -> HRESULT {
    if err == 0 {
        E_FAIL
    } else if (err as i32) > 0 {
        ((err & 0xFFFF) | 0x8007_0000) as i32
    } else {
        err as i32
    }
}

/// Validated guest/host COM pointer wrapper. Every slot invoked is validated
/// via `combase::interface::method` immediately before dispatch, `retain`
/// checks that `AddRef` returns a non-zero refcount, and `Drop` re-validates
/// slot 2 (`Release`) before calling it.
struct GuardedComPtr(*mut c_void);

unsafe impl Send for GuardedComPtr {}
unsafe impl Sync for GuardedComPtr {}

impl GuardedComPtr {
    unsafe fn from_raw_checked(
        raw: *mut c_void,
        required_slots: &[usize],
        err_if_null: HRESULT,
    ) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(err_if_null);
        }
        // Validate slot 2 (Release) BEFORE adopting so Drop can never jump to garbage.
        interface::method(raw, 2)?;
        let guard = Self(raw);
        for &slot in required_slots {
            interface::method(raw, slot)?;
        }
        Ok(guard)
    }

    unsafe fn retain(raw: *mut c_void, required_slots: &[usize]) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_INVALIDARG);
        }
        interface::method(raw, 0)?;
        let add_ref = interface::method(raw, 1)?;
        interface::method(raw, 2)?;
        for &slot in required_slots {
            interface::method(raw, slot)?;
        }
        let refs = crate::call_guest8(add_ref, raw as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
        if refs == 0 {
            return Err(E_INVALIDARG);
        }
        Ok(Self(raw))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for GuardedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if let Ok(release) = interface::method(self.0, 2) {
                    let _ = crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

unsafe fn call_com_hr(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    let target = match interface::method(obj, slot) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let a = |i: usize| args.get(i).copied().unwrap_or(0);
    crate::call_guest8(
        target,
        obj as u64,
        a(0),
        a(1),
        a(2),
        a(3),
        a(4),
        a(5),
        a(6),
    ) as HRESULT
}

unsafe fn call_com_qi_checked(
    obj: *mut c_void,
    iid: &Guid,
    required_slots: &[usize],
) -> Result<GuardedComPtr, HRESULT> {
    let mut raw: *mut c_void = null_mut();
    let iid_bytes = iid.to_bytes();
    let hr = call_com_hr(
        obj,
        0,
        &[iid_bytes.as_ptr() as u64, (&raw mut raw) as u64],
    );
    if hr < 0 {
        return Err(hr);
    }
    GuardedComPtr::from_raw_checked(raw, required_slots, E_NOINTERFACE)
}

struct CoTaskStrGuard(LPWSTR);

impl CoTaskStrGuard {
    #[inline]
    fn into_raw(mut self) -> LPWSTR {
        let p = self.0;
        self.0 = null_mut();
        p
    }
}

impl Drop for CoTaskStrGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(self.0.cast());
            }
        }
    }
}

struct CoTaskPidlGuard(*mut u8);

impl CoTaskPidlGuard {
    #[inline]
    fn new(ptr: *mut u8) -> Self {
        Self(ptr)
    }

    #[inline]
    fn empty() -> Self {
        Self(null_mut())
    }
}

impl Drop for CoTaskPidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(self.0.cast());
            }
        }
    }
}

/// Bounded validation and TOCTOU-safe deep copy of a guest PIDL (`ITEMIDLIST`).
/// Distinguishes inaccessible guest pointers (`E_POINTER`) from null or
/// malformed PIDL chains (`E_INVALIDARG`).
unsafe fn copy_pidl_checked(pidl: *const u8) -> Result<Vec<u8>, HRESULT> {
    if pidl.is_null() {
        return Err(E_INVALIDARG);
    }
    let base = pidl as usize;
    let mut off = 0usize;
    let mut out = Vec::new();
    for _ in 0..MAX_PIDL_ITEMS {
        if off.checked_add(2).is_none_or(|end| end > MAX_PIDL_BYTES) {
            return Err(E_INVALIDARG);
        }
        let cur_addr = base.checked_add(off).ok_or(E_POINTER)?;
        if !is_accessible(cur_addr, 2, false) {
            return Err(E_POINTER);
        }
        let cur = cur_addr as *const u8;
        let cb = u16::from_le_bytes([cur.read_unaligned(), cur.add(1).read_unaligned()]) as usize;
        if cb == 0 {
            out.extend_from_slice(&0u16.to_le_bytes());
            return Ok(out);
        }
        if cb < 2
            || off
                .checked_add(cb)
                .and_then(|n| n.checked_add(2))
                .is_none_or(|end| end > MAX_PIDL_BYTES)
        {
            return Err(E_INVALIDARG);
        }
        if !is_accessible(cur_addr, cb, false) {
            return Err(E_POINTER);
        }
        let start = out.len();
        out.resize(start + cb, 0);
        std::ptr::copy_nonoverlapping(cur, out.as_mut_ptr().add(start), cb);
        // Re-stamp validated `cb` so a concurrent guest write cannot corrupt the copy.
        let cb_le = (cb as u16).to_le_bytes();
        out[start] = cb_le[0];
        out[start + 1] = cb_le[1];
        off += cb;
    }
    Err(E_INVALIDARG)
}

/// Process-wide byte budget across all private recorder PIDL allocations.
static TOTAL_RECORDER_PIDL_BYTES: AtomicUsize = AtomicUsize::new(0);

/// Privately owned, validated PIDL byte buffer accounted against
/// `MAX_TOTAL_RECORDER_PIDL_BYTES` with automatic RAII release on `Drop`.
struct OwnedPidlBytes {
    bytes: Vec<u8>,
    charged: usize,
}

impl OwnedPidlBytes {
    fn try_new(bytes: Vec<u8>) -> Result<Self, HRESULT> {
        let len = bytes.len();
        let mut cur = TOTAL_RECORDER_PIDL_BYTES.load(Ordering::Acquire);
        loop {
            let Some(next) = cur.checked_add(len) else {
                return Err(E_OUTOFMEMORY);
            };
            if next > MAX_TOTAL_RECORDER_PIDL_BYTES {
                return Err(E_OUTOFMEMORY);
            }
            match TOTAL_RECORDER_PIDL_BYTES.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Ok(Self {
                        bytes,
                        charged: len,
                    });
                }
                Err(actual) => cur = actual,
            }
        }
    }

    #[inline]
    fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    #[inline]
    fn len(&self) -> usize {
        self.bytes.len()
    }
}

impl Drop for OwnedPidlBytes {
    fn drop(&mut self) {
        if self.charged > 0 {
            TOTAL_RECORDER_PIDL_BYTES.fetch_sub(self.charged, Ordering::AcqRel);
            self.charged = 0;
        }
    }
}

/// RAII owner for freshly allocated `GetResults` `CoTaskMem` array + child PIDLs.
/// Automatically frees every allocated child PIDL and the outer array on early
/// error or output revalidation failure.
struct CoTaskPidlArrayGuard {
    arr: *mut *mut u8,
    arr_bytes: usize,
    items: Vec<(*mut u8, usize)>,
    disarmed: bool,
}

impl CoTaskPidlArrayGuard {
    unsafe fn alloc_from(taken: &[OwnedPidlBytes]) -> Result<Self, HRESULT> {
        let alloc_bytes = taken
            .len()
            .checked_mul(size_of::<*mut u8>())
            .ok_or(HRESULT_ERROR_ARITHMETIC_OVERFLOW)?;
        let arr = CoTaskMemAlloc(alloc_bytes) as *mut *mut u8;
        if arr.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let mut guard = Self {
            arr,
            arr_bytes: alloc_bytes,
            items: Vec::with_capacity(taken.len()),
            disarmed: false,
        };
        for (idx, item) in taken.iter().enumerate() {
            let len = item.len();
            let dst = CoTaskMemAlloc(len) as *mut u8;
            if dst.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            std::ptr::copy_nonoverlapping(item.as_slice().as_ptr(), dst, len);
            guard.arr.add(idx).write_unaligned(dst);
            guard.items.push((dst, len));
        }
        Ok(guard)
    }

    fn overlaps_span(&self, addr: usize, len: usize) -> bool {
        if self.arr_bytes > 0 && spans_overlap(addr, len, self.arr as usize, self.arr_bytes) {
            return true;
        }
        self.items
            .iter()
            .any(|&(p, n)| spans_overlap(addr, len, p as usize, n))
    }

    #[inline]
    fn into_raw(mut self) -> *mut *mut u8 {
        self.disarmed = true;
        self.arr
    }
}

impl Drop for CoTaskPidlArrayGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        unsafe {
            for &(p, _) in &self.items {
                if !p.is_null() {
                    CoTaskMemFree(p.cast());
                }
            }
            if !self.arr.is_null() {
                CoTaskMemFree(self.arr.cast());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 1. CStatusProvider (`STORAGE_CStatusProvider_CreateInstance`, RVA 0x51e9e0)
//    Implements `IInfoBarMessage` (`{b38db1eb-acc8-4259-a7de-3d17290c43a1}`).
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CachedShell32Module {
    hmod: usize,
    owned: bool,
    retired: bool,
}

/// Guest-visible memory holds ONLY the single vtable pointer (`header`);
/// refcount and all private fields live exclusively inside the bounded
/// `LIVE_STATUS_PROVIDERS` `Arc` registry.
struct CStatusProviderObj {
    header: Box<UnsafeCell<[usize; STATUS_IFACE_COUNT]>>,
    msg_guid: Option<Guid>,
    ids_message: u32,
    id_menu: u32,
    pct: Option<GuardedComPtr>,
    shell32_mod: Mutex<CachedShell32Module>,
}

unsafe impl Send for CStatusProviderObj {}
unsafe impl Sync for CStatusProviderObj {}

impl CStatusProviderObj {
    #[inline]
    fn base_addr(&self) -> usize {
        self.header.get() as usize
    }

    #[inline]
    fn as_iface_ptr(&self) -> *mut c_void {
        self.header.get().cast()
    }
}

impl Drop for CStatusProviderObj {
    fn drop(&mut self) {
        let pct = self.pct.take();
        let (hmod, owned_hmod) = {
            let mut m = self.shell32_mod.lock().unwrap_or_else(|e| e.into_inner());
            m.retired = true;
            let h = m.hmod;
            let o = m.owned;
            m.hmod = 0;
            m.owned = false;
            (h, o)
        };
        // Release external COM interface and datafile handle strictly outside every lock.
        drop(pct);
        if owned_hmod && hmod != 0 && crate::try_loader().is_some() {
            unsafe {
                let _ = FreeLibrary(hmod as HMODULE);
            }
        }
    }
}

type StatusTable = HashMap<usize, (u32, Arc<CStatusProviderObj>)>;
static LIVE_STATUS_PROVIDERS: LazyLock<Mutex<StatusTable>> = LazyLock::new(Default::default);
static STATUS_PROVIDER_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

fn status_provider_vtbl() -> *const usize {
    register_vtable_once(&STATUS_PROVIDER_VTBL, || {
        [
            status_qi as *const () as usize,
            status_add_ref as *const () as usize,
            status_release as *const () as usize,
            status_get_message_id as *const () as usize,
            status_get_message_w as *const () as usize,
            status_create_menu as *const () as usize,
            status_handle_menu as *const () as usize,
        ]
    })
}

/// Pin a live `CStatusProviderObj` via its private `Arc` without touching
/// the guest COM refcount or dereferencing `this`.
fn pin_status(this: *mut c_void) -> Option<Arc<CStatusProviderObj>> {
    if this.is_null() {
        return None;
    }
    let table = LIVE_STATUS_PROVIDERS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&(this as usize))?.1))
}

fn status_add_ref_inner(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let mut table = LIVE_STATUS_PROVIDERS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&(this as usize)) else {
        return 0;
    };
    *refs = refs.saturating_add(1).min(MAX_REFCOUNT);
    *refs
}

fn status_release_inner(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let retired = {
        let mut table = LIVE_STATUS_PROVIDERS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&(this as usize)) else {
            return 0;
        };
        if *refs > 1 {
            *refs -= 1;
            return *refs;
        }
        table.remove(&(this as usize)).map(|(_, obj)| obj)
    };
    if let Some(obj) = retired {
        {
            let mut m = obj.shell32_mod.lock().unwrap_or_else(|e| e.into_inner());
            m.retired = true;
        }
        // Drop strictly outside BOTH `LIVE_STATUS_PROVIDERS` and `shell32_mod` locks.
        drop(obj);
    }
    0
}

/// Lazily loads `"shell32.dll"` with `LOAD_LIBRARY_AS_DATAFILE` (matching
/// `Shell32Instance::get` at retail RVA `0xea9c8`), never holding the cache
/// mutex across `LoadLibraryExW` or `FreeLibrary`.
unsafe fn get_shell32_datafile(obj: &CStatusProviderObj) -> Result<HMODULE, HRESULT> {
    {
        let m = obj.shell32_mod.lock().unwrap_or_else(|e| e.into_inner());
        if m.retired {
            return Err(E_FAIL);
        }
        if m.hmod != 0 {
            return Ok(m.hmod as HMODULE);
        }
    }
    if crate::try_loader().is_none() {
        teb::set_last_error(ERROR_MOD_NOT_FOUND);
        return Err(hresult_from_win32(ERROR_MOD_NOT_FOUND));
    }
    teb::set_last_error(0);
    let loaded = LoadLibraryExW(SHELL32_WIDE.as_ptr(), null_mut(), LOAD_LIBRARY_AS_DATAFILE);
    if loaded.is_null() {
        return Err(hresult_from_win32(teb::last_error()));
    }
    let (chosen, dup_to_free) = {
        let mut m = obj.shell32_mod.lock().unwrap_or_else(|e| e.into_inner());
        if m.retired {
            (0usize, loaded)
        } else if m.hmod != 0 {
            (m.hmod, loaded)
        } else {
            m.hmod = loaded as usize;
            m.owned = true;
            (loaded as usize, null_mut())
        }
    };
    if !dup_to_free.is_null() {
        let _ = FreeLibrary(dup_to_free);
    }
    if chosen == 0 {
        Err(E_FAIL)
    } else {
        Ok(chosen as HMODULE)
    }
}

/// Matches `CStatusProvider::_ShouldShow` (retail RVA `0x4e1d90`):
/// formats `msg_guid` with `SHStringFromGUIDW(..., 39)`, creates
/// `CLSID_InfoBarManager` (`IID_IInfoBarManager`), invokes validated slot 4
/// `IsInfoBarEnabled(sz_guid)` unlocked, releases manager, and returns `true`
/// unless `CoCreateInstance` succeeded AND `IsInfoBarEnabled != S_OK`.
unsafe fn status_should_show(msg_guid: &Guid) -> bool {
    let mut wide_guid = [0u16; 39];
    let guid_bytes = msg_guid.to_bytes();
    let _ = SHStringFromGUIDW(guid_bytes.as_ptr(), wide_guid.as_mut_ptr(), 39);

    let clsid_bytes = CLSID_INFOBAR_MANAGER.to_bytes();
    let iid_bytes = IID_IINFOBAR_MANAGER.to_bytes();
    let mut mgr: *mut c_void = null_mut();
    let hr = CoCreateInstance(
        clsid_bytes.as_ptr(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        iid_bytes.as_ptr(),
        &mut mgr,
    );
    if hr < 0 || mgr.is_null() {
        return true;
    }
    let Ok(mgr_ptr) = GuardedComPtr::from_raw_checked(mgr, &[4], E_FAIL) else {
        return true;
    };
    // IInfoBarManager slot 4 (offset 0x20): IsInfoBarEnabled(LPCWSTR pszGuid).
    let hr_enabled = call_com_hr(mgr_ptr.as_ptr(), 4, &[wide_guid.as_ptr() as u64]);
    drop(mgr_ptr);
    hr_enabled == S_OK
}

/// Matches `TResourceStringAllocCopyEx` (`0x2b59d0`) +
/// `ResourceStringFindAndSizeEx` (`0x2b5a80`) with full bounds & overflow checking.
unsafe fn load_resource_string_cotask(
    hinst: HMODULE,
    ids: u32,
) -> Result<CoTaskStrGuard, HRESULT> {
    let block_id = ((ids >> 4) as u16).wrapping_add(1);
    let slot = (ids & 0xF) as usize;
    teb::set_last_error(0);
    let hrsrc = FindResourceExW(
        hinst,
        RT_STRING_ID as LPCWSTR,
        usize::from(block_id) as LPCWSTR,
        0,
    );
    if hrsrc.is_null() {
        return Err(hresult_from_win32(teb::last_error()));
    }
    let hglob = LoadResource(hinst, hrsrc);
    if hglob.is_null() {
        return Err(hresult_from_win32(teb::last_error()));
    }
    let res_size = SizeofResource(hinst, hrsrc) as usize;
    let base = LockResource(hglob) as *const u8;
    let base_addr = base as usize;
    if base_addr == 0 {
        return Err(E_FAIL);
    }

    let mut off = 0usize;
    for _ in 0..slot {
        if off.checked_add(2).is_none_or(|end| end > res_size) {
            return Err(E_FAIL);
        }
        let addr = base_addr.checked_add(off).ok_or(E_FAIL)?;
        if !is_accessible(addr, 2, false) {
            return Err(E_FAIL);
        }
        let p = addr as *const u8;
        let len = u16::from_le_bytes([p.read_unaligned(), p.add(1).read_unaligned()]) as usize;
        let step = len
            .checked_mul(2)
            .and_then(|b| b.checked_add(2))
            .ok_or(E_FAIL)?;
        off = off.checked_add(step).ok_or(E_FAIL)?;
    }

    if off.checked_add(2).is_none_or(|end| end > res_size) {
        return Err(E_FAIL);
    }
    let addr = base_addr.checked_add(off).ok_or(E_FAIL)?;
    if !is_accessible(addr, 2, false) {
        return Err(E_FAIL);
    }
    let p = addr as *const u8;
    let cch = u16::from_le_bytes([p.read_unaligned(), p.add(1).read_unaligned()]) as usize;
    if cch > MAX_RESOURCE_STR_UNITS {
        return Err(E_FAIL);
    }
    let byte_len = cch.checked_mul(2).ok_or(E_FAIL)?;
    let data_off = off.checked_add(2).ok_or(E_FAIL)?;
    if data_off.checked_add(byte_len).is_none_or(|end| end > res_size) {
        return Err(E_FAIL);
    }
    let data_addr = base_addr.checked_add(data_off).ok_or(E_FAIL)?;
    if byte_len > 0 && !is_accessible(data_addr, byte_len, false) {
        return Err(E_FAIL);
    }
    let alloc_bytes = byte_len.checked_add(2).ok_or(E_OUTOFMEMORY)?;
    let dst = CoTaskMemAlloc(alloc_bytes) as LPWSTR;
    if dst.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if byte_len > 0 {
        std::ptr::copy_nonoverlapping(data_addr as *const u8, dst.cast::<u8>(), byte_len);
    }
    dst.add(cch).write_unaligned(0);
    Ok(CoTaskStrGuard(dst))
}

unsafe extern "win64" fn status_qi(
    this: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    if !riid.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            riid as usize,
            size_of::<Guid>(),
        )
    {
        return E_INVALIDARG;
    }
    let pinned = pin_status(this);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            obj.base_addr(),
            STATUS_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    ppv.write_unaligned(null_mut());
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IINFOBAR_MESSAGE {
        {
            let mut table = LIVE_STATUS_PROVIDERS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some((refs, entry_obj)) = table.get_mut(&obj.base_addr()) else {
                return E_INVALIDARG;
            };
            if !Arc::ptr_eq(entry_obj, &obj) {
                return E_INVALIDARG;
            }
            if *refs >= MAX_REFCOUNT {
                return E_OUTOFMEMORY;
            }
            *refs += 1;
        }
        if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
            status_release_inner(obj.as_iface_ptr());
            return E_POINTER;
        }
        ppv.write_unaligned(obj.as_iface_ptr());
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn status_add_ref(this: *mut c_void) -> u32 {
    status_add_ref_inner(this)
}

unsafe extern "win64" fn status_release(this: *mut c_void) -> u32 {
    status_release_inner(this)
}

/// `IInfoBarMessage::GetMessageID(GUID *pguid, int *pflags)` (slot 3, RVA `0x4e01e0`).
unsafe extern "win64" fn status_get_message_id(
    this: *mut c_void,
    pguid: *mut u8,
    pflags: *mut i32,
) -> HRESULT {
    let Some(obj) = pin_status(this) else {
        return E_INVALIDARG;
    };
    if !is_accessible(pguid as usize, size_of::<Guid>(), true)
        || !is_accessible(pflags as usize, size_of::<i32>(), true)
    {
        return E_POINTER;
    }
    if spans_overlap(
        pguid as usize,
        size_of::<Guid>(),
        pflags as usize,
        size_of::<i32>(),
    ) || spans_overlap(
        pguid as usize,
        size_of::<Guid>(),
        obj.base_addr(),
        STATUS_HEADER_BYTES,
    ) || spans_overlap(
        pflags as usize,
        size_of::<i32>(),
        obj.base_addr(),
        STATUS_HEADER_BYTES,
    ) {
        return E_INVALIDARG;
    }
    let Some(msg_guid) = obj.msg_guid else {
        return E_POINTER;
    };
    if !status_should_show(&msg_guid) {
        return E_FAIL;
    }
    // Revalidate outputs after external `IInfoBarManager` callback completes.
    if !is_accessible(pguid as usize, size_of::<Guid>(), true)
        || !is_accessible(pflags as usize, size_of::<i32>(), true)
    {
        return E_POINTER;
    }
    if spans_overlap(
        pguid as usize,
        size_of::<Guid>(),
        obj.base_addr(),
        STATUS_HEADER_BYTES,
    ) || spans_overlap(
        pflags as usize,
        size_of::<i32>(),
        obj.base_addr(),
        STATUS_HEADER_BYTES,
    ) {
        return E_INVALIDARG;
    }
    let bytes = msg_guid.to_bytes();
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pguid, 16);
    pflags.write_unaligned(0);
    S_OK
}

/// `IInfoBarMessage::GetMessageW(LPWSTR *ppszMessage)` (slot 4, RVA `0x4e0240`).
unsafe extern "win64" fn status_get_message_w(
    this: *mut c_void,
    ppsz_message: *mut LPWSTR,
) -> HRESULT {
    if !is_accessible(ppsz_message as usize, size_of::<LPWSTR>(), true) {
        return E_POINTER;
    }
    let pinned = pin_status(this);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            ppsz_message as usize,
            size_of::<LPWSTR>(),
            obj.base_addr(),
            STATUS_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    ppsz_message.write_unaligned(null_mut());
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    let hinst = match get_shell32_datafile(&obj) {
        Ok(h) => h,
        Err(hr) => return hr,
    };
    let str_guard = match load_resource_string_cotask(hinst, obj.ids_message) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if !is_accessible(ppsz_message as usize, size_of::<LPWSTR>(), true) {
        // `str_guard` frees allocated CoTaskMem string on rollback.
        return E_POINTER;
    }
    if spans_overlap(
        ppsz_message as usize,
        size_of::<LPWSTR>(),
        obj.base_addr(),
        STATUS_HEADER_BYTES,
    ) {
        return E_INVALIDARG;
    }
    ppsz_message.write_unaligned(str_guard.into_raw());
    S_OK
}

/// `IInfoBarMessage::CreateMenu(HMENU *phmenu)` (slot 5, RVA `0x4dfab0`).
unsafe extern "win64" fn status_create_menu(this: *mut c_void, phmenu: *mut usize) -> HRESULT {
    if !is_accessible(phmenu as usize, size_of::<usize>(), true) {
        return E_POINTER;
    }
    let pinned = pin_status(this);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            phmenu as usize,
            size_of::<usize>(),
            obj.base_addr(),
            STATUS_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    phmenu.write_unaligned(0);
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    if obj.id_menu == u32::MAX {
        return E_FAIL;
    }
    let Ok(hinst) = get_shell32_datafile(&obj) else {
        return E_FAIL;
    };
    let outer = LoadMenuW(hinst, usize::from(obj.id_menu as u16) as LPCWSTR);
    if outer == 0 {
        return E_FAIL;
    }
    let sub = GetSubMenu(outer, 0);
    let _ = RemoveMenu(outer, 0, MF_BYPOSITION);
    let _ = DestroyMenu(outer);
    if sub == 0 {
        return E_FAIL;
    }
    if !is_accessible(phmenu as usize, size_of::<usize>(), true) {
        let _ = DestroyMenu(sub);
        return E_POINTER;
    }
    if spans_overlap(
        phmenu as usize,
        size_of::<usize>(),
        obj.base_addr(),
        STATUS_HEADER_BYTES,
    ) {
        let _ = DestroyMenu(sub);
        return E_INVALIDARG;
    }
    phmenu.write_unaligned(sub);
    S_OK
}

/// `IInfoBarMessage::HandleMenu(HWND hwnd, int nCmdID)` (slot 6, RVA `0x4e02d0`).
unsafe extern "win64" fn status_handle_menu(
    this: *mut c_void,
    _hwnd: usize,
    cmd_id: i32,
) -> HRESULT {
    let Some(obj) = pin_status(this) else {
        return E_INVALIDARG;
    };
    let Some(ref pct) = obj.pct else {
        return E_FAIL;
    };
    // Pass a stack copy of `msg_guid` so external code never receives a pointer
    // into private `CStatusProviderObj` state.
    let guid_copy = obj.msg_guid.map(|g| g.to_bytes());
    let pguid_arg = guid_copy
        .as_ref()
        .map_or(0u64, |bytes| bytes.as_ptr() as u64);
    // IOleCommandTarget::Exec (slot 4, offset 0x20):
    //   Exec(pguidCmdGroup, nCmdID, nCmdexecopt=0, pvaIn=NULL, pvaOut=NULL)
    call_com_hr(
        pct.as_ptr(),
        4,
        &[pguid_arg, (cmd_id as u32) as u64, 0, 0, 0],
    )
}

/// `windows.storage!STORAGE_CStatusProvider_CreateInstance`
/// (retail Win11 `#537`, RVA `0x51e9e0` -> `CStatusProvider_CreateInstance` RVA `0x4df914`).
pub unsafe extern "win64" fn STORAGE_CStatusProvider_CreateInstance(
    pism: *const u8,
    pct: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    if !riid.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            riid as usize,
            size_of::<Guid>(),
        )
    {
        return E_INVALIDARG;
    }
    if !pism.is_null()
        && spans_overlap(ppv as usize, size_of::<*mut c_void>(), pism as usize, 16)
    {
        return E_INVALIDARG;
    }
    if !pct.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            pct as usize,
            size_of::<usize>(),
        )
    {
        return E_INVALIDARG;
    }
    // Check overlap with `pism->pguidMessage` before zeroing `*ppv`.
    if is_accessible(pism as usize, 16, false) {
        let pguid_peek = (pism as *const usize).read_unaligned();
        if pguid_peek != 0
            && spans_overlap(
                ppv as usize,
                size_of::<*mut c_void>(),
                pguid_peek,
                size_of::<Guid>(),
            )
        {
            return E_INVALIDARG;
        }
    }
    ppv.write_unaligned(null_mut());

    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    if !is_accessible(pism as usize, 16, false) {
        return E_POINTER;
    }
    let pguid_raw = (pism as *const usize).read_unaligned();
    let ids_message = (pism.add(8) as *const u32).read_unaligned();
    let id_menu = (pism.add(12) as *const u32).read_unaligned();

    let msg_guid = if pguid_raw == 0 {
        None
    } else {
        match read_guid_checked(pguid_raw as *const u8) {
            Some(g) => Some(g),
            None => return E_POINTER,
        }
    };

    // Retain `pct` with validated vtable slots (QI, AddRef, Release, Exec) and
    // non-zero `AddRef` return check. Dropping `pct_owned` on any later error
    // balances the AddRef cleanly outside all locks (matching retail CreateInstance).
    let pct_owned = if pct.is_null() {
        None
    } else {
        match GuardedComPtr::retain(pct, &[4]) {
            Ok(g) => Some(g),
            Err(hr) => return hr,
        }
    };

    if iid != IID_IUnknown && iid != IID_IINFOBAR_MESSAGE {
        drop(pct_owned);
        return E_NOINTERFACE;
    }

    let obj = Arc::new(CStatusProviderObj {
        header: Box::new(UnsafeCell::new([status_provider_vtbl() as usize])),
        msg_guid,
        ids_message,
        id_menu,
        pct: pct_owned,
        shell32_mod: Mutex::new(CachedShell32Module::default()),
    });
    let base = obj.base_addr();
    let inserted = {
        let mut table = LIVE_STATUS_PROVIDERS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if table.len() >= MAX_LIVE_STATUS_PROVIDERS {
            false
        } else {
            table.insert(base, (1, Arc::clone(&obj)));
            true
        }
    };
    if !inserted {
        drop(obj);
        return E_OUTOFMEMORY;
    }

    // Revalidate `ppv` after external `pct->AddRef` callback before publishing.
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        let _ = status_release_inner(obj.as_iface_ptr());
        drop(obj);
        return E_POINTER;
    }
    if spans_overlap(
        ppv as usize,
        size_of::<*mut c_void>(),
        base,
        STATUS_HEADER_BYTES,
    ) {
        let _ = status_release_inner(obj.as_iface_ptr());
        drop(obj);
        return E_INVALIDARG;
    }
    ppv.write_unaligned(obj.as_iface_ptr());
    S_OK
}

// ---------------------------------------------------------------------------
// 2. CFileOperationRecorder (`CFileOperationRecorder_CreateInstance`, RVA 0x36d7e0)
//    Implements `IFileOperationProgressSink` (slot 0, canonical IUnknown)
//    and `IFileOperationRecorder` (slot 1).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecorderSlot {
    Sink = 0,
    Recorder = 1,
}

impl RecorderSlot {
    #[inline]
    const fn offset(self) -> usize {
        (self as usize) * size_of::<usize>()
    }
}

struct RecorderState {
    hr_state: HRESULT,
    retired: bool,
    recorded_bytes: usize,
    items: Option<Vec<OwnedPidlBytes>>, // privately owned child PIDLs; None until first eligible _RecordItem
}

/// Guest-visible memory holds ONLY the two vtable pointers (`header`);
/// refcount, flags, folder PIDL, and recorded child PIDLs live exclusively
/// inside the bounded `LIVE_RECORDERS` `Arc` registry.
struct CFileOperationRecorderObj {
    header: Box<UnsafeCell<[usize; RECORDER_IFACE_COUNT]>>,
    flags: u32,
    folder_pidl: OwnedPidlBytes,
    state: Mutex<RecorderState>,
}

unsafe impl Send for CFileOperationRecorderObj {}
unsafe impl Sync for CFileOperationRecorderObj {}

impl CFileOperationRecorderObj {
    #[inline]
    fn base_addr(&self) -> usize {
        self.header.get() as usize
    }

    #[inline]
    fn iface_ptr(&self, slot: RecorderSlot) -> *mut c_void {
        (self.base_addr() + slot.offset()) as *mut c_void
    }
}

impl Drop for CFileOperationRecorderObj {
    fn drop(&mut self) {
        let remaining = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.retired = true;
            st.recorded_bytes = 0;
            st.items.take()
        };
        // Drop private child PIDL buffers strictly outside `self.state` lock.
        drop(remaining);
    }
}

type RecorderTable = HashMap<usize, (u32, Arc<CFileOperationRecorderObj>)>;
static LIVE_RECORDERS: LazyLock<Mutex<RecorderTable>> = LazyLock::new(Default::default);
static RECORDER_SINK_VTBL: OnceLock<[usize; 19]> = OnceLock::new();
static RECORDER_IFACE_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn recorder_sink_vtbl() -> *const usize {
    register_vtable_once(&RECORDER_SINK_VTBL, || {
        [
            rec_sink_qi as *const () as usize,                // 0: QueryInterface
            rec_sink_add_ref as *const () as usize,           // 1: AddRef
            rec_sink_release as *const () as usize,           // 2: Release
            rec_sink_noop_0 as *const () as usize,            // 3: StartOperations
            rec_sink_noop_1 as *const () as usize,            // 4: FinishOperations
            rec_sink_noop_3 as *const () as usize,            // 5: PreRenameItem
            rec_sink_post_rename_item as *const () as usize,  // 6: PostRenameItem
            rec_sink_noop_4 as *const () as usize,            // 7: PreMoveItem
            rec_sink_post_move_item as *const () as usize,    // 8: PostMoveItem
            rec_sink_noop_4 as *const () as usize,            // 9: PreCopyItem
            rec_sink_post_copy_item as *const () as usize,    // 10: PostCopyItem
            rec_sink_noop_2 as *const () as usize,            // 11: PreDeleteItem
            rec_sink_noop_4 as *const () as usize,            // 12: PostDeleteItem
            rec_sink_noop_3 as *const () as usize,            // 13: PreNewItem
            rec_sink_post_new_item as *const () as usize,     // 14: PostNewItem
            rec_sink_noop_2 as *const () as usize,            // 15: UpdateProgress
            rec_sink_noop_0 as *const () as usize,            // 16: ResetTimer
            rec_sink_noop_0 as *const () as usize,            // 17: PauseTimer
            rec_sink_noop_0 as *const () as usize,            // 18: ResumeTimer
        ]
    })
}

fn recorder_iface_vtbl() -> *const usize {
    register_vtable_once(&RECORDER_IFACE_VTBL, || {
        [
            rec_iface_qi as *const () as usize,          // 0: QueryInterface
            rec_iface_add_ref as *const () as usize,     // 1: AddRef
            rec_iface_release as *const () as usize,     // 2: Release
            rec_iface_get_results as *const () as usize, // 3: GetResults
        ]
    })
}

/// Slot-aware `Arc` pin from a guest interface pointer. Cross-interface,
/// forged, or stale pointers are rejected without dereferencing `this`.
fn pin_recorder_at(this: *mut c_void, slot: RecorderSlot) -> Option<Arc<CFileOperationRecorderObj>> {
    if this.is_null() {
        return None;
    }
    let base = (this as usize).checked_sub(slot.offset())?;
    let table = LIVE_RECORDERS.lock().unwrap_or_else(|e| e.into_inner());
    Some(Arc::clone(&table.get(&base)?.1))
}

fn recorder_add_ref_at(this: *mut c_void, slot: RecorderSlot) -> u32 {
    if this.is_null() {
        return 0;
    }
    let Some(base) = (this as usize).checked_sub(slot.offset()) else {
        return 0;
    };
    let mut table = LIVE_RECORDERS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = table.get_mut(&base) else {
        return 0;
    };
    *refs = refs.saturating_add(1).min(MAX_REFCOUNT);
    *refs
}

fn recorder_release_at(this: *mut c_void, slot: RecorderSlot) -> u32 {
    if this.is_null() {
        return 0;
    }
    let Some(base) = (this as usize).checked_sub(slot.offset()) else {
        return 0;
    };
    let retired = {
        let mut table = LIVE_RECORDERS.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = table.get_mut(&base) else {
            return 0;
        };
        if *refs > 1 {
            *refs -= 1;
            return *refs;
        }
        table.remove(&base).map(|(_, obj)| obj)
    };
    if let Some(obj) = retired {
        {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            st.retired = true;
        }
        // Drop strictly outside BOTH `LIVE_RECORDERS` and `obj.state` locks.
        drop(obj);
    }
    0
}

unsafe fn recorder_qi_at(
    this: *mut c_void,
    slot: RecorderSlot,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    if !riid.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            riid as usize,
            size_of::<Guid>(),
        )
    {
        return E_INVALIDARG;
    }
    let pinned = pin_recorder_at(this, slot);
    if let Some(ref obj) = pinned {
        if spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            obj.base_addr(),
            RECORDER_HEADER_BYTES,
        ) {
            return E_INVALIDARG;
        }
    }
    ppv.write_unaligned(null_mut());
    let Some(obj) = pinned else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid_checked(riid) else {
        return E_POINTER;
    };
    let target_slot = if iid == IID_IUnknown || iid == IID_IFILE_OPERATION_PROGRESS_SINK {
        RecorderSlot::Sink
    } else if iid == IID_IFILE_OPERATION_RECORDER {
        RecorderSlot::Recorder
    } else {
        return E_NOINTERFACE;
    };
    {
        let mut table = LIVE_RECORDERS.lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, entry_obj)) = table.get_mut(&obj.base_addr()) else {
            return E_INVALIDARG;
        };
        if !Arc::ptr_eq(entry_obj, &obj) {
            return E_INVALIDARG;
        }
        if *refs >= MAX_REFCOUNT {
            return E_OUTOFMEMORY;
        }
        *refs += 1;
    }
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        recorder_release_at(obj.iface_ptr(RecorderSlot::Sink), RecorderSlot::Sink);
        return E_POINTER;
    }
    ppv.write_unaligned(obj.iface_ptr(target_slot));
    S_OK
}

fn latch_recorder_error(obj: &CFileOperationRecorderObj, hr: HRESULT) {
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.hr_state >= 0 {
        st.hr_state = hr;
    }
}

/// Matches `_GetIdentityPidl` (retail RVA `0x2a8304`):
/// `SHCreateItemFromIDList(pidl, IID_IShellItem)` ->
/// `IShellItem::BindToHandler(NULL, BHID_SFObject, IID_IIdentityName)` ->
/// `IIdentityName::GetItemIDList(&out)`, deep-copied into private Rust bytes.
unsafe fn get_identity_pidl(pidl: &[u8]) -> Result<Vec<u8>, HRESULT> {
    let mut psi_raw: *mut c_void = null_mut();
    let iid_si = IID_ISHELL_ITEM.to_bytes();
    let hr = shell32::SHCreateItemFromIDList(pidl.as_ptr(), iid_si.as_ptr(), &mut psi_raw);
    if hr < 0 {
        return Err(hr);
    }
    let psi = GuardedComPtr::from_raw_checked(psi_raw, &[3], E_FAIL)?;
    let bhid = BHID_SFOBJECT.to_bytes();
    let iid_id = IID_IIDENTITY_NAME.to_bytes();
    let mut ident_raw: *mut c_void = null_mut();
    // IShellItem::BindToHandler is slot 3 (offset 0x18).
    let hr_bind = call_com_hr(
        psi.as_ptr(),
        3,
        &[
            0,
            bhid.as_ptr() as u64,
            iid_id.as_ptr() as u64,
            (&raw mut ident_raw) as u64,
        ],
    );
    drop(psi);
    if hr_bind < 0 {
        return Err(hr_bind);
    }
    let ident = GuardedComPtr::from_raw_checked(ident_raw, &[3], E_FAIL)?;
    let mut out_pidl: *mut u8 = null_mut();
    // IIdentityName (IRelatedItem)::GetItemIDList is slot 3 (offset 0x18).
    let hr_id = call_com_hr(ident.as_ptr(), 3, &[(&raw mut out_pidl) as u64]);
    drop(ident);
    let out_guard = CoTaskPidlGuard::new(out_pidl);
    if hr_id < 0 {
        drop(out_guard);
        return Err(hr_id);
    }
    let copy = copy_pidl_checked(out_pidl)?;
    drop(out_guard);
    Ok(copy)
}

/// Matches `SHILIsEqualByIdentity` (retail RVA `0x2a8240`):
/// fast-path `ILIsEqual(p1, p2)`, then identity-PIDL fallback on private copies.
unsafe fn shil_is_equal_by_identity(p1: &[u8], p2: &[u8]) -> Result<bool, HRESULT> {
    if p1 == p2 || shell32::ILIsEqual(p1.as_ptr(), p2.as_ptr()) != FALSE {
        return Ok(true);
    }
    let id1 = get_identity_pidl(p1)?;
    let id2 = get_identity_pidl(p2)?;
    Ok(id1 == id2 || shell32::ILIsEqual(id1.as_ptr(), id2.as_ptr()) != FALSE)
}

/// Matches `CFileOperationRecorder::_RecordItem` (retail RVA `0x2a80e8`).
/// Always returns `S_OK` for a live slot-0 sink; internal acquisition,
/// validation, or budget errors are latched into `state.hr_state` and reported
/// by `IFileOperationRecorder::GetResults`.
unsafe fn recorder_record_item(
    this_sink: *mut c_void,
    psi_item: *mut c_void,
    hr_op: HRESULT,
    op_flag: u32,
) -> HRESULT {
    let Some(obj) = pin_recorder_at(this_sink, RecorderSlot::Sink) else {
        return E_INVALIDARG;
    };
    if psi_item.is_null() || hr_op < 0 {
        return S_OK;
    }
    if (obj.flags & op_flag) != op_flag {
        return S_OK;
    }
    {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.retired || st.hr_state < 0 {
            return S_OK;
        }
        // Matches 0x2a8136..0x2a822b: initialize DPA before querying psi_item.
        let _ = st.items.get_or_insert_with(Vec::new);
    }

    let pai = match call_com_qi_checked(psi_item, &IID_IPARENT_AND_ITEM, &[4]) {
        Ok(p) => p,
        Err(hr) => {
            latch_recorder_error(&obj, hr);
            return S_OK;
        }
    };

    let mut pidl_parent: *mut u8 = null_mut();
    let mut pidl_child: *mut u8 = null_mut();
    // IParentAndItem::GetParentAndItem (slot 4, offset 0x20):
    //   GetParentAndItem(&pidlParent, NULL, &pidlChild)
    let hr_get = call_com_hr(
        pai.as_ptr(),
        4,
        &[
            (&raw mut pidl_parent) as u64,
            0,
            (&raw mut pidl_child) as u64,
        ],
    );
    drop(pai);

    // Adopt guest-allocated PIDLs into RAII guards, deduplicating aliased pointers
    // so we never double-free if a malicious guest sets `pidl_child == pidl_parent`.
    let parent_guard = CoTaskPidlGuard::new(pidl_parent);
    let child_guard = if pidl_child == pidl_parent {
        CoTaskPidlGuard::empty()
    } else {
        CoTaskPidlGuard::new(pidl_child)
    };

    if hr_get < 0 {
        drop(child_guard);
        drop(parent_guard);
        latch_recorder_error(&obj, hr_get);
        return S_OK;
    }

    // Deep-copy BOTH PIDLs into private Rust memory and release guest CoTaskMem
    // blocks immediately before any further identity COM callbacks.
    let parent_bytes = match copy_pidl_checked(pidl_parent) {
        Ok(b) => b,
        Err(hr) => {
            drop(child_guard);
            drop(parent_guard);
            latch_recorder_error(&obj, hr);
            return S_OK;
        }
    };
    let child_copy = copy_pidl_checked(pidl_child);
    drop(child_guard);
    drop(parent_guard);

    let matched = matches!(
        shil_is_equal_by_identity(&parent_bytes, obj.folder_pidl.as_slice()),
        Ok(true)
    );
    if matched {
        let child_bytes = match child_copy {
            Ok(b) => b,
            Err(hr) => {
                latch_recorder_error(&obj, hr);
                return S_OK;
            }
        };
        let owned_child = match OwnedPidlBytes::try_new(child_bytes) {
            Ok(p) => p,
            Err(hr) => {
                latch_recorder_error(&obj, hr);
                return S_OK;
            }
        };
        let rejected = {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.retired || st.hr_state < 0 {
                Some(owned_child)
            } else {
                let child_len = owned_child.len();
                let next_bytes = st.recorded_bytes.checked_add(child_len);
                let cur_len = st.items.as_ref().map_or(0, Vec::len);
                if cur_len < MAX_RECORDED_ITEMS
                    && next_bytes.is_some_and(|total| total <= MAX_RECORDER_PIDL_BYTES)
                {
                    st.recorded_bytes = next_bytes.unwrap_or(st.recorded_bytes);
                    st.items.get_or_insert_with(Vec::new).push(owned_child);
                    None
                } else {
                    st.hr_state = E_OUTOFMEMORY;
                    Some(owned_child)
                }
            }
        };
        drop(rejected);
    }
    S_OK
}

// --- IFileOperationProgressSink vtable methods (slot 0) ---

unsafe extern "win64" fn rec_sink_qi(
    this: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    recorder_qi_at(this, RecorderSlot::Sink, riid, ppv)
}

unsafe extern "win64" fn rec_sink_add_ref(this: *mut c_void) -> u32 {
    recorder_add_ref_at(this, RecorderSlot::Sink)
}

unsafe extern "win64" fn rec_sink_release(this: *mut c_void) -> u32 {
    recorder_release_at(this, RecorderSlot::Sink)
}

unsafe extern "win64" fn rec_sink_noop_0(this: *mut c_void) -> HRESULT {
    if pin_recorder_at(this, RecorderSlot::Sink).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn rec_sink_noop_1(this: *mut c_void, _a1: usize) -> HRESULT {
    if pin_recorder_at(this, RecorderSlot::Sink).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn rec_sink_noop_2(this: *mut c_void, _a1: usize, _a2: usize) -> HRESULT {
    if pin_recorder_at(this, RecorderSlot::Sink).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn rec_sink_noop_3(
    this: *mut c_void,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> HRESULT {
    if pin_recorder_at(this, RecorderSlot::Sink).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn rec_sink_noop_4(
    this: *mut c_void,
    _a1: usize,
    _a2: usize,
    _a3: usize,
    _a4: usize,
) -> HRESULT {
    if pin_recorder_at(this, RecorderSlot::Sink).is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn rec_sink_post_rename_item(
    this: *mut c_void,
    _dw_flags: u32,
    _psi_item: *mut c_void,
    _psz_new_name: LPCWSTR,
    hr_rename: HRESULT,
    psi_newly_created: *mut c_void,
) -> HRESULT {
    recorder_record_item(this, psi_newly_created, hr_rename, RECORDER_FLAG_RENAME)
}

unsafe extern "win64" fn rec_sink_post_move_item(
    this: *mut c_void,
    _dw_flags: u32,
    _psi_item: *mut c_void,
    _psi_dest_folder: *mut c_void,
    _psz_new_name: LPCWSTR,
    hr_move: HRESULT,
    psi_newly_created: *mut c_void,
) -> HRESULT {
    recorder_record_item(this, psi_newly_created, hr_move, RECORDER_FLAG_MOVE)
}

unsafe extern "win64" fn rec_sink_post_copy_item(
    this: *mut c_void,
    _dw_flags: u32,
    _psi_item: *mut c_void,
    _psi_dest_folder: *mut c_void,
    _psz_new_name: LPCWSTR,
    hr_copy: HRESULT,
    psi_newly_created: *mut c_void,
) -> HRESULT {
    recorder_record_item(this, psi_newly_created, hr_copy, RECORDER_FLAG_COPY)
}

unsafe extern "win64" fn rec_sink_post_new_item(
    this: *mut c_void,
    _dw_flags: u32,
    _psi_dest_folder: *mut c_void,
    _psz_new_name: LPCWSTR,
    _psz_template_name: LPCWSTR,
    _dw_file_attributes: u32,
    hr_new: HRESULT,
    psi_new_item: *mut c_void,
) -> HRESULT {
    recorder_record_item(this, psi_new_item, hr_new, RECORDER_FLAG_NEW)
}

// --- IFileOperationRecorder vtable methods (slot 1) ---

unsafe extern "win64" fn rec_iface_qi(
    this_rec: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    recorder_qi_at(this_rec, RecorderSlot::Recorder, riid, ppv)
}

unsafe extern "win64" fn rec_iface_add_ref(this_rec: *mut c_void) -> u32 {
    recorder_add_ref_at(this_rec, RecorderSlot::Recorder)
}

unsafe extern "win64" fn rec_iface_release(this_rec: *mut c_void) -> u32 {
    recorder_release_at(this_rec, RecorderSlot::Recorder)
}

/// `IFileOperationRecorder::GetResults(UINT *pcItems, PITEMID_CHILD **pppidl)`
/// (slot 3, RVA `0x311e20`).
unsafe extern "win64" fn rec_iface_get_results(
    this_rec: *mut c_void,
    pc_items: *mut u32,
    pppidl: *mut *mut *mut u8,
) -> HRESULT {
    let Some(obj) = pin_recorder_at(this_rec, RecorderSlot::Recorder) else {
        return E_INVALIDARG;
    };
    if !is_accessible(pc_items as usize, size_of::<u32>(), true)
        || !is_accessible(pppidl as usize, size_of::<*mut *mut u8>(), true)
    {
        return E_POINTER;
    }
    if spans_overlap(
        pc_items as usize,
        size_of::<u32>(),
        pppidl as usize,
        size_of::<*mut *mut u8>(),
    ) || spans_overlap(
        pc_items as usize,
        size_of::<u32>(),
        obj.base_addr(),
        RECORDER_HEADER_BYTES,
    ) || spans_overlap(
        pppidl as usize,
        size_of::<*mut *mut u8>(),
        obj.base_addr(),
        RECORDER_HEADER_BYTES,
    ) {
        return E_INVALIDARG;
    }

    let taken = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.items.is_none() {
            return E_UNEXPECTED;
        }
        if st.hr_state < 0 {
            return st.hr_state;
        }
        st.recorded_bytes = 0;
        std::mem::take(st.items.as_mut().unwrap())
    };

    let Ok(count_u32) = u32::try_from(taken.len()) else {
        restore_taken_items(&obj, taken);
        return HRESULT_ERROR_ARITHMETIC_OVERFLOW;
    };

    // Allocate fresh CoTaskMem output array + child PIDLs strictly outside locks
    // (`CoTaskMemAlloc` may invoke `IMallocSpy`).
    let out_guard = match CoTaskPidlArrayGuard::alloc_from(&taken) {
        Ok(g) => g,
        Err(hr) => {
            restore_taken_items(&obj, taken);
            return hr;
        }
    };

    // Revalidate outputs after external `CoTaskMemAlloc` / `IMallocSpy` callbacks.
    if !is_accessible(pc_items as usize, size_of::<u32>(), true)
        || !is_accessible(pppidl as usize, size_of::<*mut *mut u8>(), true)
    {
        drop(out_guard);
        restore_taken_items(&obj, taken);
        return E_POINTER;
    }
    if spans_overlap(
        pc_items as usize,
        size_of::<u32>(),
        obj.base_addr(),
        RECORDER_HEADER_BYTES,
    ) || spans_overlap(
        pppidl as usize,
        size_of::<*mut *mut u8>(),
        obj.base_addr(),
        RECORDER_HEADER_BYTES,
    ) || out_guard.overlaps_span(pc_items as usize, size_of::<u32>())
        || out_guard.overlaps_span(pppidl as usize, size_of::<*mut *mut u8>())
    {
        drop(out_guard);
        restore_taken_items(&obj, taken);
        return E_INVALIDARG;
    }

    let arr = out_guard.into_raw();
    pc_items.write_unaligned(count_u32);
    pppidl.write_unaligned(arr);
    // Drop our private `OwnedPidlBytes` copies now that ownership has transferred.
    drop(taken);
    S_OK
}

fn restore_taken_items(obj: &CFileOperationRecorderObj, mut taken: Vec<OwnedPidlBytes>) {
    let mut overflow_drop = Vec::new();
    {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.retired {
            overflow_drop = taken;
        } else {
            let taken_bytes: usize = taken.iter().map(OwnedPidlBytes::len).sum();
            let list = st.items.get_or_insert_with(Vec::new);
            if list.is_empty() {
                *list = taken;
                st.recorded_bytes = taken_bytes;
            } else {
                taken.append(list);
                *list = taken;
                st.recorded_bytes = st.recorded_bytes.saturating_add(taken_bytes);
            }
        }
    }
    drop(overflow_drop);
}

/// `windows.storage!CFileOperationRecorder_CreateInstance`
/// (retail Win11 `#112`, RVA `0x36d7e0`).
pub unsafe extern "win64" fn CFileOperationRecorder_CreateInstance(
    pidl_folder: *const u8,
    flags: u32,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        return E_POINTER;
    }
    if !riid.is_null()
        && spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            riid as usize,
            size_of::<Guid>(),
        )
    {
        return E_INVALIDARG;
    }

    // Read/validate `riid` and `pidl_folder` before zeroing `*ppv` so an
    // overlapping `pidl_folder` is not clobbered before returning `E_INVALIDARG`.
    let Some(iid) = read_guid_checked(riid) else {
        ppv.write_unaligned(null_mut());
        return E_POINTER;
    };
    let folder_res = copy_pidl_checked(pidl_folder);
    if let Ok(ref bytes) = folder_res {
        if spans_overlap(
            ppv as usize,
            size_of::<*mut c_void>(),
            pidl_folder as usize,
            bytes.len(),
        ) {
            return E_INVALIDARG;
        }
    }
    ppv.write_unaligned(null_mut());

    let folder_bytes = match folder_res {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let target_slot = if iid == IID_IUnknown || iid == IID_IFILE_OPERATION_PROGRESS_SINK {
        RecorderSlot::Sink
    } else if iid == IID_IFILE_OPERATION_RECORDER {
        RecorderSlot::Recorder
    } else {
        return E_NOINTERFACE;
    };

    let folder_pidl = match OwnedPidlBytes::try_new(folder_bytes) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let obj = Arc::new(CFileOperationRecorderObj {
        header: Box::new(UnsafeCell::new([
            recorder_sink_vtbl() as usize,
            recorder_iface_vtbl() as usize,
        ])),
        flags,
        folder_pidl,
        state: Mutex::new(RecorderState {
            hr_state: S_OK,
            retired: false,
            recorded_bytes: 0,
            items: None,
        }),
    });
    let base = obj.base_addr();
    let inserted = {
        let mut table = LIVE_RECORDERS.lock().unwrap_or_else(|e| e.into_inner());
        if table.len() >= MAX_LIVE_RECORDERS {
            false
        } else {
            table.insert(base, (1, Arc::clone(&obj)));
            true
        }
    };
    if !inserted {
        drop(obj);
        return E_OUTOFMEMORY;
    }

    if !is_accessible(ppv as usize, size_of::<*mut c_void>(), true) {
        let _ = recorder_release_at(obj.iface_ptr(RecorderSlot::Sink), RecorderSlot::Sink);
        drop(obj);
        return E_POINTER;
    }
    if spans_overlap(
        ppv as usize,
        size_of::<*mut c_void>(),
        base,
        RECORDER_HEADER_BYTES,
    ) {
        let _ = recorder_release_at(obj.iface_ptr(RecorderSlot::Sink), RecorderSlot::Sink);
        drop(obj);
        return E_INVALIDARG;
    }
    ppv.write_unaligned(obj.iface_ptr(target_slot));
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_call_qi, com_call_release, com_release, ComObj};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::combase::{CoRegisterMallocSpy, CoRevokeMallocSpy};
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use crate::misc::shell32::{ILFree, SHParseDisplayName};
    use crate::strings::to_wide_z;
    use crate::types::{BOOL, S_FALSE, TRUE};
    use crate::user32::misc::{GetMenuItemCount, GetMenuItemID, GetMenuStringW, IsMenu};
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicU32};

    const IID_ICLASS_FACTORY: Guid = guid("00000001-0000-0000-c000-000000000046");
    const IID_IMALLOC_SPY: Guid = guid("0000001d-0000-0000-c000-000000000046");
    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
    const E_ABORT: HRESULT = 0x8000_4004u32 as i32;
    const TEST_PAGE_SIZE: usize = 0x4000;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());
    static TEST_MOUNT_SEQ: AtomicU32 = AtomicU32::new(1);

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RawInfoBarStatusMessage {
        pguid_message: *const u8,
        ids_message: u32,
        id_menu: u32,
    }

    fn wide_to_string(ptr: LPWSTR) -> String {
        let mut units = Vec::new();
        unsafe {
            let mut i = 0usize;
            while i < 4096 {
                let u = ptr.add(i).read_unaligned();
                if u == 0 {
                    break;
                }
                units.push(u);
                i += 1;
            }
        }
        String::from_utf16_lossy(&units)
    }

    fn make_pidl(tag: &[u8]) -> Vec<u8> {
        let cb = (2 + tag.len()) as u16;
        let mut out = Vec::with_capacity(cb as usize + 2);
        out.extend_from_slice(&cb.to_le_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn make_large_pidl(payload_len: usize, fill: u8) -> Vec<u8> {
        let cb = (2 + payload_len) as u16;
        let mut out = Vec::with_capacity(cb as usize + 2);
        out.extend_from_slice(&cb.to_le_bytes());
        out.resize(cb as usize, fill);
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    unsafe fn alloc_cotask_pidl(bytes: &[u8]) -> *mut u8 {
        let p = CoTaskMemAlloc(bytes.len()) as *mut u8;
        assert!(!p.is_null());
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        p
    }

    // Build a real in-memory PE32+ image with a `.rsrc` section containing:
    //   - RT_MENU (4): ID 503 (popup submenu with 2 items) and ID 504 (flat item, no submenu)
    //   - RT_STRING (6): block 2394 (IDs 38288..38303) with slot 4 (38292) = "InfoBarMsg"
    //                    and slot 5 (38293) = "" (empty string)
    fn build_in_memory_shell32_rsrc_pe() -> Vec<u8> {
        let mut rsrc = Vec::<u8>::new();
        let rsrc_rva: u32 = 0x1000;

        let put_u16 = |buf: &mut Vec<u8>, v: u16| buf.extend_from_slice(&v.to_le_bytes());
        let put_u32 = |buf: &mut Vec<u8>, v: u32| buf.extend_from_slice(&v.to_le_bytes());

        let mut menu503 = Vec::new();
        put_u16(&mut menu503, 0);
        put_u16(&mut menu503, 0);
        put_u16(&mut menu503, 0x0090); // MF_POPUP | MF_END
        for u in "Root\0".encode_utf16() {
            put_u16(&mut menu503, u);
        }
        put_u16(&mut menu503, 0x0000);
        put_u16(&mut menu503, 101);
        for u in "ActionOne\0".encode_utf16() {
            put_u16(&mut menu503, u);
        }
        put_u16(&mut menu503, 0x0080);
        put_u16(&mut menu503, 102);
        for u in "ActionTwo\0".encode_utf16() {
            put_u16(&mut menu503, u);
        }

        let mut menu504 = Vec::new();
        put_u16(&mut menu504, 0);
        put_u16(&mut menu504, 0);
        put_u16(&mut menu504, 0x0080);
        put_u16(&mut menu504, 201);
        for u in "FlatOnly\0".encode_utf16() {
            put_u16(&mut menu504, u);
        }

        let mut str_blk = Vec::new();
        for slot in 0..16 {
            if slot == 4 {
                let units: Vec<u16> = "InfoBarMsg".encode_utf16().collect();
                put_u16(&mut str_blk, units.len() as u16);
                for u in units {
                    put_u16(&mut str_blk, u);
                }
            } else {
                put_u16(&mut str_blk, 0);
            }
        }

        let write_dir_hdr = |buf: &mut Vec<u8>, id_entries: u16| {
            put_u32(buf, 0);
            put_u32(buf, 0);
            put_u16(buf, 0);
            put_u16(buf, 0);
            put_u16(buf, 0);
            put_u16(buf, id_entries);
        };
        let dir_bit = 0x8000_0000u32;

        write_dir_hdr(&mut rsrc, 2);
        put_u32(&mut rsrc, 4);
        put_u32(&mut rsrc, dir_bit | 0x020);
        put_u32(&mut rsrc, 6);
        put_u32(&mut rsrc, dir_bit | 0x040);
        assert_eq!(rsrc.len(), 0x020);

        write_dir_hdr(&mut rsrc, 2);
        put_u32(&mut rsrc, 503);
        put_u32(&mut rsrc, dir_bit | 0x058);
        put_u32(&mut rsrc, 504);
        put_u32(&mut rsrc, dir_bit | 0x070);
        assert_eq!(rsrc.len(), 0x040);

        write_dir_hdr(&mut rsrc, 1);
        put_u32(&mut rsrc, 2394);
        put_u32(&mut rsrc, dir_bit | 0x088);
        assert_eq!(rsrc.len(), 0x058);

        write_dir_hdr(&mut rsrc, 1);
        put_u32(&mut rsrc, 0x0409);
        put_u32(&mut rsrc, 0x0A0);
        assert_eq!(rsrc.len(), 0x070);

        write_dir_hdr(&mut rsrc, 1);
        put_u32(&mut rsrc, 0x0409);
        put_u32(&mut rsrc, 0x0B0);
        assert_eq!(rsrc.len(), 0x088);

        write_dir_hdr(&mut rsrc, 1);
        put_u32(&mut rsrc, 0x0409);
        put_u32(&mut rsrc, 0x0C0);
        assert_eq!(rsrc.len(), 0x0A0);

        let off_menu503 = 0x0D0u32;
        let off_menu504 = ((off_menu503 + menu503.len() as u32) + 3) & !3;
        let off_str = ((off_menu504 + menu504.len() as u32) + 3) & !3;

        for &(off, len) in &[
            (off_menu503, menu503.len() as u32),
            (off_menu504, menu504.len() as u32),
            (off_str, str_blk.len() as u32),
        ] {
            put_u32(&mut rsrc, rsrc_rva + off);
            put_u32(&mut rsrc, len);
            put_u32(&mut rsrc, 0);
            put_u32(&mut rsrc, 0);
        }
        assert_eq!(rsrc.len(), 0x0D0);
        rsrc.extend_from_slice(&menu503);
        rsrc.resize(off_menu504 as usize, 0);
        rsrc.extend_from_slice(&menu504);
        rsrc.resize(off_str as usize, 0);
        rsrc.extend_from_slice(&str_blk);

        let mut pe = vec![0u8; 0x2000];
        pe[0] = b'M';
        pe[1] = b'Z';
        pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        let nt = 0x80usize;
        pe[nt..nt + 4].copy_from_slice(b"PE\0\0");
        pe[nt + 4..nt + 6].copy_from_slice(&0x8664u16.to_le_bytes());
        pe[nt + 6..nt + 8].copy_from_slice(&1u16.to_le_bytes());
        pe[nt + 20..nt + 22].copy_from_slice(&240u16.to_le_bytes());
        pe[nt + 22..nt + 24].copy_from_slice(&0x2002u16.to_le_bytes());
        let opt = nt + 24;
        pe[opt..opt + 2].copy_from_slice(&0x020bu16.to_le_bytes());
        pe[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes());
        pe[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes());
        pe[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        pe[opt + 128..opt + 132].copy_from_slice(&rsrc_rva.to_le_bytes());
        pe[opt + 132..opt + 136].copy_from_slice(&(rsrc.len() as u32).to_le_bytes());
        let sec = opt + 240;
        pe[sec..sec + 5].copy_from_slice(b".rsrc");
        pe[sec + 8..sec + 12].copy_from_slice(&(rsrc.len() as u32).to_le_bytes());
        pe[sec + 12..sec + 16].copy_from_slice(&rsrc_rva.to_le_bytes());
        pe[sec + 16..sec + 20].copy_from_slice(&(rsrc.len() as u32).to_le_bytes());
        pe[sec + 20..sec + 24].copy_from_slice(&rsrc_rva.to_le_bytes());
        pe[0x1000..0x1000 + rsrc.len()].copy_from_slice(&rsrc);
        pe
    }

    // --- Mock IOleCommandTarget ---
    struct MockCmdTarget {
        exec_calls: AtomicU32,
        last_cmd_id: AtomicU32,
        last_guid: Mutex<Option<Guid>>,
        return_hr: HRESULT,
        reenter_release: Mutex<Option<usize>>,
        reenter_results: Mutex<Option<(u32, u32, u32, HRESULT)>>,
        protect_on_addref: Mutex<Option<usize>>,
        teardown_reenter_sp: Mutex<Option<usize>>,
        teardown_reenter_seen: Mutex<Option<(u32, u32, HRESULT)>>,
        addref_zero: AtomicBool,
        addref_calls: AtomicU32,
        release_calls: AtomicU32,
        dropped: Arc<AtomicBool>,
    }

    impl Drop for MockCmdTarget {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    static MOCK_CMD_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe extern "win64" fn mock_cmd_qi(
        this: *mut ComObj<MockCmdTarget>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        crate::com::qi_helper(this, riid, ppv, &[IID_IUnknown])
    }

    unsafe extern "win64" fn mock_cmd_add_ref(this: *mut ComObj<MockCmdTarget>) -> u32 {
        let inner = ComObj::inner(this);
        inner.addref_calls.fetch_add(1, Ordering::SeqCst);
        if inner.addref_zero.load(Ordering::SeqCst) {
            return 0;
        }
        if let Some(page) = inner.protect_on_addref.lock().unwrap().take() {
            let mut old = 0u32;
            let ok = VirtualProtect(page as *mut c_void, TEST_PAGE_SIZE, PAGE_READONLY, &mut old);
            assert_eq!(ok, TRUE);
        }
        com_add_ref(this)
    }

    unsafe extern "win64" fn mock_cmd_release(this: *mut ComObj<MockCmdTarget>) -> u32 {
        let inner = ComObj::inner(this);
        inner.release_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(sp) = inner.teardown_reenter_sp.lock().unwrap().take() {
            let r_rel = status_release(sp as *mut c_void);
            let r_add = status_add_ref(sp as *mut c_void);
            let r_hm = status_handle_menu(sp as *mut c_void, 0, 1);
            *inner.teardown_reenter_seen.lock().unwrap() = Some((r_rel, r_add, r_hm));
        }
        com_release(this)
    }

    unsafe extern "win64" fn mock_cmd_query_status(
        _this: *mut ComObj<MockCmdTarget>,
        _pguid: *const u8,
        _c: u32,
        _cmds: *mut c_void,
        _text: *mut c_void,
    ) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn mock_cmd_exec(
        this: *mut ComObj<MockCmdTarget>,
        pguid: *const u8,
        cmd_id: u32,
        cmd_opt: u32,
        pva_in: *mut c_void,
        pva_out: *mut c_void,
    ) -> HRESULT {
        assert_eq!(cmd_opt, 0);
        assert!(pva_in.is_null());
        assert!(pva_out.is_null());
        let inner = ComObj::inner(this);
        inner.exec_calls.fetch_add(1, Ordering::SeqCst);
        inner.last_cmd_id.store(cmd_id, Ordering::SeqCst);
        let g = if pguid.is_null() {
            None
        } else {
            read_guid_checked(pguid)
        };
        *inner.last_guid.lock().unwrap() = g;
        if let Some(sp) = inner.reenter_release.lock().unwrap().take() {
            // Double reentrant Release must NOT eat the method's private Arc pin.
            let r1 = status_release(sp as *mut c_void);
            let r2 = status_release(sp as *mut c_void);
            let r_add = status_add_ref(sp as *mut c_void);
            let mut gbuf = [0u8; 16];
            let mut fl = 0i32;
            let hr_mid = status_get_message_id(sp as *mut c_void, gbuf.as_mut_ptr(), &mut fl);
            *inner.reenter_results.lock().unwrap() = Some((r1, r2, r_add, hr_mid));
        }
        inner.return_hr
    }

    unsafe fn make_mock_cmd_target(
        return_hr: HRESULT,
        dropped: Arc<AtomicBool>,
    ) -> *mut ComObj<MockCmdTarget> {
        let vtbl = register_vtable_once(&MOCK_CMD_VTBL, || {
            [
                mock_cmd_qi as *const () as usize,
                mock_cmd_add_ref as *const () as usize,
                mock_cmd_release as *const () as usize,
                mock_cmd_query_status as *const () as usize,
                mock_cmd_exec as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            MockCmdTarget {
                exec_calls: AtomicU32::new(0),
                last_cmd_id: AtomicU32::new(0),
                last_guid: Mutex::new(None),
                return_hr,
                reenter_release: Mutex::new(None),
                reenter_results: Mutex::new(None),
                protect_on_addref: Mutex::new(None),
                teardown_reenter_sp: Mutex::new(None),
                teardown_reenter_seen: Mutex::new(None),
                addref_zero: AtomicBool::new(false),
                addref_calls: AtomicU32::new(0),
                release_calls: AtomicU32::new(0),
                dropped,
            },
        )
    }

    // --- Mock IInfoBarManager + IClassFactory ---
    struct MockInfoBarState {
        enabled_hr: HRESULT,
        calls: u32,
        last_guid_str: String,
        reenter_release: Option<usize>,
        reenter_results: Option<(u32, u32, u32)>,
        protect_page: Option<usize>,
    }

    struct MockInfoBarManager {
        shared: Arc<Mutex<MockInfoBarState>>,
    }

    static MOCK_IBM_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe extern "win64" fn mock_ibm_qi(
        this: *mut ComObj<MockInfoBarManager>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        crate::com::qi_helper(this, riid, ppv, &[IID_IUnknown, IID_IINFOBAR_MANAGER])
    }

    unsafe extern "win64" fn mock_ibm_unused(
        _this: *mut ComObj<MockInfoBarManager>,
        _arg: *const u16,
    ) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn mock_ibm_is_enabled(
        this: *mut ComObj<MockInfoBarManager>,
        psz_guid: LPWSTR,
    ) -> HRESULT {
        let s = wide_to_string(psz_guid);
        let (hr, reenter, protect_page) = {
            let mut st = ComObj::inner(this).shared.lock().unwrap();
            st.calls += 1;
            st.last_guid_str = s;
            (
                st.enabled_hr,
                st.reenter_release.take(),
                st.protect_page.take(),
            )
        };
        if let Some(page) = protect_page {
            let mut old = 0u32;
            let ok = VirtualProtect(page as *mut c_void, TEST_PAGE_SIZE, PAGE_READONLY, &mut old);
            assert_eq!(ok, TRUE);
        }
        if let Some(sp) = reenter {
            let r1 = status_release(sp as *mut c_void);
            let r2 = status_release(sp as *mut c_void);
            let r_add = status_add_ref(sp as *mut c_void);
            ComObj::inner(this)
                .shared
                .lock()
                .unwrap()
                .reenter_results = Some((r1, r2, r_add));
        }
        hr
    }

    struct MockInfoBarFactory {
        shared: Arc<Mutex<MockInfoBarState>>,
    }

    static MOCK_IBF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe extern "win64" fn mock_ibf_qi(
        this: *mut ComObj<MockInfoBarFactory>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        crate::com::qi_helper(this, riid, ppv, &[IID_IUnknown, IID_ICLASS_FACTORY])
    }

    unsafe extern "win64" fn mock_ibf_create(
        this: *mut ComObj<MockInfoBarFactory>,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !outer.is_null() {
            return E_NOINTERFACE;
        }
        let vtbl = register_vtable_once(&MOCK_IBM_VTBL, || {
            [
                mock_ibm_qi as *const () as usize,
                com_add_ref::<MockInfoBarManager> as *const () as usize,
                com_release::<MockInfoBarManager> as *const () as usize,
                mock_ibm_unused as *const () as usize,
                mock_ibm_is_enabled as *const () as usize,
            ]
        });
        let mgr = ComObj::new(
            vtbl,
            MockInfoBarManager {
                shared: Arc::clone(&ComObj::inner(this).shared),
            },
        );
        let hr = mock_ibm_qi(mgr, riid, ppv);
        com_release(mgr);
        hr
    }

    unsafe extern "win64" fn mock_ibf_lock(
        _this: *mut ComObj<MockInfoBarFactory>,
        _lock: i32,
    ) -> HRESULT {
        S_OK
    }

    // --- Mock IShellItem + IParentAndItem ---
    struct MockRecordedItem {
        parent_pidl: Vec<u8>,
        child_pidl: Vec<u8>,
        qi_hr: HRESULT,
        get_hr: HRESULT,
        alias_child_to_parent: AtomicBool,
        reenter_recorder_iface: Mutex<Option<usize>>,
        reenter_seen_hr: Mutex<Option<HRESULT>>,
        reenter_release_sink: Mutex<Option<usize>>,
        reenter_release_seen: Mutex<Option<(u32, u32)>>,
    }

    static MOCK_ITEM_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe extern "win64" fn mock_item_qi(
        this: *mut ComObj<MockRecordedItem>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let g = riid.read_unaligned();
        if g == IID_IPARENT_AND_ITEM {
            let hr = ComObj::inner(this).qi_hr;
            if hr < 0 {
                return hr;
            }
            com_add_ref(this);
            ppv.write_unaligned(this.cast());
            return S_OK;
        }
        crate::com::qi_helper(this, riid, ppv, &[IID_IUnknown, IID_ISHELL_ITEM])
    }

    unsafe extern "win64" fn mock_item_set_pai(
        _this: *mut ComObj<MockRecordedItem>,
        _p: *const u8,
        _sf: *mut c_void,
        _c: *const u8,
    ) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn mock_item_get_pai(
        this: *mut ComObj<MockRecordedItem>,
        ppidl_parent: *mut *mut u8,
        _ppsf: *mut *mut c_void,
        ppidl_child: *mut *mut u8,
    ) -> HRESULT {
        let inner = ComObj::inner(this);
        if let Some(rec_iface) = inner.reenter_recorder_iface.lock().unwrap().take() {
            let mut cnt = 99u32;
            let mut arr: *mut *mut u8 = null_mut();
            let rhr = rec_iface_get_results(rec_iface as *mut c_void, &mut cnt, &mut arr);
            if rhr >= 0 && !arr.is_null() {
                CoTaskMemFree(arr.cast());
            }
            *inner.reenter_seen_hr.lock().unwrap() = Some(rhr);
        }
        if let Some(sink) = inner.reenter_release_sink.lock().unwrap().take() {
            let r1 = rec_sink_release(sink as *mut c_void);
            let r2 = rec_sink_release(sink as *mut c_void);
            *inner.reenter_release_seen.lock().unwrap() = Some((r1, r2));
        }
        if inner.get_hr < 0 {
            return inner.get_hr;
        }
        if inner.alias_child_to_parent.load(Ordering::SeqCst) {
            let shared = alloc_cotask_pidl(&inner.parent_pidl);
            if !ppidl_parent.is_null() {
                ppidl_parent.write_unaligned(shared);
            }
            if !ppidl_child.is_null() {
                ppidl_child.write_unaligned(shared);
            }
            return S_OK;
        }
        if !ppidl_parent.is_null() {
            ppidl_parent.write_unaligned(alloc_cotask_pidl(&inner.parent_pidl));
        }
        if !ppidl_child.is_null() {
            ppidl_child.write_unaligned(alloc_cotask_pidl(&inner.child_pidl));
        }
        S_OK
    }

    unsafe fn make_mock_item(
        parent_pidl: Vec<u8>,
        child_pidl: Vec<u8>,
        qi_hr: HRESULT,
        get_hr: HRESULT,
    ) -> *mut ComObj<MockRecordedItem> {
        let vtbl = register_vtable_once(&MOCK_ITEM_VTBL, || {
            [
                mock_item_qi as *const () as usize,
                com_add_ref::<MockRecordedItem> as *const () as usize,
                com_release::<MockRecordedItem> as *const () as usize,
                mock_item_set_pai as *const () as usize,
                mock_item_get_pai as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            MockRecordedItem {
                parent_pidl,
                child_pidl,
                qi_hr,
                get_hr,
                alias_child_to_parent: AtomicBool::new(false),
                reenter_recorder_iface: Mutex::new(None),
                reenter_seen_hr: Mutex::new(None),
                reenter_release_sink: Mutex::new(None),
                reenter_release_seen: Mutex::new(None),
            },
        )
    }

    // --- Mock IMallocSpy for OOM & post-alloc output revalidation rollback tests ---
    #[derive(Default)]
    struct TestMallocSpy {
        alloc_seq: AtomicU32,
        fail_on_seq: AtomicU32,
        protect_on_seq: AtomicU32,
        protect_page: AtomicUsize,
    }

    static TEST_SPY_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

    unsafe extern "win64" fn spy_qi(
        this: *mut ComObj<TestMallocSpy>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        crate::com::qi_helper(this, riid, ppv, &[IID_IUnknown, IID_IMALLOC_SPY])
    }

    unsafe extern "win64" fn spy_pre_alloc(
        this: *mut ComObj<TestMallocSpy>,
        req: usize,
    ) -> usize {
        let inner = ComObj::inner(this);
        let seq = inner.alloc_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let fail_seq = inner.fail_on_seq.load(Ordering::SeqCst);
        if fail_seq != 0 && seq == fail_seq {
            return 0;
        }
        req
    }

    unsafe extern "win64" fn spy_post_alloc(
        this: *mut ComObj<TestMallocSpy>,
        actual: *mut c_void,
    ) -> *mut c_void {
        let inner = ComObj::inner(this);
        let seq = inner.alloc_seq.load(Ordering::SeqCst);
        let prot_seq = inner.protect_on_seq.load(Ordering::SeqCst);
        if prot_seq != 0 && seq == prot_seq {
            let page = inner.protect_page.swap(0, Ordering::SeqCst);
            if page != 0 {
                let mut old = 0u32;
                let ok = VirtualProtect(
                    page as *mut c_void,
                    TEST_PAGE_SIZE,
                    PAGE_READONLY,
                    &mut old,
                );
                assert_eq!(ok, TRUE);
            }
        }
        actual
    }

    unsafe extern "win64" fn spy_pre_free(
        _this: *mut ComObj<TestMallocSpy>,
        p: *mut c_void,
        _spyed: BOOL,
    ) -> *mut c_void {
        p
    }

    unsafe extern "win64" fn spy_post_free(_this: *mut ComObj<TestMallocSpy>, _spyed: BOOL) {}

    unsafe extern "win64" fn spy_pre_realloc(
        _this: *mut ComObj<TestMallocSpy>,
        p: *mut c_void,
        req: usize,
        out: *mut *mut c_void,
        _spyed: BOOL,
    ) -> usize {
        if !out.is_null() {
            out.write_unaligned(p);
        }
        req
    }

    unsafe extern "win64" fn spy_post_realloc(
        _this: *mut ComObj<TestMallocSpy>,
        actual: *mut c_void,
        _spyed: BOOL,
    ) -> *mut c_void {
        actual
    }

    unsafe extern "win64" fn spy_pre_get_size(
        _this: *mut ComObj<TestMallocSpy>,
        p: *mut c_void,
        _spyed: BOOL,
    ) -> *mut c_void {
        p
    }

    unsafe extern "win64" fn spy_post_get_size(
        _this: *mut ComObj<TestMallocSpy>,
        cb: usize,
        _spyed: BOOL,
    ) -> usize {
        cb
    }

    unsafe extern "win64" fn spy_pre_did_alloc(
        _this: *mut ComObj<TestMallocSpy>,
        p: *mut c_void,
        _spyed: BOOL,
    ) -> *mut c_void {
        p
    }

    unsafe extern "win64" fn spy_post_did_alloc(
        _this: *mut ComObj<TestMallocSpy>,
        _p: *mut c_void,
        _spyed: BOOL,
        actual: i32,
    ) -> i32 {
        actual
    }

    unsafe extern "win64" fn spy_pre_minimize(_this: *mut ComObj<TestMallocSpy>) {}
    unsafe extern "win64" fn spy_post_minimize(_this: *mut ComObj<TestMallocSpy>) {}

    unsafe fn make_test_malloc_spy() -> *mut ComObj<TestMallocSpy> {
        let vtbl = register_vtable_once(&TEST_SPY_VTBL, || {
            [
                spy_qi as *const () as usize,
                com_add_ref::<TestMallocSpy> as *const () as usize,
                com_release::<TestMallocSpy> as *const () as usize,
                spy_pre_alloc as *const () as usize,
                spy_post_alloc as *const () as usize,
                spy_pre_free as *const () as usize,
                spy_post_free as *const () as usize,
                spy_pre_realloc as *const () as usize,
                spy_post_realloc as *const () as usize,
                spy_pre_get_size as *const () as usize,
                spy_post_get_size as *const () as usize,
                spy_pre_did_alloc as *const () as usize,
                spy_post_did_alloc as *const () as usize,
                spy_pre_minimize as *const () as usize,
                spy_post_minimize as *const () as usize,
            ]
        });
        ComObj::new(vtbl, TestMallocSpy::default())
    }

    #[test]
    fn status_provider_lifecycle_infobar_manager_resources_and_exec() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let msg_guid = guid("7a96613c-c5cd-4b54-860f-941ed06b166c");
            let msg_guid_bytes = msg_guid.to_bytes();
            let iid_ib = IID_IINFOBAR_MESSAGE.to_bytes();
            let iid_unk = IID_IUnknown.to_bytes();
            let iid_bad = IID_IFILE_OPERATION_RECORDER.to_bytes();

            let ism = RawInfoBarStatusMessage {
                pguid_message: msg_guid_bytes.as_ptr(),
                ids_message: 38292,
                id_menu: 503,
            };

            // 1. Negative factory argument checks & balanced pct Release on E_NOINTERFACE.
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    null_mut(),
                    iid_ib.as_ptr(),
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    null(),
                    null_mut(),
                    iid_ib.as_ptr(),
                    &mut out,
                ),
                E_POINTER
            );
            assert!(out.is_null());
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    null_mut(),
                    null(),
                    &mut out,
                ),
                E_POINTER
            );
            let dropped_noif = Arc::new(AtomicBool::new(false));
            let cmd_noif = make_mock_cmd_target(S_OK, Arc::clone(&dropped_noif));
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    cmd_noif.cast(),
                    iid_bad.as_ptr(),
                    &mut out,
                ),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            assert_eq!(ComObj::inner(cmd_noif).addref_calls.load(Ordering::SeqCst), 1);
            assert_eq!(ComObj::inner(cmd_noif).release_calls.load(Ordering::SeqCst), 1);
            assert!(!dropped_noif.load(Ordering::SeqCst));
            assert_eq!(com_release(cmd_noif), 0);
            assert!(dropped_noif.load(Ordering::SeqCst));

            // 2. Create live CStatusProvider with IOleCommandTarget and verify canonical identity.
            let dropped_cmd = Arc::new(AtomicBool::new(false));
            let cmd = make_mock_cmd_target(E_ABORT, Arc::clone(&dropped_cmd));
            let mut sp: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    cmd.cast(),
                    iid_ib.as_ptr(),
                    &mut sp,
                ),
                S_OK
            );
            assert!(!sp.is_null());
            let mut sp_unk: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sp, &IID_IUnknown, &mut sp_unk), S_OK);
            assert_eq!(sp, sp_unk);
            assert_eq!(com_call_release(sp_unk), 1);

            // 3. GetMessageID without CLSID_InfoBarManager registered -> S_OK + unaligned write.
            let mut raw_guid_buf = [0xAAu8; 18];
            let mut raw_flags_buf = [0xBBu8; 6];
            assert_eq!(
                status_get_message_id(
                    sp,
                    raw_guid_buf.as_mut_ptr().add(1),
                    raw_flags_buf.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            assert_eq!(raw_guid_buf[0], 0xAA);
            assert_eq!(raw_guid_buf[17], 0xAA);
            assert_eq!(&raw_guid_buf[1..17], &msg_guid_bytes);
            assert_eq!(&raw_flags_buf[1..5], &0i32.to_le_bytes());

            // 4. Register mock CLSID_InfoBarManager via CoRegisterClassObject and verify
            //    IsInfoBarEnabled S_OK / S_FALSE / double re-entrant Release.
            let ibm_state = Arc::new(Mutex::new(MockInfoBarState {
                enabled_hr: S_FALSE,
                calls: 0,
                last_guid_str: String::new(),
                reenter_release: None,
                reenter_results: None,
                protect_page: None,
            }));
            let ibf_vtbl = register_vtable_once(&MOCK_IBF_VTBL, || {
                [
                    mock_ibf_qi as *const () as usize,
                    com_add_ref::<MockInfoBarFactory> as *const () as usize,
                    com_release::<MockInfoBarFactory> as *const () as usize,
                    mock_ibf_create as *const () as usize,
                    mock_ibf_lock as *const () as usize,
                ]
            });
            let ibf = ComObj::new(
                ibf_vtbl,
                MockInfoBarFactory {
                    shared: Arc::clone(&ibm_state),
                },
            );
            let mut cookie = 0u32;
            let clsid_ibm = CLSID_INFOBAR_MANAGER.to_bytes();
            assert_eq!(
                CoRegisterClassObject(
                    clsid_ibm.as_ptr(),
                    ibf.cast(),
                    CLSCTX_INPROC_SERVER,
                    1,
                    &mut cookie,
                ),
                S_OK
            );

            // Disabled (S_FALSE) -> E_FAIL and preserves output buffers.
            let mut keep_guid = [0xCCu8; 16];
            let mut keep_flags = 77i32;
            assert_eq!(
                status_get_message_id(sp, keep_guid.as_mut_ptr(), &mut keep_flags),
                E_FAIL
            );
            assert_eq!(keep_guid, [0xCCu8; 16]);
            assert_eq!(keep_flags, 77);
            {
                let st = ibm_state.lock().unwrap();
                assert_eq!(st.calls, 1);
                assert!(st
                    .last_guid_str
                    .eq_ignore_ascii_case("{7A96613C-C5CD-4B54-860F-941ED06B166C}"));
            }

            // Enabled (S_OK) -> S_OK + writes GUID & flags=0.
            ibm_state.lock().unwrap().enabled_hr = S_OK;
            assert_eq!(
                status_get_message_id(sp, keep_guid.as_mut_ptr(), &mut keep_flags),
                S_OK
            );
            assert_eq!(keep_guid, msg_guid_bytes);
            assert_eq!(keep_flags, 0);

            // Double re-entrant Release inside IInfoBarManager::IsInfoBarEnabled must not
            // eat the method's private Arc pin or UAF.
            let mut sp_reenter: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    null_mut(),
                    iid_ib.as_ptr(),
                    &mut sp_reenter,
                ),
                S_OK
            );
            ibm_state.lock().unwrap().reenter_release = Some(sp_reenter as usize);
            keep_guid = [0u8; 16];
            keep_flags = -1;
            assert_eq!(
                status_get_message_id(sp_reenter, keep_guid.as_mut_ptr(), &mut keep_flags),
                S_OK
            );
            assert_eq!(ibm_state.lock().unwrap().reenter_results, Some((0, 0, 0)));
            assert_eq!(keep_guid, msg_guid_bytes);
            assert_eq!(keep_flags, 0);
            assert!(pin_status(sp_reenter).is_none());

            assert_eq!(CoRevokeClassObject(cookie), S_OK);
            assert_eq!(com_release(ibf), 0);

            // 5. GetMessageW & CreateMenu: fail honestly without loader, then succeed with real
            //    in-memory PE32+ RT_STRING + RT_MENU resource image via private Arc registry
            //    (never raw-dereferencing `sp`).
            let mut msg_ptr: LPWSTR = 1usize as LPWSTR;
            assert!(status_get_message_w(sp, &mut msg_ptr) < 0);
            assert!(msg_ptr.is_null());

            let pe_img = build_in_memory_shell32_rsrc_pe();
            {
                let obj = pin_status(sp).expect("live status provider");
                let mut m = obj.shell32_mod.lock().unwrap();
                m.hmod = pe_img.as_ptr() as usize;
                m.owned = false;
            }
            assert_eq!(status_get_message_w(sp, &mut msg_ptr), S_OK);
            assert!(!msg_ptr.is_null());
            assert_eq!(wide_to_string(msg_ptr), "InfoBarMsg");
            CoTaskMemFree(msg_ptr.cast());

            let mut hmenu = 0usize;
            assert_eq!(status_create_menu(sp, &mut hmenu), S_OK);
            assert_ne!(hmenu, 0);
            assert_eq!(IsMenu(hmenu), TRUE);
            assert_eq!(GetMenuItemCount(hmenu), 2);
            assert_eq!(GetMenuItemID(hmenu, 0), 101);
            assert_eq!(GetMenuItemID(hmenu, 1), 102);
            let mut label_buf = [0u16; 32];
            assert!(GetMenuStringW(hmenu, 0, label_buf.as_mut_ptr(), 32, MF_BYPOSITION) > 0);
            assert_eq!(wide_to_string(label_buf.as_mut_ptr()), "ActionOne");
            assert_eq!(DestroyMenu(hmenu), TRUE);

            // 6. HandleMenu invokes IOleCommandTarget::Exec unlocked & tolerates double
            //    re-entrant Release plus re-entrant teardown callbacks on `pct->Release`.
            assert_eq!(status_handle_menu(sp, 0x1234, 101), E_ABORT);
            assert_eq!(ComObj::inner(cmd).exec_calls.load(Ordering::SeqCst), 1);
            assert_eq!(ComObj::inner(cmd).last_cmd_id.load(Ordering::SeqCst), 101);
            assert_eq!(*ComObj::inner(cmd).last_guid.lock().unwrap(), Some(msg_guid));

            *ComObj::inner(cmd).reenter_release.lock().unwrap() = Some(sp as usize);
            *ComObj::inner(cmd).teardown_reenter_sp.lock().unwrap() = Some(sp as usize);
            assert_eq!(status_handle_menu(sp, 0, 102), E_ABORT);
            assert_eq!(ComObj::inner(cmd).last_cmd_id.load(Ordering::SeqCst), 102);
            assert_eq!(
                *ComObj::inner(cmd).reenter_results.lock().unwrap(),
                Some((0, 0, 0, E_INVALIDARG))
            );
            assert_eq!(
                *ComObj::inner(cmd).teardown_reenter_seen.lock().unwrap(),
                Some((0, 0, E_INVALIDARG))
            );
            assert!(pin_status(sp).is_none());
            assert_eq!(
                status_get_message_id(sp, keep_guid.as_mut_ptr(), &mut keep_flags),
                E_INVALIDARG
            );
            assert_eq!(com_release(cmd), 0);
            assert!(dropped_cmd.load(Ordering::SeqCst));

            // 7. Negative cases: pct == NULL, id_menu == u32::MAX, flat menu 504 (no submenu),
            //    and empty RT_STRING slot 38293.
            let ism_nomenu = RawInfoBarStatusMessage {
                pguid_message: null(),
                ids_message: 38293,
                id_menu: u32::MAX,
            };
            let mut sp2: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism_nomenu as *const RawInfoBarStatusMessage).cast(),
                    null_mut(),
                    iid_unk.as_ptr(),
                    &mut sp2,
                ),
                S_OK
            );
            assert_eq!(status_handle_menu(sp2, 0, 1), E_FAIL);
            assert_eq!(status_create_menu(sp2, &mut hmenu), E_FAIL);
            assert_eq!(hmenu, 0);
            assert_eq!(
                status_get_message_id(sp2, keep_guid.as_mut_ptr(), &mut keep_flags),
                E_POINTER
            );
            {
                let obj = pin_status(sp2).expect("live sp2");
                let mut m = obj.shell32_mod.lock().unwrap();
                m.hmod = pe_img.as_ptr() as usize;
                m.owned = false;
            }
            assert_eq!(status_get_message_w(sp2, &mut msg_ptr), S_OK);
            assert_eq!(wide_to_string(msg_ptr), "");
            CoTaskMemFree(msg_ptr.cast());
            assert_eq!(com_call_release(sp2), 0);

            let ism_flat = RawInfoBarStatusMessage {
                pguid_message: msg_guid_bytes.as_ptr(),
                ids_message: 38292,
                id_menu: 504,
            };
            let mut sp3: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism_flat as *const RawInfoBarStatusMessage).cast(),
                    null_mut(),
                    iid_ib.as_ptr(),
                    &mut sp3,
                ),
                S_OK
            );
            {
                let obj = pin_status(sp3).expect("live sp3");
                let mut m = obj.shell32_mod.lock().unwrap();
                m.hmod = pe_img.as_ptr() as usize;
                m.owned = false;
            }
            hmenu = 0xDEAD;
            assert_eq!(status_create_menu(sp3, &mut hmenu), E_FAIL);
            assert_eq!(hmenu, 0);
            assert_eq!(com_call_release(sp3), 0);
        }
    }

    #[test]
    fn status_provider_hardening_forged_overlaps_callbacks_revalidation_and_bounds() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let msg_guid = guid("31b0e0aa-5d62-4f9e-b1c0-0f7a8b9c1d2e");
            let msg_guid_bytes = msg_guid.to_bytes();
            let iid_ib = IID_IINFOBAR_MESSAGE.to_bytes();
            let ism = RawInfoBarStatusMessage {
                pguid_message: msg_guid_bytes.as_ptr(),
                ids_message: 38292,
                id_menu: 503,
            };

            let mut sp: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    null_mut(),
                    iid_ib.as_ptr(),
                    &mut sp,
                ),
                S_OK
            );

            // 1. Forged aligned & +1 unaligned header copies rejected without deref.
            let mut forged = [0u8; 32];
            for off in 0..=1usize {
                forged.fill(0);
                std::ptr::copy_nonoverlapping(
                    sp.cast::<u8>(),
                    forged.as_mut_ptr().add(off),
                    STATUS_HEADER_BYTES,
                );
                let f = forged.as_mut_ptr().add(off).cast::<c_void>();
                let mut tmp_out: *mut c_void = 1usize as *mut c_void;
                let mut gbuf = [0u8; 16];
                let mut fl = 0i32;
                let mut mptr: LPWSTR = 1usize as LPWSTR;
                let mut hmenu = 1usize;
                assert_eq!(status_add_ref(f), 0);
                assert_eq!(status_release(f), 0);
                assert_eq!(status_qi(f, iid_ib.as_ptr(), &mut tmp_out), E_INVALIDARG);
                assert!(tmp_out.is_null());
                assert_eq!(status_get_message_id(f, gbuf.as_mut_ptr(), &mut fl), E_INVALIDARG);
                assert_eq!(status_get_message_w(f, &mut mptr), E_INVALIDARG);
                assert!(mptr.is_null());
                assert_eq!(status_create_menu(f, &mut hmenu), E_INVALIDARG);
                assert_eq!(hmenu, 0);
                assert_eq!(status_handle_menu(f, 0, 1), E_INVALIDARG);
            }

            // 2. Overlapping output pointers rejected without corrupting inputs or live header.
            let mut iid_overlap = iid_ib;
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    null_mut(),
                    iid_overlap.as_ptr(),
                    iid_overlap.as_mut_ptr().add(2).cast(),
                ),
                E_INVALIDARG
            );
            assert_eq!(iid_overlap, iid_ib);

            let mut ism_overlap = ism;
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism_overlap as *const RawInfoBarStatusMessage).cast(),
                    null_mut(),
                    iid_ib.as_ptr(),
                    (&raw mut ism_overlap).cast::<u8>().add(4).cast(),
                ),
                E_INVALIDARG
            );
            assert_eq!(ism_overlap.ids_message, 38292);

            let mut guid_ov = [0u8; 20];
            assert_eq!(
                status_get_message_id(
                    sp,
                    guid_ov.as_mut_ptr(),
                    guid_ov.as_mut_ptr().add(8).cast(),
                ),
                E_INVALIDARG
            );
            assert_eq!(status_qi(sp, iid_ib.as_ptr(), sp.cast()), E_INVALIDARG);
            assert_eq!(status_get_message_w(sp, sp.cast()), E_INVALIDARG);
            assert_eq!(status_create_menu(sp, sp.cast()), E_INVALIDARG);
            assert_eq!(status_release(sp), 0);

            // 3. Validated callbacks & AddRefs: non-executable vtable slot & AddRef == 0 rejected.
            let mut non_exec_target = 0xDEAD_BEEFusize;
            let fake_vtbl: [usize; 5] = [
                (&raw mut non_exec_target) as usize,
                (&raw mut non_exec_target) as usize,
                (&raw mut non_exec_target) as usize,
                (&raw mut non_exec_target) as usize,
                (&raw mut non_exec_target) as usize,
            ];
            let mut fake_pct = fake_vtbl.as_ptr();
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    (&raw mut fake_pct).cast(),
                    iid_ib.as_ptr(),
                    &mut out,
                ),
                E_POINTER
            );
            assert!(out.is_null());

            let dropped_zero = Arc::new(AtomicBool::new(false));
            let cmd_zero = make_mock_cmd_target(S_OK, Arc::clone(&dropped_zero));
            ComObj::inner(cmd_zero)
                .addref_zero
                .store(true, Ordering::SeqCst);
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    cmd_zero.cast(),
                    iid_ib.as_ptr(),
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert!(out.is_null());
            assert_eq!(com_release(cmd_zero), 0);
            assert!(dropped_zero.load(Ordering::SeqCst));

            // 4. Post-callback output revalidation + rollback via VirtualProtect(PAGE_READONLY).
            let page = VirtualAlloc(null_mut(), TEST_PAGE_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let dropped_rb = Arc::new(AtomicBool::new(false));
            let cmd_rb = make_mock_cmd_target(S_OK, Arc::clone(&dropped_rb));
            *ComObj::inner(cmd_rb).protect_on_addref.lock().unwrap() = Some(page as usize);
            let live_before = LIVE_STATUS_PROVIDERS.lock().unwrap().len();
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    cmd_rb.cast(),
                    iid_ib.as_ptr(),
                    page.cast(),
                ),
                E_POINTER
            );
            assert_eq!(LIVE_STATUS_PROVIDERS.lock().unwrap().len(), live_before);
            assert_eq!(ComObj::inner(cmd_rb).addref_calls.load(Ordering::SeqCst), 1);
            assert_eq!(ComObj::inner(cmd_rb).release_calls.load(Ordering::SeqCst), 1);
            assert_eq!(com_release(cmd_rb), 0);
            assert!(dropped_rb.load(Ordering::SeqCst));

            // Restore page to RW and test post-callback output revalidation in GetMessageID.
            let mut old = 0u32;
            assert_eq!(VirtualProtect(page, TEST_PAGE_SIZE, PAGE_READWRITE, &mut old), TRUE);
            let ibm_state = Arc::new(Mutex::new(MockInfoBarState {
                enabled_hr: S_OK,
                calls: 0,
                last_guid_str: String::new(),
                reenter_release: None,
                reenter_results: None,
                protect_page: Some(page as usize),
            }));
            let ibf_vtbl = register_vtable_once(&MOCK_IBF_VTBL, || {
                [
                    mock_ibf_qi as *const () as usize,
                    com_add_ref::<MockInfoBarFactory> as *const () as usize,
                    com_release::<MockInfoBarFactory> as *const () as usize,
                    mock_ibf_create as *const () as usize,
                    mock_ibf_lock as *const () as usize,
                ]
            });
            let ibf = ComObj::new(
                ibf_vtbl,
                MockInfoBarFactory {
                    shared: Arc::clone(&ibm_state),
                },
            );
            let mut cookie = 0u32;
            let clsid_ibm = CLSID_INFOBAR_MANAGER.to_bytes();
            assert_eq!(
                CoRegisterClassObject(
                    clsid_ibm.as_ptr(),
                    ibf.cast(),
                    CLSCTX_INPROC_SERVER,
                    1,
                    &mut cookie,
                ),
                S_OK
            );
            let mut sp_prot: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    null_mut(),
                    iid_ib.as_ptr(),
                    &mut sp_prot,
                ),
                S_OK
            );
            let mut flags_out = 99i32;
            assert_eq!(
                status_get_message_id(sp_prot, page.cast(), &mut flags_out),
                E_POINTER
            );
            assert_eq!(flags_out, 99);
            assert_eq!(status_release(sp_prot), 0);
            assert_eq!(CoRevokeClassObject(cookie), S_OK);
            assert_eq!(com_release(ibf), 0);
            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);

            // 5. Bounded live registry count (`MAX_LIVE_STATUS_PROVIDERS`).
            let existing = LIVE_STATUS_PROVIDERS.lock().unwrap().len();
            let mut live_ptrs = Vec::with_capacity(MAX_LIVE_STATUS_PROVIDERS - existing);
            for _ in existing..MAX_LIVE_STATUS_PROVIDERS {
                let mut p: *mut c_void = null_mut();
                assert_eq!(
                    STORAGE_CStatusProvider_CreateInstance(
                        (&ism as *const RawInfoBarStatusMessage).cast(),
                        null_mut(),
                        iid_ib.as_ptr(),
                        &mut p,
                    ),
                    S_OK
                );
                live_ptrs.push(p);
            }
            let dropped_full = Arc::new(AtomicBool::new(false));
            let cmd_full = make_mock_cmd_target(S_OK, Arc::clone(&dropped_full));
            let mut extra: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    cmd_full.cast(),
                    iid_ib.as_ptr(),
                    &mut extra,
                ),
                E_OUTOFMEMORY
            );
            assert!(extra.is_null());
            assert_eq!(ComObj::inner(cmd_full).addref_calls.load(Ordering::SeqCst), 1);
            assert_eq!(ComObj::inner(cmd_full).release_calls.load(Ordering::SeqCst), 1);
            assert_eq!(com_release(cmd_full), 0);
            assert!(dropped_full.load(Ordering::SeqCst));

            // Releasing one slot allows creating another provider cleanly.
            let freed = live_ptrs.pop().unwrap();
            assert_eq!(status_release(freed), 0);
            let mut replacement: *mut c_void = null_mut();
            assert_eq!(
                STORAGE_CStatusProvider_CreateInstance(
                    (&ism as *const RawInfoBarStatusMessage).cast(),
                    null_mut(),
                    iid_ib.as_ptr(),
                    &mut replacement,
                ),
                S_OK
            );
            live_ptrs.push(replacement);
            for p in live_ptrs {
                assert_eq!(status_release(p), 0);
            }
        }
    }

    #[test]
    fn file_operation_recorder_identity_filtering_vfs_mount_and_reentrancy() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Isolated VFS mount: parse real shell filesystem PIDLs without touching host C:\.
            let seq = TEST_MOUNT_SEQ.fetch_add(1, Ordering::Relaxed);
            let win_root = format!(r"C:\windows\temp\ws_st182_{}_{}", std::process::id(), seq);
            let mount = crate::path::tests::temp_mount(&win_root);
            std::fs::create_dir_all(mount.root.join("DirAlpha")).unwrap();
            std::fs::create_dir_all(mount.root.join("DirBeta")).unwrap();
            std::fs::write(mount.root.join("DirAlpha").join("One.txt"), b"1").unwrap();

            let mut raw_pidl_alpha: *mut u8 = null_mut();
            let mut raw_pidl_alpha_upper: *mut u8 = null_mut();
            let mut raw_pidl_beta: *mut u8 = null_mut();
            let alpha_w = to_wide_z(&format!(r"{win_root}\DirAlpha"));
            let alpha_upper_w = to_wide_z(&format!(r"{win_root}\DIRALPHA"));
            let beta_w = to_wide_z(&format!(r"{win_root}\DirBeta"));
            assert_eq!(
                SHParseDisplayName(alpha_w.as_ptr(), null_mut(), &mut raw_pidl_alpha, 0, null_mut()),
                S_OK
            );
            assert_eq!(
                SHParseDisplayName(
                    alpha_upper_w.as_ptr(),
                    null_mut(),
                    &mut raw_pidl_alpha_upper,
                    0,
                    null_mut(),
                ),
                S_OK
            );
            assert_eq!(
                SHParseDisplayName(beta_w.as_ptr(), null_mut(), &mut raw_pidl_beta, 0, null_mut()),
                S_OK
            );
            let folder_a = copy_pidl_checked(raw_pidl_alpha).unwrap();
            let folder_a_upper = copy_pidl_checked(raw_pidl_alpha_upper).unwrap();
            let folder_b = copy_pidl_checked(raw_pidl_beta).unwrap();
            ILFree(raw_pidl_alpha);
            ILFree(raw_pidl_alpha_upper);
            ILFree(raw_pidl_beta);

            let child_1 = make_pidl(b"Child1");
            let child_2 = make_pidl(b"Child2");
            let child_3 = make_pidl(b"Child3");
            let bad_pidl = [1u8, 0u8, 0u8, 0u8];

            let iid_sink = IID_IFILE_OPERATION_PROGRESS_SINK.to_bytes();
            let iid_rec = IID_IFILE_OPERATION_RECORDER.to_bytes();
            let iid_bad = IID_IINFOBAR_MESSAGE.to_bytes();

            // 1. Negative factory checks.
            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    folder_a.as_ptr(),
                    RECORDER_FLAG_COPY,
                    iid_sink.as_ptr(),
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    null(),
                    RECORDER_FLAG_COPY,
                    iid_sink.as_ptr(),
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert!(out.is_null());
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    bad_pidl.as_ptr(),
                    RECORDER_FLAG_COPY,
                    iid_sink.as_ptr(),
                    &mut out,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    folder_a.as_ptr(),
                    RECORDER_FLAG_COPY,
                    iid_bad.as_ptr(),
                    &mut out,
                ),
                E_NOINTERFACE
            );

            // 2. Create recorder for Copy | Rename and verify dual-interface canonical IUnknown.
            let mut sink: *mut c_void = null_mut();
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    folder_a.as_ptr(),
                    RECORDER_FLAG_COPY | RECORDER_FLAG_RENAME,
                    iid_sink.as_ptr(),
                    &mut sink,
                ),
                S_OK
            );
            let mut rec: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sink, &IID_IFILE_OPERATION_RECORDER, &mut rec), S_OK);
            assert_ne!(sink, rec);
            let mut unk_from_sink: *mut c_void = null_mut();
            let mut unk_from_rec: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sink, &IID_IUnknown, &mut unk_from_sink), S_OK);
            assert_eq!(com_call_qi(rec, &IID_IUnknown, &mut unk_from_rec), S_OK);
            assert_eq!(unk_from_sink, sink);
            assert_eq!(unk_from_rec, sink);
            assert_eq!(com_call_release(unk_from_sink), 3);
            assert_eq!(com_call_release(unk_from_rec), 2);

            // 3. GetResults before any eligible op -> E_UNEXPECTED.
            let mut count = 99u32;
            let mut arr: *mut *mut u8 = 1usize as *mut *mut u8;
            assert_eq!(rec_iface_get_results(rec, &mut count, &mut arr), E_UNEXPECTED);
            assert_eq!(rec_iface_get_results(rec, null_mut(), &mut arr), E_POINTER);
            assert_eq!(rec_iface_get_results(rec, &mut count, null_mut()), E_POINTER);

            // 4. Filtering, case-insensitive VFS PIDL match, non-matching parent, re-entrancy.
            let item_match_1 = make_mock_item(folder_a_upper.clone(), child_1.clone(), S_OK, S_OK);
            let item_match_2 = make_mock_item(folder_a.clone(), child_2.clone(), S_OK, S_OK);
            let item_other = make_mock_item(folder_b.clone(), child_3.clone(), S_OK, S_OK);

            *ComObj::inner(item_match_1)
                .reenter_recorder_iface
                .lock()
                .unwrap() = Some(rec as usize);

            assert_eq!(
                rec_sink_post_move_item(sink, 0, null_mut(), null_mut(), null(), S_OK, item_match_2.cast()),
                S_OK
            );
            assert_eq!(
                rec_sink_post_copy_item(sink, 0, null_mut(), null_mut(), null(), E_FAIL, item_match_2.cast()),
                S_OK
            );
            assert_eq!(rec_iface_get_results(rec, &mut count, &mut arr), E_UNEXPECTED);

            assert_eq!(
                rec_sink_post_copy_item(sink, 0, null_mut(), null_mut(), null(), S_OK, item_match_1.cast()),
                S_OK
            );
            assert_eq!(*ComObj::inner(item_match_1).reenter_seen_hr.lock().unwrap(), Some(S_OK));
            assert_eq!(
                rec_sink_post_copy_item(sink, 0, null_mut(), null_mut(), null(), S_OK, item_other.cast()),
                S_OK
            );
            assert_eq!(
                rec_sink_post_rename_item(sink, 0, null_mut(), null(), S_OK, item_match_2.cast()),
                S_OK
            );

            // Unaligned GetResults output check.
            let mut cnt_raw = [0xAAu8; 6];
            let mut arr_raw = [0xBBu8; 10];
            assert_eq!(
                rec_iface_get_results(
                    rec,
                    cnt_raw.as_mut_ptr().add(1).cast(),
                    arr_raw.as_mut_ptr().add(1).cast(),
                ),
                S_OK
            );
            let got_cnt = u32::from_le_bytes([cnt_raw[1], cnt_raw[2], cnt_raw[3], cnt_raw[4]]);
            let got_arr = usize::from_le_bytes(arr_raw[1..9].try_into().unwrap()) as *mut *mut u8;
            assert_eq!(got_cnt, 2);
            assert!(!got_arr.is_null());
            let p0 = got_arr.add(0).read_unaligned();
            let p1 = got_arr.add(1).read_unaligned();
            assert_eq!(copy_pidl_checked(p0).unwrap(), child_1);
            assert_eq!(copy_pidl_checked(p1).unwrap(), child_2);
            CoTaskMemFree(p0.cast());
            CoTaskMemFree(p1.cast());
            CoTaskMemFree(got_arr.cast());

            // Second GetResults returns S_OK with count 0 (ownership drained).
            assert_eq!(rec_iface_get_results(rec, &mut count, &mut arr), S_OK);
            assert_eq!(count, 0);
            assert!(!arr.is_null());
            CoTaskMemFree(arr.cast());

            // 5. Latched error propagation on QI(IParentAndItem) failure.
            let item_bad_qi = make_mock_item(folder_a.clone(), child_1.clone(), E_ACCESSDENIED, S_OK);
            assert_eq!(
                rec_sink_post_copy_item(sink, 0, null_mut(), null_mut(), null(), S_OK, item_bad_qi.cast()),
                S_OK
            );
            assert_eq!(rec_iface_get_results(rec, &mut count, &mut arr), E_ACCESSDENIED);

            assert_eq!(com_release(item_match_1), 0);
            assert_eq!(com_release(item_match_2), 0);
            assert_eq!(com_release(item_other), 0);
            assert_eq!(com_release(item_bad_qi), 0);
            assert_eq!(com_call_release(rec), 1);
            assert_eq!(com_call_release(sink), 0);
            assert!(pin_recorder_at(sink, RecorderSlot::Sink).is_none());

            // 6. Double reentrant Release inside GetParentAndItem does not eat method Arc pin.
            let mut sink_re: *mut c_void = null_mut();
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    folder_a.as_ptr(),
                    RECORDER_FLAG_COPY,
                    iid_sink.as_ptr(),
                    &mut sink_re,
                ),
                S_OK
            );
            let item_re = make_mock_item(folder_a.clone(), child_1, S_OK, S_OK);
            *ComObj::inner(item_re).reenter_release_sink.lock().unwrap() = Some(sink_re as usize);
            assert_eq!(
                rec_sink_post_copy_item(sink_re, 0, null_mut(), null_mut(), null(), S_OK, item_re.cast()),
                S_OK
            );
            assert_eq!(*ComObj::inner(item_re).reenter_release_seen.lock().unwrap(), Some((0, 0)));
            assert!(pin_recorder_at(sink_re, RecorderSlot::Sink).is_none());
            assert_eq!(com_release(item_re), 0);

            // 7. Unclaimed recorded items are freed cleanly on final Release.
            let mut rec2: *mut c_void = null_mut();
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    folder_a.as_ptr(),
                    RECORDER_FLAG_NEW,
                    iid_rec.as_ptr(),
                    &mut rec2,
                ),
                S_OK
            );
            let mut sink2: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi(rec2, &IID_IFILE_OPERATION_PROGRESS_SINK, &mut sink2),
                S_OK
            );
            let item_unclaimed = make_mock_item(folder_a, child_3, S_OK, S_OK);
            assert_eq!(
                rec_sink_post_new_item(
                    sink2,
                    0,
                    null_mut(),
                    null(),
                    null(),
                    0,
                    S_OK,
                    item_unclaimed.cast(),
                ),
                S_OK
            );
            assert_eq!(com_release(item_unclaimed), 0);
            assert_eq!(com_call_release(sink2), 1);
            assert_eq!(com_call_release(rec2), 0);
            drop(mount);
        }
    }

    #[test]
    fn file_operation_recorder_hardening_slots_private_pidls_budgets_and_rollback() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let folder_a = make_pidl(b"HardDir");
            let child_1 = make_pidl(b"C1.bin");
            let child_2 = make_pidl(b"C2.bin");
            let iid_sink = IID_IFILE_OPERATION_PROGRESS_SINK.to_bytes();
            let iid_rec = IID_IFILE_OPERATION_RECORDER.to_bytes();

            let mut sink: *mut c_void = null_mut();
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    folder_a.as_ptr(),
                    RECORDER_FLAG_COPY,
                    iid_sink.as_ptr(),
                    &mut sink,
                ),
                S_OK
            );
            let mut rec: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sink, &IID_IFILE_OPERATION_RECORDER, &mut rec), S_OK);

            // 1. Slot-aware cross-interface confusion rejected.
            let mut tmp_out: *mut c_void = 1usize as *mut c_void;
            let mut cnt = 0u32;
            let mut arr: *mut *mut u8 = null_mut();
            assert_eq!(rec_sink_add_ref(rec), 0);
            assert_eq!(rec_sink_release(rec), 0);
            assert_eq!(rec_sink_qi(rec, iid_sink.as_ptr(), &mut tmp_out), E_INVALIDARG);
            assert!(tmp_out.is_null());
            assert_eq!(rec_sink_noop_0(rec), E_INVALIDARG);
            assert_eq!(
                rec_sink_post_copy_item(rec, 0, null_mut(), null_mut(), null(), S_OK, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(rec_iface_add_ref(sink), 0);
            assert_eq!(rec_iface_release(sink), 0);
            assert_eq!(rec_iface_qi(sink, iid_rec.as_ptr(), &mut tmp_out), E_INVALIDARG);
            assert!(tmp_out.is_null());
            assert_eq!(rec_iface_get_results(sink, &mut cnt, &mut arr), E_INVALIDARG);

            // 2. Forged aligned & +1 unaligned dual headers rejected without deref.
            let mut forged = [0u8; 40];
            for off in 0..=1usize {
                forged.fill(0);
                std::ptr::copy_nonoverlapping(
                    sink.cast::<u8>(),
                    forged.as_mut_ptr().add(off),
                    RECORDER_HEADER_BYTES,
                );
                let fs = forged.as_mut_ptr().add(off).cast::<c_void>();
                let fr = forged
                    .as_mut_ptr()
                    .add(off + size_of::<usize>())
                    .cast::<c_void>();
                assert_eq!(rec_sink_add_ref(fs), 0);
                assert_eq!(rec_sink_release(fs), 0);
                assert_eq!(rec_sink_noop_0(fs), E_INVALIDARG);
                assert_eq!(rec_iface_add_ref(fr), 0);
                assert_eq!(rec_iface_release(fr), 0);
                assert_eq!(rec_iface_get_results(fr, &mut cnt, &mut arr), E_INVALIDARG);
            }

            // 3. Overlapping outputs rejected without corrupting inputs or live header.
            let mut iid_ov = iid_sink;
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    folder_a.as_ptr(),
                    RECORDER_FLAG_COPY,
                    iid_ov.as_ptr(),
                    iid_ov.as_mut_ptr().add(4).cast(),
                ),
                E_INVALIDARG
            );
            assert_eq!(iid_ov, iid_sink);

            let mut pidl_ov = folder_a.clone();
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    pidl_ov.as_ptr(),
                    RECORDER_FLAG_COPY,
                    iid_sink.as_ptr(),
                    pidl_ov.as_mut_ptr().cast(),
                ),
                E_INVALIDARG
            );
            assert_eq!(pidl_ov, folder_a);

            let mut res_ov = [0u8; 12];
            assert_eq!(
                rec_iface_get_results(
                    rec,
                    res_ov.as_mut_ptr().cast(),
                    res_ov.as_mut_ptr().add(2).cast(),
                ),
                E_INVALIDARG
            );
            assert_eq!(rec_iface_get_results(rec, sink.cast(), &mut arr), E_INVALIDARG);
            assert_eq!(rec_iface_get_results(rec, &mut cnt, rec.cast()), E_INVALIDARG);

            // 4. Private PIDL ownership: aliased `pidl_child == pidl_parent` never double-frees
            //    and yields a clean private copy in GetResults.
            let item_alias = make_mock_item(folder_a.clone(), Vec::new(), S_OK, S_OK);
            ComObj::inner(item_alias)
                .alias_child_to_parent
                .store(true, Ordering::SeqCst);
            assert_eq!(
                rec_sink_post_copy_item(sink, 0, null_mut(), null_mut(), null(), S_OK, item_alias.cast()),
                S_OK
            );
            assert_eq!(com_release(item_alias), 0);

            // Record a second normal item for IMallocSpy OOM + revalidation rollback testing.
            let item_two = make_mock_item(folder_a.clone(), child_2.clone(), S_OK, S_OK);
            assert_eq!(
                rec_sink_post_copy_item(sink, 0, null_mut(), null_mut(), null(), S_OK, item_two.cast()),
                S_OK
            );
            assert_eq!(com_release(item_two), 0);

            // 5. IMallocSpy OOM rollback + post-alloc output revalidation rollback (zero leaks).
            let spy = make_test_malloc_spy();
            assert_eq!(CoRegisterMallocSpy(spy.cast()), S_OK);

            // Fail on the 2nd CoTaskMemAlloc (1st child PIDL) inside GetResults -> E_OUTOFMEMORY + rollback.
            ComObj::inner(spy).alloc_seq.store(0, Ordering::SeqCst);
            ComObj::inner(spy).fail_on_seq.store(2, Ordering::SeqCst);
            cnt = 55;
            arr = 1usize as *mut *mut u8;
            assert_eq!(rec_iface_get_results(rec, &mut cnt, &mut arr), E_OUTOFMEMORY);
            assert_eq!(cnt, 55);

            // Protect `pppidl` page to PAGE_READONLY during 3rd alloc (2nd child PIDL) -> E_POINTER + rollback.
            let page = VirtualAlloc(null_mut(), TEST_PAGE_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            ComObj::inner(spy).alloc_seq.store(0, Ordering::SeqCst);
            ComObj::inner(spy).fail_on_seq.store(0, Ordering::SeqCst);
            ComObj::inner(spy).protect_on_seq.store(3, Ordering::SeqCst);
            ComObj::inner(spy)
                .protect_page
                .store(page as usize, Ordering::SeqCst);
            assert_eq!(rec_iface_get_results(rec, &mut cnt, page.cast()), E_POINTER);

            // Restore page to RW and verify rolled-back items are still intact and cleanly freed.
            let mut old = 0u32;
            assert_eq!(VirtualProtect(page, TEST_PAGE_SIZE, PAGE_READWRITE, &mut old), TRUE);
            ComObj::inner(spy).protect_on_seq.store(0, Ordering::SeqCst);
            assert_eq!(rec_iface_get_results(rec, &mut cnt, page.cast()), S_OK);
            let out_arr = (page as *const *mut *mut u8).read_unaligned();
            assert_eq!(cnt, 2);
            assert!(!out_arr.is_null());
            let r0 = out_arr.add(0).read_unaligned();
            let r1 = out_arr.add(1).read_unaligned();
            assert_eq!(copy_pidl_checked(r0).unwrap(), folder_a);
            assert_eq!(copy_pidl_checked(r1).unwrap(), child_2);
            CoTaskMemFree(r0.cast());
            CoTaskMemFree(r1.cast());
            CoTaskMemFree(out_arr.cast());
            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);
            // CoRevokeMallocSpy returning S_OK proves zero leaked CoTaskMem blocks across rollbacks.
            assert_eq!(CoRevokeMallocSpy(), S_OK);
            assert_eq!(com_release(spy), 0);

            // 6. Malformed child PIDL on matching parent latches E_INVALIDARG.
            let bad_child = vec![1u8, 0u8, 0u8, 0u8];
            let item_bad_child = make_mock_item(folder_a.clone(), bad_child, S_OK, S_OK);
            assert_eq!(
                rec_sink_post_copy_item(
                    sink,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    S_OK,
                    item_bad_child.cast(),
                ),
                S_OK
            );
            assert_eq!(com_release(item_bad_child), 0);
            assert_eq!(rec_iface_get_results(rec, &mut cnt, &mut arr), E_INVALIDARG);

            assert_eq!(rec_iface_release(rec), 1);
            assert_eq!(rec_sink_release(sink), 0);

            // 7. Non-executable psi_item vtable slot latches E_POINTER without jumping.
            let mut sink_cb: *mut c_void = null_mut();
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    folder_a.as_ptr(),
                    RECORDER_FLAG_COPY,
                    iid_sink.as_ptr(),
                    &mut sink_cb,
                ),
                S_OK
            );
            let mut rec_cb: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sink_cb, &IID_IFILE_OPERATION_RECORDER, &mut rec_cb), S_OK);
            let mut bad_fn = 0xCAFE_BABEusize;
            let bad_vtbl = [(&raw mut bad_fn) as usize; 5];
            let mut bad_item = bad_vtbl.as_ptr();
            assert_eq!(
                rec_sink_post_copy_item(
                    sink_cb,
                    0,
                    null_mut(),
                    null_mut(),
                    null(),
                    S_OK,
                    (&raw mut bad_item).cast(),
                ),
                S_OK
            );
            assert_eq!(rec_iface_get_results(rec_cb, &mut cnt, &mut arr), E_POINTER);
            assert_eq!(rec_iface_release(rec_cb), 1);
            assert_eq!(rec_sink_release(sink_cb), 0);

            // 8. Per-recorder byte budget (`MAX_RECORDER_PIDL_BYTES`) latches E_OUTOFMEMORY
            //    and refunds `TOTAL_RECORDER_PIDL_BYTES` cleanly on final Release.
            let bytes_before = TOTAL_RECORDER_PIDL_BYTES.load(Ordering::Acquire);
            let mut sink_b: *mut c_void = null_mut();
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    folder_a.as_ptr(),
                    RECORDER_FLAG_COPY,
                    iid_sink.as_ptr(),
                    &mut sink_b,
                ),
                S_OK
            );
            let mut rec_b: *mut c_void = null_mut();
            assert_eq!(com_call_qi(sink_b, &IID_IFILE_OPERATION_RECORDER, &mut rec_b), S_OK);
            let big_child = make_large_pidl(60_000, 0x5A);
            let big_item = make_mock_item(folder_a.clone(), big_child, S_OK, S_OK);
            let needed = (MAX_RECORDER_PIDL_BYTES / 60_000) + 2;
            for _ in 0..needed {
                assert_eq!(
                    rec_sink_post_copy_item(
                        sink_b,
                        0,
                        null_mut(),
                        null_mut(),
                        null(),
                        S_OK,
                        big_item.cast(),
                    ),
                    S_OK
                );
            }
            assert_eq!(rec_iface_get_results(rec_b, &mut cnt, &mut arr), E_OUTOFMEMORY);
            assert_eq!(com_release(big_item), 0);
            assert_eq!(rec_iface_release(rec_b), 1);
            assert_eq!(rec_sink_release(sink_b), 0);
            assert_eq!(TOTAL_RECORDER_PIDL_BYTES.load(Ordering::Acquire), bytes_before);

            // 9. Bounded live recorder count (`MAX_LIVE_RECORDERS`).
            let existing = LIVE_RECORDERS.lock().unwrap().len();
            let mut live_recs = Vec::with_capacity(MAX_LIVE_RECORDERS - existing);
            for _ in existing..MAX_LIVE_RECORDERS {
                let mut p: *mut c_void = null_mut();
                assert_eq!(
                    CFileOperationRecorder_CreateInstance(
                        child_1.as_ptr(),
                        RECORDER_FLAG_COPY,
                        iid_sink.as_ptr(),
                        &mut p,
                    ),
                    S_OK
                );
                live_recs.push(p);
            }
            let mut extra: *mut c_void = 1usize as *mut c_void;
            assert_eq!(
                CFileOperationRecorder_CreateInstance(
                    child_1.as_ptr(),
                    RECORDER_FLAG_COPY,
                    iid_sink.as_ptr(),
                    &mut extra,
                ),
                E_OUTOFMEMORY
            );
            assert!(extra.is_null());
            for p in live_recs {
                assert_eq!(rec_sink_release(p), 0);
            }
            assert_eq!(TOTAL_RECORDER_PIDL_BYTES.load(Ordering::Acquire), bytes_before);
        }
    }
}
