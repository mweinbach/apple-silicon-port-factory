//! Restricted genuine implementation of ordinal-only `windows.storage.dll` `#928`
//! (`SHCreateTransferFallback`), replacing the Wine 12 stub row in
//! `db/wine12_exports.tsv`:
//!
//! - `#928`: `HRESULT WINAPI SHCreateTransferFallback(IShellItem *psi, REFIID riid, void **ppv)`
//!   - Wine 12 `windows.storage.spec` line 71: `928 stub @`.
//!   - Retail Win11 24H2 x64 `windows.storage.dll` (`10.0.26100.863`, `storage1.map`):
//!     ordinal-only `#928` (no export name), RVA `0x59ee30..0x59eeb3`.
//!   - Verified zero ordinal conflicts across `windows.storage.dll`, `shell32.spec`,
//!     and `db/wine12_exports.tsv`.
//!
//! # Verified retail Win64 ABI and COM layout (`CTransferFallback`)
//! - `CTransferFallback` exposes a private two-slot COM header (`PrivateComTable<_, 2>`):
//!   - Offset `+0x00`: `ITransferSource` (`00adb003-bde9-45c6-8e29-d09f9353e108`,
//!     retail vtable `0x65be28`, 16 COM slots `0..=15`) and canonical controlling `IUnknown`.
//!   - Offset `+0x08`: `ITransferDestination` (`48addd32-3ca5-4124-abe3-b5a72531b207`,
//!     retail vtable `0x65beb0`, 6 COM slots `0..=5`), adjusting `this` by `-8` for `IUnknown`.
//!   - Retail `QueryInterface` (`0x32c874`) supports strictly `IID_IUnknown` (`+0`),
//!     `IID_ITransferSource` (`+0`), and `IID_ITransferDestination` (`+8`), returning
//!     `E_NOINTERFACE` for all other IIDs.
//!   - Holds a single immutable `IShellItem *` reference (`AddRef`'d at creation,
//!     `Release`'d when the final reference drops).
//!
//! # Genuine `RemoveItem` (`0x59e690`) and explicit unsupported-operation policy
//! - `ITransferSource::RemoveItem(IShellItem *psiSource, TRANSFER_SOURCE_FLAGS dwFlags)`
//!   follows retail `0x59e690`:
//!   1. `m_psiFolder->BindToHandler(NULL, &BHID_Storage, &IID_IStorage, &pstg)`
//!      (`IShellItem` slot `3`, `+0x18`; `BHID_Storage` = `3981e227-f559-11d3-8e3a-00c04f6837d5`,
//!      `IID_IStorage` = `0000000b-0000-0000-c000-000000000046`).
//!   2. `psiSource->GetDisplayName(SIGDN_PARENTRELATIVEPARSING /* 0x80018001 */, &pszName)`
//!      (`IShellItem` slot `5`, `+0x28`), bounded UTF-16 snapshot + `CoTaskMemFree`.
//!   3. `pstg->DestroyElement(pszName)` (`IStorage` slot `12`, `+0x60`).
//!   4. On success, `pstg->Commit(0)` (`IStorage` slot `9`, `+0x48`).
//!   5. Releases `pstg` and frees `pszName` on all paths.
//! - Unsupported operations on `ITransferSource` (`Advise`, `Unadvise`, `SetProperties`,
//!   `OpenItem`, `MoveItem`, `RecycleItem`, `RenameItem`, `LinkItem`,
//!   `ApplyPropertiesToItem`, `GetDefaultDestinationName`, `EnterFolder`, `LeaveFolder`)
//!   and `ITransferDestination` (`Advise`, `Unadvise`, `CreateItem`) zero validated
//!   output parameters and return `E_NOTIMPL` — zero fake success no-ops.
//!   (`RenameItem` is intentionally excluded in this restricted build because our
//!   `shell32::SHCreateItemFromRelativeName` resolves filesystem parsing names via
//!   direct `com_call_slot` rather than `IShellFolder::ParseDisplayName`, which cannot
//!   safely reconstruct non-filesystem structured storage `IShellItem`s or enforce
//!   per-invocation `combase::interface::method` validation.)
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::private::PrivateComTable;
use crate::com::{guid, register_vtable_once, write_null_out, Guid, IID_IUnknown};
use crate::misc::combase::interface::method as checked_com_method;
use crate::misc::ole32::CoTaskMemFree;
use crate::misc::shell32::{accessible, checked_units};
use crate::types::{
    err, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, LPCWSTR,
    LPVOID, LPWSTR, S_OK,
};
use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, OnceLock};

/// `IID_ITransferSource` (`windows.storage.dll` `0x1806bbcf8`).
const IID_ITRANSFER_SOURCE: Guid = guid("00adb003-bde9-45c6-8e29-d09f9353e108");
/// `IID_ITransferDestination` (`windows.storage.dll` `0x1806bbce8`).
const IID_ITRANSFER_DESTINATION: Guid = guid("48addd32-3ca5-4124-abe3-b5a72531b207");
/// `BHID_Storage` (`windows.storage.dll` `0x1806b9348`).
const BHID_STORAGE: Guid = guid("3981e227-f559-11d3-8e3a-00c04f6837d5");
/// `IID_IStorage` (`windows.storage.dll` `0x1806b9d30`).
const IID_ISTORAGE: Guid = guid("0000000b-0000-0000-c000-000000000046");

/// `SIGDN_PARENTRELATIVEPARSING` (`0x80018001`, verified at `0x18059e722`).
const SIGDN_PARENTRELATIVEPARSING: u32 = 0x8001_8001;
/// `HRESULT_FROM_WIN32(ERROR_FILENAME_EXCED_RANGE)` (`0x800700CE`).
const HRESULT_FILENAME_EXCED_RANGE: HRESULT = 0x8007_00CEu32 as i32;

// Verified COM vtable slot indices (`0x18059e690`, `coml2.rs`).
const SLOT_IUNKNOWN_ADDREF: usize = 1; // +0x08
const SLOT_IUNKNOWN_RELEASE: usize = 2; // +0x10
const SLOT_SI_BIND_TO_HANDLER: usize = 3; // +0x18
const SLOT_SI_GET_DISPLAY_NAME: usize = 5; // +0x28
const SLOT_ISTORAGE_COMMIT: usize = 9; // +0x48
const SLOT_ISTORAGE_DESTROY_ELEMENT: usize = 12; // +0x60

const MAX_LIVE_OBJECTS: usize = 4096;
const MAX_ELEMENT_NAME_UNITS: usize = 4096;
const MAX_CALLBACK_DEPTH: u32 = 16;
const MAX_RELEASE_DEPTH: u32 = MAX_CALLBACK_DEPTH + 4;

// ---------------------------------------------------------------------------
// Recursion guard, owned COM pointers, and checked memory helpers
// ---------------------------------------------------------------------------

thread_local! {
    static CALLBACK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct CallbackDepthGuard;

impl CallbackDepthGuard {
    fn enter_with_limit(limit: u32) -> Option<Self> {
        CALLBACK_DEPTH.with(|c| {
            let cur = c.get();
            if cur >= limit {
                return None;
            }
            c.set(cur + 1);
            Some(Self)
        })
    }

    fn enter() -> Option<Self> {
        Self::enter_with_limit(MAX_CALLBACK_DEPTH)
    }

    fn enter_release() -> Option<Self> {
        Self::enter_with_limit(MAX_RELEASE_DEPTH)
    }
}

impl Drop for CallbackDepthGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

/// Owned guest/native COM interface pointer whose `Release` slot is re-validated
/// via `combase::interface::method` immediately before release, with no locks held.
struct OwnedComPtr {
    raw: usize,
}

impl OwnedComPtr {
    unsafe fn adopt(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        let _ = checked_com_method(ptr, SLOT_IUNKNOWN_RELEASE)?;
        Ok(Self { raw: ptr as usize })
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.raw as *mut c_void
    }
}

impl Drop for OwnedComPtr {
    fn drop(&mut self) {
        let ptr = self.raw as *mut c_void;
        if ptr.is_null() {
            return;
        }
        self.raw = 0;
        let Some(_depth) = CallbackDepthGuard::enter_release() else {
            return;
        };
        unsafe {
            if let Ok(rel_fn) = checked_com_method(ptr, SLOT_IUNKNOWN_RELEASE) {
                let _ = crate::call_guest8(rel_fn, ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

struct CoTaskWideGuard(*mut u16);

impl Drop for CoTaskWideGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(self.0.cast()) };
            self.0 = null_mut();
        }
    }
}

struct TransferFallbackState {
    folder_item: OwnedComPtr,
}

static TRANSFERS: LazyLock<PrivateComTable<TransferFallbackState, 2>> =
    LazyLock::new(|| PrivateComTable::new(MAX_LIVE_OBJECTS));

static SOURCE_VTBL: OnceLock<[usize; 16]> = OnceLock::new();
static DEST_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

#[inline]
fn valid_out<T>(out: *mut T) -> bool {
    accessible(out, 1, true) && !TRANSFERS.overlaps_any(out as usize, size_of::<T>())
}

#[inline]
fn overlaps<T, U>(a: *const T, b: *const U) -> bool {
    let a_addr = a as usize;
    let b_addr = b as usize;
    a_addr != 0
        && b_addr != 0
        && a_addr < b_addr.saturating_add(size_of::<U>())
        && b_addr < a_addr.saturating_add(size_of::<T>())
}

#[inline]
fn overlaps_com_header(start: usize, len: usize, object: *const c_void) -> bool {
    let addr = object as usize;
    addr != 0
        && len != 0
        && start < addr.saturating_add(size_of::<usize>())
        && addr < start.saturating_add(len)
}

#[inline]
unsafe fn read_guid_checked(ptr: *const Guid) -> Result<Guid, HRESULT> {
    if ptr.is_null() || !accessible(ptr, 1, false) {
        return Err(E_POINTER);
    }
    Ok(ptr.read_unaligned())
}

#[inline]
unsafe fn prepare_out_ptr(out: *mut LPVOID) -> Result<(), HRESULT> {
    if out.is_null() || !valid_out(out) {
        return Err(E_POINTER);
    }
    write_null_out(out);
    Ok(())
}

#[inline]
unsafe fn prepare_out_ptr_disjoint(out: *mut LPVOID, inputs: &[*const c_void]) -> Result<(), HRESULT> {
    if out.is_null()
        || !valid_out(out)
        || inputs
            .iter()
            .any(|&inp| overlaps_com_header(out as usize, size_of::<LPVOID>(), inp))
    {
        return Err(E_POINTER);
    }
    write_null_out(out);
    Ok(())
}

#[inline]
unsafe fn invoke_com_hr(obj: *mut c_void, slot: usize, args: &[u64]) -> Result<HRESULT, HRESULT> {
    let target = checked_com_method(obj, slot)?;
    let arg = |idx: usize| args.get(idx).copied().unwrap_or(0);
    let ret = crate::call_guest8(
        target,
        obj as u64,
        arg(0),
        arg(1),
        arg(2),
        arg(3),
        arg(4),
        arg(5),
        arg(6),
    );
    Ok(ret as u32 as HRESULT)
}

fn source_vtable() -> *const usize {
    register_vtable_once(&SOURCE_VTBL, || {
        [
            source_qi as *const () as usize,
            source_add_ref as *const () as usize,
            source_release as *const () as usize,
            source_advise as *const () as usize,
            source_unadvise as *const () as usize,
            source_set_properties as *const () as usize,
            source_open_item as *const () as usize,
            source_move_item as *const () as usize,
            source_recycle_item as *const () as usize,
            source_remove_item as *const () as usize,
            source_rename_item as *const () as usize,
            source_link_item as *const () as usize,
            source_apply_properties_to_item as *const () as usize,
            source_get_default_destination_name as *const () as usize,
            source_enter_folder as *const () as usize,
            source_leave_folder as *const () as usize,
        ]
    })
}

fn dest_vtable() -> *const usize {
    register_vtable_once(&DEST_VTBL, || {
        [
            dest_qi as *const () as usize,
            dest_add_ref as *const () as usize,
            dest_release as *const () as usize,
            dest_advise as *const () as usize,
            dest_unadvise as *const () as usize,
            dest_create_item as *const () as usize,
        ]
    })
}

#[inline]
unsafe fn obj_from_source(this: LPVOID) -> Option<LPVOID> {
    TRANSFERS.pin(this).map(|_| this)
}

#[inline]
unsafe fn obj_from_dest(this: LPVOID) -> Option<LPVOID> {
    obj_from_source((this as usize).checked_sub(size_of::<usize>())? as LPVOID)
}

unsafe fn qi_obj(obj: LPVOID, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    // Snapshot `riid` before zeroing `*ppv` so `riid == ppv` aliasing works cleanly.
    let requested = read_guid_checked(riid);
    if let Err(hr) = prepare_out_ptr(ppv) {
        return hr;
    }
    let iid = match requested {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let iface = if iid == IID_IUnknown || iid == IID_ITRANSFER_SOURCE {
        obj
    } else if iid == IID_ITRANSFER_DESTINATION {
        obj.byte_add(size_of::<usize>())
    } else {
        return E_NOINTERFACE;
    };
    if TRANSFERS.add_ref(obj) == 0 {
        return E_POINTER;
    }
    ppv.write_unaligned(iface);
    S_OK
}

// ---------------------------------------------------------------------------
// ITransferSource vtable methods (offset +0x00, 16 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn source_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    let Some(obj) = obj_from_source(this) else {
        let _ = prepare_out_ptr(ppv);
        return E_POINTER;
    };
    qi_obj(obj, riid, ppv)
}

unsafe extern "win64" fn source_add_ref(this: *mut c_void) -> u32 {
    let Some(obj) = obj_from_source(this) else {
        return 0;
    };
    TRANSFERS.add_ref(obj)
}

unsafe extern "win64" fn source_release(this: *mut c_void) -> u32 {
    let Some(obj) = obj_from_source(this) else {
        return 0;
    };
    let (refs, dropped_state) = TRANSFERS.release(obj);
    drop(dropped_state);
    refs
}

unsafe extern "win64" fn source_advise(
    this: *mut c_void,
    psink: *mut c_void,
    pdw_cookie: *mut DWORD,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    if pdw_cookie.is_null()
        || !valid_out(pdw_cookie)
        || overlaps_com_header(pdw_cookie as usize, size_of::<DWORD>(), psink)
    {
        return E_POINTER;
    }
    pdw_cookie.write_unaligned(0);
    E_NOTIMPL
}

unsafe extern "win64" fn source_unadvise(this: *mut c_void, _dw_cookie: DWORD) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn source_set_properties(
    this: *mut c_void,
    _pproparray: *mut c_void,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn source_open_item(
    this: *mut c_void,
    psi: *mut c_void,
    _flags: DWORD,
    _riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    if let Err(hr) = prepare_out_ptr_disjoint(ppv, &[psi]) {
        return hr;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn source_move_item(
    this: *mut c_void,
    psi: *mut c_void,
    psi_parent_dst: *mut c_void,
    _psz_name_dst: LPCWSTR,
    _flags: DWORD,
    ppsi_new: *mut LPVOID,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    if let Err(hr) = prepare_out_ptr_disjoint(ppsi_new, &[psi, psi_parent_dst]) {
        return hr;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn source_recycle_item(
    this: *mut c_void,
    psi_source: *mut c_void,
    psi_parent_dest: *mut c_void,
    _flags: DWORD,
    ppsi_new_dest: *mut LPVOID,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    if let Err(hr) = prepare_out_ptr_disjoint(ppsi_new_dest, &[psi_source, psi_parent_dest]) {
        return hr;
    }
    E_NOTIMPL
}

/// `CTransferFallback::RemoveItem` (`windows.storage.dll` RVA `0x59e690`):
/// 1. `m_psiFolder->BindToHandler(NULL, &BHID_Storage, &IID_IStorage, &pstg)`
/// 2. `psiSource->GetDisplayName(SIGDN_PARENTRELATIVEPARSING, &pszName)`
/// 3. `pstg->DestroyElement(pszName)`
/// 4. `pstg->Commit(0)`
unsafe extern "win64" fn source_remove_item(
    this: *mut c_void,
    psi_source: *mut c_void,
    _flags: DWORD,
) -> HRESULT {
    // Pin Arc<TransferFallbackState> and drop the table lock before any guest callback.
    let Some(state) = TRANSFERS.pin(this) else {
        return E_POINTER;
    };
    if psi_source.is_null() {
        return E_POINTER;
    }
    // Fail fast on a corrupt/tampered `psi_source` before invoking `folder->BindToHandler`.
    if let Err(hr) = checked_com_method(psi_source, SLOT_SI_GET_DISPLAY_NAME) {
        return hr;
    }
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };

    let folder_psi = state.folder_item.as_ptr();
    let bhid = BHID_STORAGE;
    let iid_stg = IID_ISTORAGE;
    let mut stg_raw: *mut c_void = null_mut();
    let hr_bind = match invoke_com_hr(
        folder_psi,
        SLOT_SI_BIND_TO_HANDLER,
        &[
            0,
            &bhid as *const Guid as u64,
            &iid_stg as *const Guid as u64,
            &mut stg_raw as *mut *mut c_void as u64,
        ],
    ) {
        Ok(hr) => hr,
        Err(hr) => return hr,
    };
    if hr_bind < 0 {
        return hr_bind;
    }
    let stg = match OwnedComPtr::adopt(stg_raw) {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };

    let mut name_raw: *mut u16 = null_mut();
    let hr_name = match invoke_com_hr(
        psi_source,
        SLOT_SI_GET_DISPLAY_NAME,
        &[
            SIGDN_PARENTRELATIVEPARSING as u64,
            &mut name_raw as *mut *mut u16 as u64,
        ],
    ) {
        Ok(hr) => hr,
        Err(hr) => return hr,
    };
    if hr_name < 0 {
        return hr_name;
    }
    let Some(bytes) = crate::misc::combase::malloc::extent(name_raw.cast()) else {
        return E_POINTER;
    };
    if [folder_psi, psi_source, stg_raw, this].iter().any(|&p|
        overlaps_com_header(name_raw as usize, bytes, p))
    {
        return E_POINTER;
    }
    let _name_guard = CoTaskWideGuard(name_raw);

    let bound = (bytes / 2).min(MAX_ELEMENT_NAME_UNITS);
    let units = match checked_units::<u16>(name_raw, bound) {
        Ok(u) => u,
        Err(code) => {
            return if code == err::ERROR_INVALID_PARAMETER {
                E_INVALIDARG
            } else {
                E_POINTER
            };
        }
    };
    if units.len() == MAX_ELEMENT_NAME_UNITS {
        return HRESULT_FILENAME_EXCED_RANGE;
    }
    if units.len() >= bound {
        return E_POINTER;
    }
    let mut elem_name = Vec::with_capacity(units.len() + 1);
    elem_name.extend_from_slice(&units);
    elem_name.push(0);

    let hr_destroy = match invoke_com_hr(
        stg.as_ptr(),
        SLOT_ISTORAGE_DESTROY_ELEMENT,
        &[elem_name.as_ptr() as u64],
    ) {
        Ok(hr) => hr,
        Err(hr) => return hr,
    };
    if hr_destroy < 0 {
        return hr_destroy;
    }

    match invoke_com_hr(stg.as_ptr(), SLOT_ISTORAGE_COMMIT, &[0]) {
        Ok(hr) => hr,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn source_rename_item(
    this: *mut c_void,
    psi_source: *mut c_void,
    _psz_new_name: LPCWSTR,
    _flags: DWORD,
    ppsi_new_dest: *mut LPVOID,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    if let Err(hr) = prepare_out_ptr_disjoint(ppsi_new_dest, &[psi_source]) {
        return hr;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn source_link_item(
    this: *mut c_void,
    psi_source: *mut c_void,
    psi_parent_dest: *mut c_void,
    _psz_new_name: LPCWSTR,
    _flags: DWORD,
    ppsi_new_dest: *mut LPVOID,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    if let Err(hr) = prepare_out_ptr_disjoint(ppsi_new_dest, &[psi_source, psi_parent_dest]) {
        return hr;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn source_apply_properties_to_item(
    this: *mut c_void,
    psi_source: *mut c_void,
    ppsi_new: *mut LPVOID,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    if let Err(hr) = prepare_out_ptr_disjoint(ppsi_new, &[psi_source]) {
        return hr;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn source_get_default_destination_name(
    this: *mut c_void,
    psi_source: *mut c_void,
    psi_parent_dest: *mut c_void,
    ppsz_destination_name: *mut LPWSTR,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    if let Err(hr) = prepare_out_ptr_disjoint(
        ppsz_destination_name.cast::<LPVOID>(),
        &[psi_source, psi_parent_dest],
    ) {
        return hr;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn source_enter_folder(
    this: *mut c_void,
    _psi_child_folder: *mut c_void,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn source_leave_folder(
    this: *mut c_void,
    _psi_child_folder: *mut c_void,
) -> HRESULT {
    if obj_from_source(this).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// ITransferDestination vtable methods (offset +0x08, 6 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn dest_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    let Some(obj) = obj_from_dest(this) else {
        let _ = prepare_out_ptr(ppv);
        return E_POINTER;
    };
    qi_obj(obj, riid, ppv)
}

unsafe extern "win64" fn dest_add_ref(this: *mut c_void) -> u32 {
    let Some(obj) = obj_from_dest(this) else {
        return 0;
    };
    TRANSFERS.add_ref(obj)
}

unsafe extern "win64" fn dest_release(this: *mut c_void) -> u32 {
    let Some(obj) = obj_from_dest(this) else {
        return 0;
    };
    let (refs, dropped_state) = TRANSFERS.release(obj);
    drop(dropped_state);
    refs
}

unsafe extern "win64" fn dest_advise(
    this: *mut c_void,
    psink: *mut c_void,
    pdw_cookie: *mut DWORD,
) -> HRESULT {
    if obj_from_dest(this).is_none() {
        return E_POINTER;
    }
    if pdw_cookie.is_null()
        || !valid_out(pdw_cookie)
        || overlaps_com_header(pdw_cookie as usize, size_of::<DWORD>(), psink)
    {
        return E_POINTER;
    }
    pdw_cookie.write_unaligned(0);
    E_NOTIMPL
}

unsafe extern "win64" fn dest_unadvise(this: *mut c_void, _dw_cookie: DWORD) -> HRESULT {
    if obj_from_dest(this).is_none() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn dest_create_item(
    this: *mut c_void,
    _psz_name: LPCWSTR,
    _dw_attributes: DWORD,
    _ull_size: u64,
    _flags: DWORD,
    _riid_item: *const Guid,
    ppv_item: *mut LPVOID,
    _riid_resources: *const Guid,
    ppv_resources: *mut LPVOID,
) -> HRESULT {
    if obj_from_dest(this).is_none() {
        return E_POINTER;
    }
    let item_ok = !ppv_item.is_null() && valid_out(ppv_item);
    let res_ok = !ppv_resources.is_null() && valid_out(ppv_resources);
    if !item_ok || !res_ok || overlaps(ppv_item, ppv_resources) {
        if item_ok && !overlaps(ppv_item, ppv_resources) {
            write_null_out(ppv_item);
        }
        if res_ok && !overlaps(ppv_item, ppv_resources) {
            write_null_out(ppv_resources);
        }
        return E_POINTER;
    }
    write_null_out(ppv_item);
    write_null_out(ppv_resources);
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// Export: windows.storage.dll #928 (SHCreateTransferFallback, ordinal-only)
// ---------------------------------------------------------------------------

/// `windows.storage.dll` `#928` (`SHCreateTransferFallback`, RVA `0x59ee30`).
///
/// `HRESULT WINAPI SHCreateTransferFallback(IShellItem *psi, REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn sh_create_transfer_fallback(
    psi: *mut c_void,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    // Snapshot `riid` before zeroing `*ppv` to handle `riid`/`ppv` aliasing safely.
    let requested = read_guid_checked(riid);
    if let Err(hr) = prepare_out_ptr_disjoint(ppv, &[psi]) {
        return hr;
    }
    let iid = match requested {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    if psi.is_null() {
        return E_INVALIDARG;
    }
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };

    let add_ref_fn = match checked_com_method(psi, SLOT_IUNKNOWN_ADDREF) {
        Ok(fn_ptr) => fn_ptr,
        Err(hr) => return hr,
    };
    if let Err(hr) = checked_com_method(psi, SLOT_IUNKNOWN_RELEASE) {
        return hr;
    }
    if iid != IID_IUnknown && iid != IID_ITRANSFER_SOURCE && iid != IID_ITRANSFER_DESTINATION {
        return E_NOINTERFACE;
    }

    // Hold no internal locks across guest `IShellItem::AddRef`.
    if crate::call_guest8(add_ref_fn, psi as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
        return E_POINTER;
    }
    let folder_item = OwnedComPtr { raw: psi as usize };

    // Re-validate `ppv` after guest `AddRef` in case the callback altered protection.
    if !valid_out(ppv) || overlaps_com_header(ppv as usize, size_of::<LPVOID>(), psi) {
        return E_POINTER;
    }

    let state = Arc::new(TransferFallbackState { folder_item });
    let obj = match TRANSFERS.alloc_interfaces([source_vtable(), dest_vtable()], state) {
        Ok(raw) => raw,
        Err(hr) => return hr,
    };
    let hr = qi_obj(obj, &iid, ppv);
    let (_, dropped_state) = TRANSFERS.release(obj);
    drop(dropped_state);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_qi, com_call_release, com_call_slot, IID_IStream};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::coml2::{CreateILockBytesOnHGlobal, StgCreateDocfileOnILockBytes};
    use crate::misc::ole32::CoTaskMemAlloc;
    use crate::strings::to_wide_z;
    use crate::types::TRUE;
    use std::ptr::{copy_nonoverlapping, null_mut};
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

    const STGM_CREATE_RW_EXCL: u32 = 0x0000_1012;
    const STGM_RW_EXCL: u32 = 0x0000_0012;
    const STG_E_FILENOTFOUND: HRESULT = 0x8003_0002u32 as i32;
    const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;
    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

    static NON_EXEC_SENTINEL: AtomicU32 = AtomicU32::new(0xDEAD_BEEF);

    // --- Mock IShellItem (6 slots: QI, AddRef, Release, BindToHandler, GetParent, GetDisplayName) ---

    #[repr(C)]
    struct MockShellItem {
        vtbl: *const usize,
        refs: AtomicU32,
        storage: *mut c_void,
        bind_hr: HRESULT,
        bind_calls: AtomicU32,
        last_bhid: Guid,
        last_riid: Guid,
        display_name: Option<String>,
        display_raw_override: *mut u16,
        display_hr: HRESULT,
        display_calls: AtomicU32,
        last_sigdn: AtomicU32,
        unprotect_on_addref: *mut c_void,
        reentrant_release_on_bind: *mut c_void,
        reentrant_remove_target: *mut c_void,
        reentrant_remove_source: *mut c_void,
        reentrant_remove_last_hr: AtomicI32,
    }

    static MOCK_SI_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

    fn mock_si_vtable() -> *const usize {
        register_vtable_once(&MOCK_SI_VTBL, || {
            [
                mock_si_qi as *const () as usize,
                mock_si_add_ref as *const () as usize,
                mock_si_release as *const () as usize,
                mock_si_bind_to_handler as *const () as usize,
                mock_si_get_parent as *const () as usize,
                mock_si_get_display_name as *const () as usize,
            ]
        })
    }

    impl MockShellItem {
        fn new_folder(storage: *mut c_void) -> Box<Self> {
            Box::new(Self {
                vtbl: mock_si_vtable(),
                refs: AtomicU32::new(1),
                storage,
                bind_hr: S_OK,
                bind_calls: AtomicU32::new(0),
                last_bhid: Guid::ZERO,
                last_riid: Guid::ZERO,
                display_name: None,
                display_raw_override: null_mut(),
                display_hr: E_NOTIMPL,
                display_calls: AtomicU32::new(0),
                last_sigdn: AtomicU32::new(0),
                unprotect_on_addref: null_mut(),
                reentrant_release_on_bind: null_mut(),
                reentrant_remove_target: null_mut(),
                reentrant_remove_source: null_mut(),
                reentrant_remove_last_hr: AtomicI32::new(S_OK),
            })
        }

        fn new_child(name: &str) -> Box<Self> {
            let mut b = Self::new_folder(null_mut());
            b.display_name = Some(name.to_owned());
            b.display_hr = S_OK;
            b
        }
    }

    unsafe extern "win64" fn mock_si_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut LPVOID,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if riid.is_null() {
            return E_POINTER;
        }
        if riid.read_unaligned() == IID_IUnknown {
            mock_si_add_ref(this);
            ppv.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_si_add_ref(this: *mut c_void) -> u32 {
        let me = &*(this as *const MockShellItem);
        if !me.unprotect_on_addref.is_null() {
            let mut old: DWORD = 0;
            let _ = VirtualProtect(me.unprotect_on_addref, 4096, PAGE_NOACCESS, &mut old);
        }
        me.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_si_release(this: *mut c_void) -> u32 {
        let me = &*(this as *const MockShellItem);
        me.refs.fetch_sub(1, Ordering::Relaxed).saturating_sub(1)
    }

    unsafe extern "win64" fn mock_si_bind_to_handler(
        this: *mut c_void,
        _pbc: *mut c_void,
        bhid: *const Guid,
        riid: *const Guid,
        ppv: *mut LPVOID,
    ) -> HRESULT {
        let me = &mut *(this as *mut MockShellItem);
        me.bind_calls.fetch_add(1, Ordering::Relaxed);
        if !bhid.is_null() {
            me.last_bhid = bhid.read_unaligned();
        }
        if !riid.is_null() {
            me.last_riid = riid.read_unaligned();
        }
        if !ppv.is_null() {
            ppv.write_unaligned(null_mut());
        }
        if !me.reentrant_release_on_bind.is_null() {
            let target = me.reentrant_release_on_bind;
            me.reentrant_release_on_bind = null_mut();
            let _ = com_call_release(target);
        }
        if !me.reentrant_remove_target.is_null() {
            let hr = call_remove_item(me.reentrant_remove_target, me.reentrant_remove_source, 0);
            me.reentrant_remove_last_hr.store(hr, Ordering::Relaxed);
            return hr;
        }
        if me.bind_hr < 0 {
            return me.bind_hr;
        }
        if me.last_bhid != BHID_STORAGE || me.last_riid != IID_ISTORAGE {
            return E_NOINTERFACE;
        }
        if !me.storage.is_null() && !ppv.is_null() {
            let _ = com_call_add_ref(me.storage);
            ppv.write_unaligned(me.storage);
        }
        S_OK
    }

    unsafe extern "win64" fn mock_si_get_parent(_this: *mut c_void, ppv: *mut LPVOID) -> HRESULT {
        if !ppv.is_null() {
            ppv.write_unaligned(null_mut());
        }
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_si_get_display_name(
        this: *mut c_void,
        sigdn: u32,
        ppsz: *mut *mut u16,
    ) -> HRESULT {
        let me = &*(this as *const MockShellItem);
        me.display_calls.fetch_add(1, Ordering::Relaxed);
        me.last_sigdn.store(sigdn, Ordering::Relaxed);
        if !ppsz.is_null() {
            ppsz.write_unaligned(null_mut());
        }
        if me.display_hr < 0 {
            return me.display_hr;
        }
        if !me.display_raw_override.is_null() {
            ppsz.write_unaligned(me.display_raw_override);
            return S_OK;
        }
        let Some(ref s) = me.display_name else {
            return E_FAIL;
        };
        let wide = to_wide_z(s);
        let bytes = wide.len() * size_of::<u16>();
        let buf = CoTaskMemAlloc(bytes) as *mut u16;
        if buf.is_null() {
            return E_FAIL;
        }
        copy_nonoverlapping(wide.as_ptr(), buf, wide.len());
        ppsz.write_unaligned(buf);
        S_OK
    }

    // --- Mock IStorage (18 slots) for tampering/error-propagation unit tests ---

    #[repr(C)]
    struct MockStorage {
        vtbl: *const usize,
        tampered_vtbl: [usize; 18],
        refs: AtomicU32,
        destroy_calls: AtomicU32,
        commit_calls: AtomicU32,
        last_destroyed: Option<String>,
        last_commit_flags: AtomicU32,
        destroy_hr: HRESULT,
        commit_hr: HRESULT,
        tamper_commit_on_destroy: bool,
    }

    static MOCK_STG_VTBL: OnceLock<[usize; 18]> = OnceLock::new();

    fn mock_stg_vtable() -> *const usize {
        register_vtable_once(&MOCK_STG_VTBL, || {
            [
                mock_stg_qi as *const () as usize,
                mock_stg_add_ref as *const () as usize,
                mock_stg_release as *const () as usize,
                mock_stg_unimpl as *const () as usize, // 3 CreateStream
                mock_stg_unimpl as *const () as usize, // 4 OpenStream
                mock_stg_unimpl as *const () as usize, // 5 CreateStorage
                mock_stg_unimpl as *const () as usize, // 6 OpenStorage
                mock_stg_unimpl as *const () as usize, // 7 CopyTo
                mock_stg_unimpl as *const () as usize, // 8 MoveElementTo
                mock_stg_commit as *const () as usize, // 9 Commit
                mock_stg_unimpl as *const () as usize, // 10 Revert
                mock_stg_unimpl as *const () as usize, // 11 EnumElements
                mock_stg_destroy_element as *const () as usize, // 12 DestroyElement
                mock_stg_unimpl as *const () as usize, // 13 RenameElement
                mock_stg_unimpl as *const () as usize, // 14 SetElementTimes
                mock_stg_unimpl as *const () as usize, // 15 SetClass
                mock_stg_unimpl as *const () as usize, // 16 SetStateBits
                mock_stg_unimpl as *const () as usize, // 17 Stat
            ]
        })
    }

    impl MockStorage {
        fn new() -> Box<Self> {
            let vtbl = mock_stg_vtable();
            let mut tampered = [0usize; 18];
            unsafe { copy_nonoverlapping(vtbl, tampered.as_mut_ptr(), 18) };
            Box::new(Self {
                vtbl,
                tampered_vtbl: tampered,
                refs: AtomicU32::new(1),
                destroy_calls: AtomicU32::new(0),
                commit_calls: AtomicU32::new(0),
                last_destroyed: None,
                last_commit_flags: AtomicU32::new(u32::MAX),
                destroy_hr: S_OK,
                commit_hr: S_OK,
                tamper_commit_on_destroy: false,
            })
        }
    }

    unsafe extern "win64" fn mock_stg_qi(
        this: *mut c_void,
        riid: *const Guid,
        ppv: *mut LPVOID,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if !riid.is_null() && (riid.read_unaligned() == IID_IUnknown || riid.read_unaligned() == IID_ISTORAGE) {
            mock_stg_add_ref(this);
            ppv.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_stg_add_ref(this: *mut c_void) -> u32 {
        let me = &*(this as *const MockStorage);
        me.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn mock_stg_release(this: *mut c_void) -> u32 {
        let me = &*(this as *const MockStorage);
        me.refs.fetch_sub(1, Ordering::Relaxed).saturating_sub(1)
    }

    unsafe extern "win64" fn mock_stg_unimpl(_this: *mut c_void) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_stg_commit(this: *mut c_void, flags: DWORD) -> HRESULT {
        let me = &*(this as *const MockStorage);
        me.commit_calls.fetch_add(1, Ordering::Relaxed);
        me.last_commit_flags.store(flags, Ordering::Relaxed);
        me.commit_hr
    }

    unsafe extern "win64" fn mock_stg_destroy_element(
        this: *mut c_void,
        name: LPCWSTR,
    ) -> HRESULT {
        let me = &mut *(this as *mut MockStorage);
        me.destroy_calls.fetch_add(1, Ordering::Relaxed);
        if let Ok(units) = checked_units::<u16>(name, 256) {
            me.last_destroyed = String::from_utf16(&units).ok();
        }
        if me.tamper_commit_on_destroy {
            me.tampered_vtbl[SLOT_ISTORAGE_COMMIT] =
                &NON_EXEC_SENTINEL as *const AtomicU32 as usize;
            me.vtbl = me.tampered_vtbl.as_ptr();
        }
        me.destroy_hr
    }

    unsafe fn call_remove_item(src: *mut c_void, item: *mut c_void, flags: DWORD) -> HRESULT {
        com_call_slot(src, 9, item as u64, flags as u64, 0)
    }

    #[test]
    fn identity_real_istorage_remove_and_unsupported_ops() {
        unsafe {
            // Create real structured storage via coml2 (ILockBytes + IStorage).
            let mut lock_bytes: *mut c_void = null_mut();
            assert_eq!(CreateILockBytesOnHGlobal(null_mut(), TRUE, &mut lock_bytes), S_OK);
            let mut stg: *mut c_void = null_mut();
            assert_eq!(
                StgCreateDocfileOnILockBytes(lock_bytes, STGM_CREATE_RW_EXCL, 0, &mut stg),
                S_OK
            );
            assert!(!stg.is_null());

            // Create two streams ("Alpha", "Beta") inside the real IStorage.
            let alpha_w = to_wide_z("Alpha");
            let beta_w = to_wide_z("Beta");
            let mut strm_a: *mut c_void = null_mut();
            let mut strm_b: *mut c_void = null_mut();
            let create_stream_fn = checked_com_method(stg, 3).unwrap();
            assert_eq!(
                crate::call_guest8(
                    create_stream_fn,
                    stg as u64,
                    alpha_w.as_ptr() as u64,
                    STGM_CREATE_RW_EXCL as u64,
                    0,
                    0,
                    &mut strm_a as *mut *mut c_void as u64,
                    0,
                    0,
                ) as u32 as HRESULT,
                S_OK
            );
            assert_eq!(
                crate::call_guest8(
                    create_stream_fn,
                    stg as u64,
                    beta_w.as_ptr() as u64,
                    STGM_CREATE_RW_EXCL as u64,
                    0,
                    0,
                    &mut strm_b as *mut *mut c_void as u64,
                    0,
                    0,
                ) as u32 as HRESULT,
                S_OK
            );
            let _ = com_call_release(strm_a);
            let _ = com_call_release(strm_b);

            let mut folder = MockShellItem::new_folder(stg);
            let mut child_a = MockShellItem::new_child("Alpha");
            let folder_ptr = (&mut *folder as *mut MockShellItem).cast::<c_void>();
            let child_a_ptr = (&mut *child_a as *mut MockShellItem).cast::<c_void>();

            // Create via IID_ITransferSource.
            let mut src: *mut c_void = null_mut();
            assert_eq!(
                sh_create_transfer_fallback(folder_ptr, &IID_ITRANSFER_SOURCE, &mut src),
                S_OK
            );
            assert!(!src.is_null());
            assert_eq!(folder.refs.load(Ordering::Relaxed), 2);

            // QI identity across offset 0 (ITransferSource/IUnknown) and offset +8 (ITransferDestination).
            let mut dst: *mut c_void = null_mut();
            assert_eq!(com_call_qi(src, &IID_ITRANSFER_DESTINATION, &mut dst), S_OK);
            assert_eq!(dst as usize, src as usize + size_of::<usize>());

            let mut unk_from_src: *mut c_void = null_mut();
            let mut unk_from_dst: *mut c_void = null_mut();
            assert_eq!(com_call_qi(src, &IID_IUnknown, &mut unk_from_src), S_OK);
            assert_eq!(com_call_qi(dst, &IID_IUnknown, &mut unk_from_dst), S_OK);
            assert_eq!(unk_from_src, src);
            assert_eq!(unk_from_dst, src);

            // Unsupported IID returns E_NOINTERFACE and zeroes out param.
            let mut bad: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(com_call_qi(dst, &IID_IStream, &mut bad), E_NOINTERFACE);
            assert!(bad.is_null());

            // Real RemoveItem destroys "Alpha" inside real IStorage and commits.
            assert_eq!(call_remove_item(src, child_a_ptr, 0), S_OK);
            assert_eq!(folder.bind_calls.load(Ordering::Relaxed), 1);
            assert_eq!(folder.last_bhid, BHID_STORAGE);
            assert_eq!(folder.last_riid, IID_ISTORAGE);
            assert_eq!(child_a.last_sigdn.load(Ordering::Relaxed), SIGDN_PARENTRELATIVEPARSING);

            // Verify "Alpha" is gone and "Beta" still opens.
            let open_stream_fn = checked_com_method(stg, 4).unwrap();
            let mut check_a: *mut c_void = null_mut();
            let mut check_b: *mut c_void = null_mut();
            assert_eq!(
                crate::call_guest8(
                    open_stream_fn,
                    stg as u64,
                    alpha_w.as_ptr() as u64,
                    0,
                    STGM_RW_EXCL as u64,
                    0,
                    &mut check_a as *mut *mut c_void as u64,
                    0,
                    0,
                ) as u32 as HRESULT,
                STG_E_FILENOTFOUND
            );
            assert_eq!(
                crate::call_guest8(
                    open_stream_fn,
                    stg as u64,
                    beta_w.as_ptr() as u64,
                    0,
                    STGM_RW_EXCL as u64,
                    0,
                    &mut check_b as *mut *mut c_void as u64,
                    0,
                    0,
                ) as u32 as HRESULT,
                S_OK
            );
            let _ = com_call_release(check_b);

            // Second RemoveItem on already-deleted "Alpha" propagates STG_E_FILENOTFOUND.
            assert_eq!(call_remove_item(src, child_a_ptr, 0), STG_E_FILENOTFOUND);

            // Unsupported operations all return E_NOTIMPL (zero success noops) and zero out params.
            let mut cookie: DWORD = 0xCAFE_BABEu32;
            assert_eq!(com_call_slot(src, 3, 0, &mut cookie as *mut DWORD as u64, 0), E_NOTIMPL);
            assert_eq!(cookie, 0);
            assert_eq!(com_call_slot(src, 4, 1, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(src, 5, 0, 0, 0), E_NOTIMPL);

            let mut out_ptr: *mut c_void = 0x5555usize as *mut c_void;
            let open_fn = checked_com_method(src, 6).unwrap();
            assert_eq!(
                crate::call_guest8(
                    open_fn,
                    src as u64,
                    child_a_ptr as u64,
                    0,
                    &IID_IStream as *const Guid as u64,
                    &mut out_ptr as *mut *mut c_void as u64,
                    0,
                    0,
                    0,
                ) as u32 as HRESULT,
                E_NOTIMPL
            );
            assert!(out_ptr.is_null());

            out_ptr = 0x5555usize as *mut c_void;
            let rename_fn = checked_com_method(src, 10).unwrap();
            assert_eq!(
                crate::call_guest8(
                    rename_fn,
                    src as u64,
                    child_a_ptr as u64,
                    beta_w.as_ptr() as u64,
                    0,
                    &mut out_ptr as *mut *mut c_void as u64,
                    0,
                    0,
                    0,
                ) as u32 as HRESULT,
                E_NOTIMPL
            );
            assert!(out_ptr.is_null());

            assert_eq!(com_call_slot(src, 14, folder_ptr as u64, 0, 0), E_NOTIMPL);
            assert_eq!(com_call_slot(src, 15, folder_ptr as u64, 0, 0), E_NOTIMPL);

            cookie = 0xBEEF_FACEu32;
            assert_eq!(com_call_slot(dst, 3, 0, &mut cookie as *mut DWORD as u64, 0), E_NOTIMPL);
            assert_eq!(cookie, 0);
            assert_eq!(com_call_slot(dst, 4, 1, 0, 0), E_NOTIMPL);

            let mut item_out: *mut c_void = 0x1111usize as *mut c_void;
            let mut res_out: *mut c_void = 0x2222usize as *mut c_void;
            let create_fn = checked_com_method(dst, 5).unwrap();
            let create_item_fn: unsafe extern "win64" fn(
                *mut c_void,
                LPCWSTR,
                DWORD,
                u64,
                DWORD,
                *const Guid,
                *mut LPVOID,
                *const Guid,
                *mut LPVOID,
            ) -> HRESULT = std::mem::transmute(create_fn);
            // Null or overlapping out params in CreateItem rejected with E_POINTER.
            assert_eq!(
                create_item_fn(
                    dst,
                    alpha_w.as_ptr(),
                    0,
                    0,
                    0,
                    &IID_IUnknown,
                    &mut item_out,
                    &IID_IUnknown,
                    null_mut(),
                ),
                E_POINTER
            );
            assert!(item_out.is_null());
            item_out = 0x1111usize as *mut c_void;
            assert_eq!(
                create_item_fn(
                    dst,
                    alpha_w.as_ptr(),
                    0,
                    0,
                    0,
                    &IID_IUnknown,
                    &mut item_out,
                    &IID_IUnknown,
                    &mut item_out,
                ),
                E_POINTER
            );
            assert_eq!(
                create_item_fn(
                    dst,
                    alpha_w.as_ptr(),
                    0,
                    0,
                    0,
                    &IID_IUnknown,
                    &mut item_out,
                    &IID_IUnknown,
                    &mut res_out,
                ),
                E_NOTIMPL
            );
            assert!(item_out.is_null());
            assert!(res_out.is_null());

            // Balanced releases drop folder_item reference cleanly.
            assert_eq!(com_call_release(unk_from_dst), 3);
            assert_eq!(com_call_release(unk_from_src), 2);
            assert_eq!(com_call_release(dst), 1);
            assert_eq!(com_call_release(src), 0);
            assert_eq!(folder.refs.load(Ordering::Relaxed), 1);

            let _ = com_call_release(stg);
            let _ = com_call_release(lock_bytes);
        }
    }

    #[test]
    fn aliasing_tampering_guards_and_reentrancy() {
        unsafe {
            let mut stg = MockStorage::new();
            let stg_ptr = (&mut *stg as *mut MockStorage).cast::<c_void>();
            let mut folder = MockShellItem::new_folder(stg_ptr);
            let folder_ptr = (&mut *folder as *mut MockShellItem).cast::<c_void>();
            let mut child = MockShellItem::new_child("Target.bin");
            let child_ptr = (&mut *child as *mut MockShellItem).cast::<c_void>();

            // Null / unsupported IID / output overlapping psi header.
            let mut out: *mut c_void = 0x9999usize as *mut c_void;
            assert_eq!(
                sh_create_transfer_fallback(null_mut(), &IID_ITRANSFER_SOURCE, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            assert_eq!(
                sh_create_transfer_fallback(folder_ptr, null_mut(), &mut out),
                E_POINTER
            );
            assert_eq!(
                sh_create_transfer_fallback(folder_ptr, &IID_ITRANSFER_SOURCE, null_mut()),
                E_POINTER
            );
            assert_eq!(
                sh_create_transfer_fallback(
                    folder_ptr,
                    &IID_ITRANSFER_SOURCE,
                    folder_ptr.cast::<LPVOID>(),
                ),
                E_POINTER
            );

            // Unaligned + aliased riid == ppv.
            let mut alias_buf = [0u8; 32];
            let unaligned_guid = alias_buf.as_mut_ptr().add(3).cast::<Guid>();
            unaligned_guid.write_unaligned(IID_ITRANSFER_DESTINATION);
            assert_eq!(
                sh_create_transfer_fallback(
                    folder_ptr,
                    unaligned_guid,
                    unaligned_guid.cast::<LPVOID>(),
                ),
                S_OK
            );
            let aliased_dst = unaligned_guid.cast::<LPVOID>().read_unaligned();
            assert!(!aliased_dst.is_null());

            // Output overlapping live CTransferFallback header rejected.
            assert_eq!(
                com_call_qi(aliased_dst, &IID_IUnknown, aliased_dst.cast::<LPVOID>()),
                E_POINTER
            );
            assert_eq!(com_call_release(aliased_dst), 0);

            // Guard-page protection: unwritable ppv, unreadable riid, and post-AddRef VirtualProtect.
            let page = VirtualAlloc(null_mut(), 0x8000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old: DWORD = 0;
            assert_ne!(VirtualProtect(page.byte_add(0x4000), 0x4000, PAGE_NOACCESS, &mut old), 0);
            assert_ne!(VirtualProtect(page, 0x4000, PAGE_READONLY, &mut old), 0);
            assert_eq!(
                sh_create_transfer_fallback(
                    folder_ptr,
                    &IID_ITRANSFER_SOURCE,
                    page.cast::<LPVOID>(),
                ),
                E_POINTER
            );
            assert_ne!(VirtualProtect(page, 0x4000, PAGE_READWRITE, &mut old), 0);
            let straddle_guid = page.byte_add(0x4000 - 8).cast::<Guid>();
            assert_eq!(
                sh_create_transfer_fallback(folder_ptr, straddle_guid, &mut out),
                E_POINTER
            );

            // Callback revokes ppv write permission during AddRef -> E_POINTER and psi released.
            folder.unprotect_on_addref = page;
            let refs_before = folder.refs.load(Ordering::Relaxed);
            assert_eq!(
                sh_create_transfer_fallback(
                    folder_ptr,
                    &IID_ITRANSFER_SOURCE,
                    page.cast::<LPVOID>(),
                ),
                E_POINTER
            );
            folder.unprotect_on_addref = null_mut();
            assert_eq!(folder.refs.load(Ordering::Relaxed), refs_before);
            assert_ne!(VirtualProtect(page, 0x4000, PAGE_READWRITE, &mut old), 0);

            // Create live ITransferSource for error propagation, tampering, and reentry tests.
            let mut src: *mut c_void = null_mut();
            assert_eq!(
                sh_create_transfer_fallback(folder_ptr, &IID_ITRANSFER_SOURCE, &mut src),
                S_OK
            );

            // DestroyElement error skips Commit(0).
            stg.destroy_hr = E_ACCESSDENIED;
            assert_eq!(call_remove_item(src, child_ptr, 0), E_ACCESSDENIED);
            assert_eq!(stg.destroy_calls.load(Ordering::Relaxed), 1);
            assert_eq!(stg.last_destroyed.as_deref(), Some("Target.bin"));
            assert_eq!(stg.commit_calls.load(Ordering::Relaxed), 0);
            assert_eq!(stg.refs.load(Ordering::Relaxed), 1);

            // Commit error propagated.
            stg.destroy_hr = S_OK;
            stg.commit_hr = STG_E_MEDIUMFULL;
            assert_eq!(call_remove_item(src, child_ptr, 0), STG_E_MEDIUMFULL);
            assert_eq!(stg.commit_calls.load(Ordering::Relaxed), 1);
            assert_eq!(stg.last_commit_flags.load(Ordering::Relaxed), 0);
            stg.commit_hr = S_OK;

            // Mid-operation IStorage vtable tampering after DestroyElement caught before Commit.
            stg.tamper_commit_on_destroy = true;
            assert_eq!(call_remove_item(src, child_ptr, 0), E_POINTER);
            assert_eq!(stg.commit_calls.load(Ordering::Relaxed), 1);
            stg.tamper_commit_on_destroy = false;
            stg.vtbl = mock_stg_vtable();

            // Unreadable GetDisplayName buffer rejected before DestroyElement.
            let destroy_before = stg.destroy_calls.load(Ordering::Relaxed);
            child.display_raw_override = page.byte_add(0x4000).cast::<u16>();
            assert_eq!(call_remove_item(src, child_ptr, 0), E_POINTER);
            assert_eq!(stg.destroy_calls.load(Ordering::Relaxed), destroy_before);
            child.display_raw_override = null_mut();

            // Recursive RemoveItem capped cleanly at MAX_CALLBACK_DEPTH -> E_FAIL.
            folder.reentrant_remove_target = src;
            folder.reentrant_remove_source = child_ptr;
            assert_eq!(call_remove_item(src, child_ptr, 0), E_FAIL);
            assert_eq!(folder.reentrant_remove_last_hr.load(Ordering::Relaxed), E_FAIL);
            folder.reentrant_remove_target = null_mut();
            folder.reentrant_remove_source = null_mut();

            // Reentrant Release dropping last external ref during BindToHandler -> pinned, no UAF.
            folder.reentrant_release_on_bind = src;
            assert_eq!(call_remove_item(src, child_ptr, 0), S_OK);
            assert_eq!(folder.refs.load(Ordering::Relaxed), 1);

            // Tampered CTransferFallback two-slot header rejected.
            let mut src2: *mut c_void = null_mut();
            assert_eq!(
                sh_create_transfer_fallback(folder_ptr, &IID_ITRANSFER_SOURCE, &mut src2),
                S_OK
            );
            let saved_slot1 = src2.byte_add(size_of::<usize>()).cast::<usize>().read_unaligned();
            src2.byte_add(size_of::<usize>())
                .cast::<usize>()
                .write_unaligned(0xBAD0usize);
            assert_eq!(call_remove_item(src2, child_ptr, 0), E_POINTER);
            assert_eq!(com_call_add_ref(src2), 0);
            src2.byte_add(size_of::<usize>())
                .cast::<usize>()
                .write_unaligned(saved_slot1);
            assert_eq!(com_call_release(src2), 0);

            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);
        }
    }
}
