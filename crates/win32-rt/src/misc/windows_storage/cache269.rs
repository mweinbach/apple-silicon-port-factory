//! Verified `windows.storage.dll` cached-file update-information export:
//! - `GetCachedFileUpdateInformation` (Win11 `#938`, Wine 12 `#938` + named,
//!   RVA `0x3ea3a0`).
//!
//! # Distinct library path cache (`assoc469::library`)
//! Static read-only disassembly of retail x64 `windows.storage.dll` `10.0.26100.863`
//! (SHA-256 `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//! ImageBase `0x180000000`) and matching public `Windows.Storage.pdb`
//! (CodeView GUID `3D78230DF041182ABEE03363FBB75385`) establishes that:
//! - `DataAccessCaches_InvalidateForLibrary(IShellItem *psi)` (Win11 `#170`,
//!   RVA `0x2785d0..0x278607`) is a `void` routine that checks
//!   `ValidatedPathCache::s_pCache != nullptr` (`0x1807abfa8`), calls
//!   `IsLibrary(psi)` (`0x1800eedf4`, checking `IShellItem2::GetCLSID` on
//!   `PKEY_NamespaceCLSID {28636aa6-953d-11d2-b5d6-00c04fd918d0}, 6` against
//!   `CLSID_LibraryFolder {a5a3563a-5755-4a6f-854e-afa3230b199f}`), and if true
//!   locks `ValidatedPathCache::s_srwlock` (`0x1807abfb0`) and calls
//!   `ValidatedPathCache::ClearAll()` (`0x1805116e0`).
//! - Every producer and consumer of `ValidatedPathCache` in retail
//!   `windows.storage.dll` is inside `CApplicationPathAccess::_CheckPathAccess`
//!   (`0x220854`), constructed exclusively via internal `CreateApplicationPathAccess`
//!   (`0x0a77c0`). `QueryStorageAccess_FullTrustCaller_ForToken` (`0x338990`)
//!   uses its denied-path table. Cached-file update metadata is independent.
//!
//! # Verified retail Win64 ABI & behavior for `GetCachedFileUpdateInformation`
//! Verified against retail x64 `windows.storage.dll` `10.0.26100.863` and
//! `Windows.Storage.pdb`:
//! 1. `HRESULT WINAPI GetCachedFileUpdateInformation(IShellItem *psi, HSTRING *phstrContentId, HSTRING *phstrAppId)`
//!    (`0x1803ea3a0..0x1803ea3b0`):
//!    - Zeroes `%r9d` (`SUpdateContext *pContext = NULL`) and delegates to
//!      `GetUpdateInformation(psi, phstrContentId, phstrAppId, NULL, NULL)` (`0x1800d0720`).
//! 2. `GetUpdateInformation` (`0x1800d0720..0x1800d0888`):
//!    - Zeroes non-null `*phstrContentId` and `*phstrAppId` up front.
//!    - Acquires an absolute PIDL via `SHGetIDListFromObject(psi, &pidl)` (`0x180096550`),
//!      propagating COM errors (`E_NOINTERFACE` when `psi == NULL` or unsupported,
//!      `0x80070002` when `IPersistFolder2::GetCurFolder` succeeds with `NULL`).
//!    - Returns `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)` (`0x80070490`) if `pidl == NULL`
//!      or empty (`cb == 0`).
//!    - Locates the last `SHITEMID` (`ILFindLastID`, `0x1800d08e0`), locates the first
//!      hidden ID via `ILFindFirstHiddenID` (`0x1800d0890`), and walks hidden IDs
//!      (`0x1800d07ad..0x1800d0873`, validating `0xBEEF` high-word signature, `cb >= 8`,
//!      and item bounds) searching for `IDLHID_FILE_UPDATE_INFORMATION` (`0xBEEF0023`).
//!    - Returns `0x80070490` if no `0xBEEF0023` hidden ID is present on the last item.
//!    - Passes `(hid + 8, hid->cb - 8)` to `GetUpdateInformationFromBuffer` (`0x1803c6c70`)
//!      and frees `pidl` via `CoTaskMemFree`.
//! 3. `GetUpdateInformationFromBuffer` (`0x1803c6c70..0x1803c6fc1`):
//!    - Creates an in-memory property store via `PSCreateMemoryPropertyStore` for
//!      `IID_IPersistSerializedPropStorage` (`e318ad57-0aa0-450f-aca5-6fab7103d917`).
//!    - Loads the serialized property storage via `SetPropertyStorage` (slot 4, `+0x20`).
//!      Retail `ILAppendHiddenID` (`0x1800531fc`) embeds a 2-byte `first_off` word
//!      inside `hid->cb` after the `[MS-PROPSTORE]` `0x00000000` store terminator;
//!      that exact 2-byte `ILAppendHiddenID` trailer is trimmed only when the
//!      preceding bytes form a cleanly terminated `[MS-PROPSTORE]` frame.
//!    - Queries `IID_INamedPropertyStore` (`71604b0f-97b0-4764-8577-2f13e98a1422`).
//!    - If `phstrContentId != NULL`, reads named value `L"ContentId"` (slot 3, `+0x18`):
//!      requires `VT_LPWSTR` (`0x1f`) with non-null string (else `E_FAIL`) and
//!      non-zero length (else `E_INVALIDARG`), and allocates an `HSTRING` via
//!      `WindowsCreateString`.
//!    - If `phstrAppId != NULL`, reads named value `L"AppId"` with identical checks.
//!    - Commits outputs atomically only after all requested fields succeed; on any
//!      failure, deletes any already-allocated `HSTRING` and leaves caller out-slots
//!      null.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::com::{guid, Guid, IID_IPersistIDList};
use crate::misc::combase::interface::method as checked_com_method;
use crate::misc::combase::{WindowsCreateString, WindowsDeleteString};
use crate::misc::ole32::{CoTaskMemFree, PropVariantClear};
use crate::misc::propsys::PSCreateMemoryPropertyStore;
use crate::misc::shell32::{accessible, checked_units};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};
use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

/// `IID_IPersistFolder2` (`windows.storage.dll` `0x1806bbed0`).
const IID_IPERSIST_FOLDER2: Guid = guid("1ac3d9f0-175c-11d1-95be-00609797ea4f");
/// `IID_IFolderView` (used by `SHGetIDListFromObject`).
const IID_IFOLDER_VIEW: Guid = guid("cde725b0-ccc9-4519-917e-325d72fab4ce");
/// `IID_IShellFolder`.
const IID_ISHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
/// `IID_IPersistSerializedPropStorage` (`windows.storage.dll` `0x1806c4160`).
const IID_IPERSIST_SERIALIZED_PROP_STORAGE: Guid = guid("e318ad57-0aa0-450f-aca5-6fab7103d917");
/// `IID_INamedPropertyStore` (`windows.storage.dll` `0x1806ba410`).
const IID_INAMED_PROPERTY_STORE: Guid = guid("71604b0f-97b0-4764-8577-2f13e98a1422");

/// `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)` (`0x80070002`, `0x18017224d`).
const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_NOT_FOUND)` (`0x80070490`, `0x1800d0824`).
const HRESULT_ERROR_NOT_FOUND: HRESULT = 0x8007_0490u32 as i32;

/// Hidden PIDL signature for cached file update information (`0x1800d07b1`).
const IDLHID_FILE_UPDATE_INFORMATION: u32 = 0xBEEF_0023;
const HIDDEN_ID_SIG_HI: u32 = 0xBEEF;
/// `[MS-PROPSTORE]` Serialized Property Storage version (`"1SPS"`).
const PROPSTORE_VERSION: u32 = 0x5350_5331;
/// `VT_LPWSTR` (`0x1f`, verified at `0x1803c6e24` / `0x1803c6ecb`).
const VT_LPWSTR: u16 = 31;

// Verified COM vtable slot indices.
const SLOT_IUNKNOWN_QI: usize = 0; // +0x00
const SLOT_IUNKNOWN_RELEASE: usize = 2; // +0x10
const SLOT_PERSIST_GET_IDLIST: usize = 5; // +0x28 (IPersistIDList::GetIDList / IPersistFolder2::GetCurFolder)
const SLOT_FOLDERVIEW_GET_FOLDER: usize = 5; // +0x28 (IFolderView::GetFolder)
const SLOT_PSPS_SET_STORAGE: usize = 4; // +0x20 (IPersistSerializedPropStorage::SetPropertyStorage)
const SLOT_NAMED_GET_VALUE: usize = 3; // +0x18 (INamedPropertyStore::GetNamedValue)

/// Hard cap on total PIDL walk length (matches reasonable guest PIDL bounds).
const MAX_PIDL_BYTES: usize = 0x0010_0000;
/// Hard cap on UTF-16 code units read from a `0xBEEF0023` string property.
const MAX_HSTRING_UNITS: usize = 65_536;
const MAX_CALLBACK_DEPTH: u32 = 16;
const MAX_RELEASE_DEPTH: u32 = MAX_CALLBACK_DEPTH + 4;

/// UTF-16 `"ContentId\0"` (`windows.storage.dll` `0x1806dafc0`).
const PROP_CONTENT_ID: &[u16] = &[
    b'C' as u16,
    b'o' as u16,
    b'n' as u16,
    b't' as u16,
    b'e' as u16,
    b'n' as u16,
    b't' as u16,
    b'I' as u16,
    b'd' as u16,
    0,
];

/// UTF-16 `"AppId\0"` (`windows.storage.dll` `0x1806dafd8`).
const PROP_APP_ID: &[u16] = &[
    b'A' as u16,
    b'p' as u16,
    b'p' as u16,
    b'I' as u16,
    b'd' as u16,
    0,
];

thread_local! {
    static CALLBACK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct CallbackDepthGuard;

impl CallbackDepthGuard {
    fn enter() -> Option<Self> {
        CALLBACK_DEPTH.with(|c| {
            let cur = c.get();
            if cur >= MAX_CALLBACK_DEPTH {
                return None;
            }
            c.set(cur + 1);
            Some(Self)
        })
    }

    fn enter_release() -> Option<Self> {
        CALLBACK_DEPTH.with(|c| {
            let cur = c.get();
            if cur >= MAX_RELEASE_DEPTH {
                return None;
            }
            c.set(cur + 1);
            Some(Self)
        })
    }
}

impl Drop for CallbackDepthGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

struct OwnedComPtr(*mut c_void);

impl OwnedComPtr {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedComPtr {
    fn drop(&mut self) {
        let ptr = self.0;
        if ptr.is_null() {
            return;
        }
        self.0 = null_mut();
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

struct CoTaskPidlGuard(*mut u8);

impl Drop for CoTaskPidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(self.0.cast()) };
            self.0 = null_mut();
        }
    }
}

struct PropVariantGuard([u8; 24]);

impl PropVariantGuard {
    fn new() -> Self {
        Self([0u8; 24])
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    fn vt(&self) -> u16 {
        u16::from_le_bytes([self.0[0], self.0[1]])
    }

    fn pwsz(&self) -> *const u16 {
        usize::from_le_bytes([
            self.0[8], self.0[9], self.0[10], self.0[11], self.0[12], self.0[13], self.0[14],
            self.0[15],
        ]) as *const u16
    }
}

impl Drop for PropVariantGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = PropVariantClear(self.0.as_mut_ptr());
        }
    }
}

struct OwnedHString(usize);

impl OwnedHString {
    fn take(&mut self) -> usize {
        let h = self.0;
        self.0 = 0;
        h
    }
}

impl Drop for OwnedHString {
    fn drop(&mut self) {
        if self.0 != 0 {
            let h = self.0;
            self.0 = 0;
            unsafe {
                let _ = WindowsDeleteString(h);
            }
        }
    }
}

#[inline]
fn ranges_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    a_start != 0
        && b_start != 0
        && a_len != 0
        && b_len != 0
        && a_start < b_start.saturating_add(b_len)
        && b_start < a_start.saturating_add(a_len)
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

unsafe fn checked_qi(obj: *mut c_void, iid: &Guid) -> Result<OwnedComPtr, HRESULT> {
    let iid_bytes = iid.to_bytes();
    let mut out: *mut c_void = null_mut();
    let hr = invoke_com_hr(
        obj,
        SLOT_IUNKNOWN_QI,
        &[iid_bytes.as_ptr() as u64, &mut out as *mut _ as u64],
    )?;
    if hr < 0 {
        return Err(hr);
    }
    if out.is_null() {
        return Err(E_NOINTERFACE);
    }
    Ok(OwnedComPtr(out))
}

unsafe fn query_persisted_pidl(
    obj: *mut c_void,
    iid: &Guid,
    null_means_file_not_found: bool,
) -> Result<Option<CoTaskPidlGuard>, HRESULT> {
    let persist = match checked_qi(obj, iid) {
        Ok(p) => p,
        Err(E_NOINTERFACE) => return Ok(None),
        Err(hr) => return Err(hr),
    };
    let mut pidl: *mut u8 = null_mut();
    let hr = invoke_com_hr(
        persist.as_ptr(),
        SLOT_PERSIST_GET_IDLIST,
        &[&mut pidl as *mut _ as u64],
    )?;
    let guard = CoTaskPidlGuard(pidl);
    if hr < 0 {
        return Err(hr);
    }
    if guard.0.is_null() && null_means_file_not_found {
        return Err(HRESULT_ERROR_FILE_NOT_FOUND);
    }
    Ok(Some(guard))
}

/// Checked mirror of `SHGetIDListFromObject` (`0x180096550` / `0x1801721c0`)
/// using `combase::interface::method` validation on every guest COM call.
unsafe fn checked_get_idlist_from_object(psi: *mut c_void) -> Result<CoTaskPidlGuard, HRESULT> {
    if psi.is_null() {
        return Err(E_NOINTERFACE);
    }
    // Validate the outer COM object before attempting any QueryInterface calls.
    checked_com_method(psi, SLOT_IUNKNOWN_QI)?;

    if let Some(pidl) = query_persisted_pidl(psi, &IID_IPersistIDList, false)? {
        return Ok(pidl);
    }
    if let Some(pidl) = query_persisted_pidl(psi, &IID_IPERSIST_FOLDER2, true)? {
        return Ok(pidl);
    }
    if let Ok(view) = checked_qi(psi, &IID_IFOLDER_VIEW) {
        let folder_iid = IID_ISHELL_FOLDER.to_bytes();
        let mut folder: *mut c_void = null_mut();
        let hr = invoke_com_hr(
            view.as_ptr(),
            SLOT_FOLDERVIEW_GET_FOLDER,
            &[folder_iid.as_ptr() as u64, &mut folder as *mut _ as u64],
        )?;
        if hr < 0 {
            return Err(hr);
        }
        if folder.is_null() {
            return Err(E_NOINTERFACE);
        }
        let folder_guard = OwnedComPtr(folder);
        if let Some(pidl) = query_persisted_pidl(folder_guard.as_ptr(), &IID_IPersistIDList, false)?
        {
            return Ok(pidl);
        }
        if let Some(pidl) =
            query_persisted_pidl(folder_guard.as_ptr(), &IID_IPERSIST_FOLDER2, true)?
        {
            return Ok(pidl);
        }
    }
    Err(E_NOINTERFACE)
}

/// Walks a guest `ITEMIDLIST` safely with unaligned checked memory reads and
/// snapshots the last `SHITEMID` (matching `ILFindLastID` at `0x1800d078e`).
unsafe fn snapshot_last_shitemid(pidl: *const u8) -> Result<Vec<u8>, HRESULT> {
    if pidl.is_null() {
        return Err(HRESULT_ERROR_NOT_FOUND);
    }
    if !accessible(pidl, 2, false) {
        return Err(E_POINTER);
    }
    let first_cb = (pidl as *const u16).read_unaligned() as usize;
    if first_cb == 0 {
        return Err(HRESULT_ERROR_NOT_FOUND);
    }

    let mut cur = pidl;
    let mut total = 0usize;
    let mut last_ptr = null_mut::<u8>() as *const u8;
    let mut last_cb = 0usize;

    loop {
        if !accessible(cur, 2, false) {
            return Err(E_POINTER);
        }
        let cb = (cur as *const u16).read_unaligned() as usize;
        if cb == 0 {
            break;
        }
        if cb < 2 {
            return Err(HRESULT_ERROR_NOT_FOUND);
        }
        total = total.checked_add(cb).ok_or(HRESULT_ERROR_NOT_FOUND)?;
        if total > MAX_PIDL_BYTES {
            return Err(HRESULT_ERROR_NOT_FOUND);
        }
        if !accessible(cur, cb, false) {
            return Err(E_POINTER);
        }
        last_ptr = cur;
        last_cb = cb;
        cur = cur.add(cb);
    }

    if last_ptr.is_null() || last_cb < 2 {
        return Err(HRESULT_ERROR_NOT_FOUND);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(last_cb).map_err(|_| E_FAIL)?;
    std::ptr::copy_nonoverlapping(last_ptr, out.as_mut_ptr(), last_cb);
    out.set_len(last_cb);
    Ok(out)
}

/// Exact mirror of `ILFindFirstHiddenID` (`0x1800d0890`) and the hidden-ID scan
/// loop in `GetUpdateInformation` (`0x1800d07ad..0x1800d0873`).
/// Returns `(payload_slice, first_hidden_offset)`.
fn find_beef0023_payload(last_item: &[u8]) -> Option<(&[u8], u16)> {
    let item_cb = last_item.len();
    if item_cb < 2 {
        return None;
    }
    let first_off_u16 = u16::from_le_bytes([last_item[item_cb - 2], last_item[item_cb - 1]]);
    let first_off = first_off_u16 as usize;
    // ILFindFirstHiddenID (0x1800d089a..0x1800d08d2):
    // requires first_off != 0, first_off + 8 < item_cb, first_cb >= 8,
    // (id >> 16) == 0xBEEF, and first_off + first_cb <= item_cb.
    if first_off == 0 || first_off.checked_add(8)? >= item_cb {
        return None;
    }
    let first_cb = u16::from_le_bytes([last_item[first_off], last_item[first_off + 1]]) as usize;
    if first_cb < 8 {
        return None;
    }
    let first_id = u32::from_le_bytes([
        last_item[first_off + 4],
        last_item[first_off + 5],
        last_item[first_off + 6],
        last_item[first_off + 7],
    ]);
    if (first_id >> 16) != HIDDEN_ID_SIG_HI {
        return None;
    }
    if first_off.checked_add(first_cb)? > item_cb {
        return None;
    }

    let mut off = first_off;
    loop {
        let hid_cb = u16::from_le_bytes([last_item[off], last_item[off + 1]]) as usize;
        let hid_id = u32::from_le_bytes([
            last_item[off + 4],
            last_item[off + 5],
            last_item[off + 6],
            last_item[off + 7],
        ]);
        if hid_id == IDLHID_FILE_UPDATE_INFORMATION {
            let payload_end = off.checked_add(hid_cb)?;
            if payload_end > item_cb || hid_cb < 8 {
                return None;
            }
            return Some((&last_item[off + 8..payload_end], first_off_u16));
        }

        // Advance to next hidden ID (0x1800d085a..0x1800d0822):
        let min_next = off.checked_add(8)?;
        if min_next > item_cb {
            return None;
        }
        let next = off.checked_add(hid_cb)?;
        if next >= item_cb {
            return None;
        }
        if next.checked_add(8)? > item_cb {
            return None;
        }
        let next_id = u32::from_le_bytes([
            last_item[next + 4],
            last_item[next + 5],
            last_item[next + 6],
            last_item[next + 7],
        ]);
        if (next_id >> 16) != HIDDEN_ID_SIG_HI {
            return None;
        }
        let next_cb = u16::from_le_bytes([last_item[next], last_item[next + 1]]) as usize;
        if next.checked_add(next_cb)? > item_cb || next < min_next {
            return None;
        }
        off = next;
    }
}

/// Retail `ILAppendHiddenID` (`0x1800531fc`) increments each appended hidden
/// ID's `cb` by 2 and places the 2-byte `first_off` footer inside `hid->cb`
/// immediately after the `[MS-PROPSTORE]` `0x00000000` store terminator.
/// Strip that exact 2-byte trailer only when the preceding bytes form a
/// complete `[MS-PROPSTORE]` section chain and the trailing 2 bytes match
/// `first_off`. Corrupt payloads or non-footer trailing bytes are passed
/// verbatim to `SetPropertyStorage` so it rejects them with `ERROR_INVALID_DATA`.
fn strip_hidden_id_trailer(payload: &[u8], first_off: u16) -> &[u8] {
    if payload.len() < 2 {
        return payload;
    }
    let trailer = first_off.to_le_bytes();
    if payload[payload.len() - 2..] != trailer {
        return payload;
    }
    let body = &payload[..payload.len() - 2];
    if body.is_empty() {
        return body;
    }

    // Optional 4-byte stream length prefix before sections (matches propsys/storage.rs).
    let mut pos = 0usize;
    if body.len() >= 8 {
        let first_dw = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
        let second_dw = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
        if first_dw == body.len() - 4 && second_dw != PROPSTORE_VERSION {
            pos = 4;
        }
    }

    while pos + 4 <= body.len() {
        let size = u32::from_le_bytes([body[pos], body[pos + 1], body[pos + 2], body[pos + 3]])
            as usize;
        if size == 0 {
            // Reached `[MS-PROPSTORE]` terminator DWORD cleanly at end of `body`.
            return if pos + 4 == body.len() { body } else { payload };
        }
        if size < 4 {
            return payload;
        }
        let Some(next) = pos.checked_add(size) else {
            return payload;
        };
        if next > body.len() {
            return payload;
        }
        pos = next;
    }
    payload
}

/// Reads a required non-empty `VT_LPWSTR` named property from `INamedPropertyStore`
/// and returns a newly allocated `HSTRING`, matching `GetUpdateInformationFromBuffer`
/// (`0x1803c6df7..0x1803c6f3c`).
unsafe fn read_named_hstring(
    named_store: *mut c_void,
    name: &[u16],
) -> Result<OwnedHString, HRESULT> {
    let mut pv = PropVariantGuard::new();
    let hr = invoke_com_hr(
        named_store,
        SLOT_NAMED_GET_VALUE,
        &[name.as_ptr() as u64, pv.as_mut_ptr() as u64],
    )?;
    if hr < 0 || pv.vt() != VT_LPWSTR {
        return Err(E_FAIL);
    }
    let pwsz = pv.pwsz();
    if pwsz.is_null() {
        return Err(E_FAIL);
    }
    let units = checked_units::<u16>(pwsz, MAX_HSTRING_UNITS).map_err(|_| E_FAIL)?;
    if units.is_empty() {
        return Err(E_INVALIDARG);
    }
    let mut hstr: usize = 0;
    let create_hr = WindowsCreateString(units.as_ptr(), units.len() as u32, &mut hstr);
    if create_hr < 0 {
        return Err(create_hr);
    }
    Ok(OwnedHString(hstr))
}

/// `HRESULT WINAPI GetCachedFileUpdateInformation(IShellItem *psi, HSTRING *phstrContentId, HSTRING *phstrAppId)`
/// (`windows.storage.dll` Win11 `#938`, Wine 12 `#938` + named, RVA `0x3ea3a0`).
pub unsafe extern "win64" fn GetCachedFileUpdateInformation(
    psi: *mut c_void,
    content_id: *mut usize,
    app_id: *mut usize,
) -> HRESULT {
    let Some(_depth) = CallbackDepthGuard::enter() else {
        return E_FAIL;
    };

    // Validate caller output slots before mutating any guest memory.
    if !content_id.is_null() {
        if !accessible(content_id, 1, true)
            || ranges_overlap(
                content_id as usize,
                size_of::<usize>(),
                psi as usize,
                size_of::<usize>(),
            )
        {
            return E_POINTER;
        }
    }
    if !app_id.is_null() {
        if !accessible(app_id, 1, true)
            || ranges_overlap(
                app_id as usize,
                size_of::<usize>(),
                psi as usize,
                size_of::<usize>(),
            )
        {
            return E_POINTER;
        }
    }
    if !content_id.is_null()
        && !app_id.is_null()
        && ranges_overlap(
            content_id as usize,
            size_of::<usize>(),
            app_id as usize,
            size_of::<usize>(),
        )
    {
        content_id.write_unaligned(0);
        app_id.write_unaligned(0);
        return E_INVALIDARG;
    }

    // Retail 0x1800d0748..0x1800d0754: zero optional outputs before COM calls.
    if !content_id.is_null() {
        content_id.write_unaligned(0);
    }
    if !app_id.is_null() {
        app_id.write_unaligned(0);
    }

    let pidl = match checked_get_idlist_from_object(psi) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    let last_item = match snapshot_last_shitemid(pidl.0) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };

    let Some((raw_payload, first_off)) = find_beef0023_payload(&last_item) else {
        return HRESULT_ERROR_NOT_FOUND;
    };
    let store_bytes = strip_hidden_id_trailer(raw_payload, first_off);

    // GetUpdateInformationFromBuffer (0x1803c6c70..0x1803c6fc1):
    let mut persist_raw: *mut c_void = null_mut();
    let hr = PSCreateMemoryPropertyStore(
        IID_IPERSIST_SERIALIZED_PROP_STORAGE.to_bytes().as_ptr(),
        &mut persist_raw,
    );
    if hr < 0 {
        return hr;
    }
    if persist_raw.is_null() {
        return E_FAIL;
    }
    let persist = OwnedComPtr(persist_raw);

    let set_ptr = if store_bytes.is_empty() {
        0u64
    } else {
        store_bytes.as_ptr() as u64
    };
    let set_hr = match invoke_com_hr(
        persist.as_ptr(),
        SLOT_PSPS_SET_STORAGE,
        &[set_ptr, store_bytes.len() as u64],
    ) {
        Ok(hr) => hr,
        Err(hr) => return hr,
    };
    if set_hr < 0 {
        return set_hr;
    }

    let named = match checked_qi(persist.as_ptr(), &IID_INAMED_PROPERTY_STORE) {
        Ok(n) => n,
        Err(hr) => return hr,
    };

    let mut out_content = if !content_id.is_null() {
        match read_named_hstring(named.as_ptr(), PROP_CONTENT_ID) {
            Ok(h) => Some(h),
            Err(hr) => return hr,
        }
    } else {
        None
    };

    let mut out_app = if !app_id.is_null() {
        match read_named_hstring(named.as_ptr(), PROP_APP_ID) {
            Ok(h) => Some(h),
            Err(hr) => return hr,
        }
    } else {
        None
    };

    // Re-validate output slots in case a guest COM callback altered page protections.
    if (!content_id.is_null() && !accessible(content_id, 1, true))
        || (!app_id.is_null() && !accessible(app_id, 1, true))
    {
        return E_POINTER;
    }

    if let Some(ref mut h) = out_content {
        content_id.write_unaligned(h.take());
    }
    if let Some(ref mut h) = out_app {
        app_id.write_unaligned(h.take());
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, register_vtable_once, IID_IShellItem, IID_IUnknown};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::combase::{WindowsGetStringLen, WindowsGetStringRawBuffer};
    use crate::misc::ole32::CoTaskMemAlloc;
    use crate::misc::shell32::{ILFree, SHCreateItemFromIDList};
    use std::sync::OnceLock;

    const HRESULT_INVALID_DATA: HRESULT = 0x8007_000Du32 as i32;
    const SLOT_NAMED_SET_VALUE: usize = 4;
    const SLOT_PSPS_GET_STORAGE: usize = 5;
    const VT_UI4: u16 = 19;
    const PAGE_STRIDE: usize = 0x4000;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn hstring_to_string(h: usize) -> String {
        let mut len: u32 = 0;
        let ptr = WindowsGetStringRawBuffer(h, &mut len);
        assert_eq!(len, WindowsGetStringLen(h));
        if len == 0 || ptr.is_null() {
            return String::new();
        }
        let slice = std::slice::from_raw_parts(ptr, len as usize);
        String::from_utf16(slice).expect("valid UTF-16 HSTRING")
    }

    /// Serializes `(name, PropVariant)` pairs using real `PSCreateMemoryPropertyStore`.
    unsafe fn serialize_named_props(entries: &[(&str, Option<&str>, Option<u32>)]) -> Vec<u8> {
        let mut persist_raw: *mut c_void = null_mut();
        assert_eq!(
            PSCreateMemoryPropertyStore(
                IID_IPERSIST_SERIALIZED_PROP_STORAGE.to_bytes().as_ptr(),
                &mut persist_raw,
            ),
            S_OK
        );
        let persist = OwnedComPtr(persist_raw);
        let named = checked_qi(persist.as_ptr(), &IID_INAMED_PROPERTY_STORE)
            .expect("INamedPropertyStore");

        for &(name, str_val, u32_val) in entries {
            let name_w = wide_z(name);
            let mut pv = [0u8; 24];
            let str_buf: Option<Vec<u16>> = str_val.map(wide_z);
            if let Some(ref buf) = str_buf {
                pv[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
                pv[8..16].copy_from_slice(&(buf.as_ptr() as usize).to_le_bytes());
            } else if let Some(v) = u32_val {
                pv[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
                pv[8..12].copy_from_slice(&v.to_le_bytes());
            }
            let hr = invoke_com_hr(
                named.as_ptr(),
                SLOT_NAMED_SET_VALUE,
                &[name_w.as_ptr() as u64, pv.as_ptr() as u64],
            )
            .unwrap();
            assert_eq!(hr, S_OK);
        }

        let mut blob: *mut u8 = null_mut();
        let mut cb: u32 = 0;
        let hr = invoke_com_hr(
            persist.as_ptr(),
            SLOT_PSPS_GET_STORAGE,
            &[&mut blob as *mut _ as u64, &mut cb as *mut _ as u64],
        )
        .unwrap();
        assert_eq!(hr, S_OK);
        let bytes = if cb == 0 {
            Vec::new()
        } else {
            let v = std::slice::from_raw_parts(blob, cb as usize).to_vec();
            CoTaskMemFree(blob.cast());
            v
        };
        bytes
    }

    /// Builds a valid Windows FS PIDL (`MyComputer -> C:\ -> <file>`) with a
    /// `0xBEEF0004` (`FileStructW`) first hidden ID plus caller-supplied extra
    /// hidden IDs appended in exact retail `ILAppendHiddenID` format.
    fn build_fs_pidl_with_hidden_ids(
        file_name: &str,
        extra_hids: &[(u32, &[u8])],
        il_append_style: bool,
    ) -> Vec<u8> {
        let mut pidl = Vec::new();

        // Item 1: MyComputer GUID item (20 bytes)
        let my_computer: [u8; 20] = [
            20, 0, 0x1F, 0x50, 0xE0, 0x4F, 0xD0, 0x20, 0xEA, 0x3A, 0x69, 0x10, 0xA2, 0xD8, 0x08,
            0x00, 0x2B, 0x30, 0x30, 0x9D,
        ];
        pidl.extend_from_slice(&my_computer);

        // Item 2: Drive C:\ item (25 bytes)
        let mut drive = vec![0u8; 25];
        drive[0..2].copy_from_slice(&(25u16).to_le_bytes());
        drive[2] = 0x2F;
        drive[3..7].copy_from_slice(b"C:\\\0");
        pidl.extend_from_slice(&drive);

        // Item 3: File item (`0x32`)
        let mut item = Vec::new();
        item.extend_from_slice(&0u16.to_le_bytes()); // cb placeholder
        item.push(0x32); // PT_VALUE
        item.push(0x00);
        item.extend_from_slice(&0u32.to_le_bytes()); // size
        item.extend_from_slice(&0u16.to_le_bytes()); // date
        item.extend_from_slice(&0u16.to_le_bytes()); // time
        item.extend_from_slice(&0x20u16.to_le_bytes()); // FILE_ATTRIBUTE_ARCHIVE
        item.extend_from_slice(b"SHORT.TXT\0"); // 10 bytes (even)

        let first_off = item.len() as u16;

        // First hidden ID: 0xBEEF0004 (FileStructW) so SHCreateItemFromIDList decodes `file_name`.
        let name_w = wide_z(file_name);
        let mut fsw = Vec::new();
        fsw.extend_from_slice(&0u16.to_le_bytes()); // cb placeholder
        fsw.extend_from_slice(&0x0003u16.to_le_bytes()); // version
        fsw.extend_from_slice(&0xBEEF_0004u32.to_le_bytes());
        fsw.extend_from_slice(&[0u8; 12]); // timestamps/reserved up to offset 20
        for u in name_w {
            fsw.extend_from_slice(&u.to_le_bytes());
        }
        if il_append_style {
            fsw.extend_from_slice(&first_off.to_le_bytes());
        }
        let fsw_cb = fsw.len() as u16;
        fsw[0..2].copy_from_slice(&fsw_cb.to_le_bytes());
        item.extend_from_slice(&fsw);

        for &(hid_id, payload) in extra_hids {
            let mut hid = Vec::new();
            let extra_trailer = if il_append_style { 2 } else { 0 };
            let hid_cb = (8 + payload.len() + extra_trailer) as u16;
            hid.extend_from_slice(&hid_cb.to_le_bytes());
            hid.extend_from_slice(&0u16.to_le_bytes()); // wVersion
            hid.extend_from_slice(&hid_id.to_le_bytes());
            hid.extend_from_slice(payload);
            if il_append_style {
                hid.extend_from_slice(&first_off.to_le_bytes());
            }
            item.extend_from_slice(&hid);
        }

        if !il_append_style {
            item.extend_from_slice(&first_off.to_le_bytes());
        }

        let item_cb = item.len() as u16;
        item[0..2].copy_from_slice(&item_cb.to_le_bytes());
        pidl.extend_from_slice(&item);

        // PIDL NUL terminator
        pidl.extend_from_slice(&0u16.to_le_bytes());
        pidl
    }

    unsafe fn alloc_cotask_pidl(bytes: &[u8]) -> *mut u8 {
        let p = CoTaskMemAlloc(bytes.len()) as *mut u8;
        assert!(!p.is_null());
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        p
    }

    #[repr(C)]
    struct MockPersistObj {
        vtbl: *const usize,
        refs: u32,
        accept_iid: Guid,
        pidl_bytes: Vec<u8>,
        return_null_pidl: bool,
        get_hr: HRESULT,
        protect_target: *mut c_void,
        reenter_depth: u32,
        reenter_last_hr: HRESULT,
        reenter_self: bool,
    }

    unsafe extern "win64" fn mock_qi(
        this: *mut c_void,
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
        let obj = &mut *(this as *mut MockPersistObj);
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == obj.accept_iid {
            obj.refs += 1;
            ppv.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_addref(this: *mut c_void) -> u32 {
        let obj = &mut *(this as *mut MockPersistObj);
        obj.refs += 1;
        obj.refs
    }

    unsafe extern "win64" fn mock_release(this: *mut c_void) -> u32 {
        let obj = &mut *(this as *mut MockPersistObj);
        obj.refs = obj.refs.saturating_sub(1);
        obj.refs
    }

    unsafe extern "win64" fn mock_stub(_this: *mut c_void) -> HRESULT {
        E_FAIL
    }

    unsafe extern "win64" fn mock_get_idlist(this: *mut c_void, out: *mut *mut u8) -> HRESULT {
        let obj = &mut *(this as *mut MockPersistObj);
        if !obj.protect_target.is_null() {
            let mut old: u32 = 0;
            let _ = VirtualProtect(obj.protect_target, PAGE_STRIDE, PAGE_READONLY, &mut old);
        }
        if obj.reenter_self {
            obj.reenter_depth += 1;
            let mut c: usize = 0;
            let hr = GetCachedFileUpdateInformation(this, &mut c, null_mut());
            obj.reenter_last_hr = hr;
            return hr;
        }
        if obj.get_hr < 0 {
            return obj.get_hr;
        }
        if obj.return_null_pidl {
            out.write_unaligned(null_mut());
            return S_OK;
        }
        out.write_unaligned(alloc_cotask_pidl(&obj.pidl_bytes));
        S_OK
    }

    fn mock_persist_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_qi as *const () as usize,
                mock_addref as *const () as usize,
                mock_release as *const () as usize,
                mock_stub as *const () as usize,
                mock_stub as *const () as usize,
                mock_get_idlist as *const () as usize,
            ]
        })
    }

    #[test]
    fn reads_real_shell_item_with_beef0023_and_handles_modes() {
        unsafe {
            let blob = serialize_named_props(&[
                ("ContentId", Some("cid-alpha-42"), None),
                ("AppId", Some("Contoso.CachedUpdater!App"), None),
            ]);
            let pidl = build_fs_pidl_with_hidden_ids(
                "report.docx",
                &[
                    (0xBEEF_0019, b"decoy-before"),
                    (IDLHID_FILE_UPDATE_INFORMATION, &blob),
                    (0xBEEF_0099, b"decoy-after"),
                ],
                true,
            );

            let mut item: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromIDList(pidl.as_ptr(), IID_IShellItem.to_bytes().as_ptr(), &mut item),
                S_OK
            );
            assert!(!item.is_null());

            // 1. Both ContentId and AppId requested on real IShellItem (unaligned out buffers + canaries).
            let mut c_buf = [0xAAu8; 17];
            let mut a_buf = [0xBBu8; 17];
            let c_ptr = c_buf.as_mut_ptr().add(1).cast::<usize>();
            let a_ptr = a_buf.as_mut_ptr().add(3).cast::<usize>();
            c_ptr.write_unaligned(0xDEAD_BEEF);
            a_ptr.write_unaligned(0xCAFE_BABE);
            assert_eq!(GetCachedFileUpdateInformation(item, c_ptr, a_ptr), S_OK);
            assert_eq!(c_buf[0], 0xAA);
            assert_eq!(c_buf[9], 0xAA);
            assert_eq!(a_buf[2], 0xBB);
            assert_eq!(a_buf[11], 0xBB);
            let h_cid = c_ptr.read_unaligned();
            let h_aid = a_ptr.read_unaligned();
            assert_eq!(hstring_to_string(h_cid), "cid-alpha-42");
            assert_eq!(hstring_to_string(h_aid), "Contoso.CachedUpdater!App");
            assert_eq!(WindowsDeleteString(h_cid), S_OK);
            assert_eq!(WindowsDeleteString(h_aid), S_OK);

            // 2. Both out-params NULL still validates PIDL & serialized property store -> S_OK.
            assert_eq!(
                GetCachedFileUpdateInformation(item, null_mut(), null_mut()),
                S_OK
            );
            com_call_release(item);

            // 3. Hand-built hidden ID without internal 2-byte trailer + case-insensitive Unicode names.
            let blob_uni = serialize_named_props(&[
                ("contentid", Some("日本語-id-99"), None),
                ("appid", Some("App.Ünicode!Main"), None),
            ]);
            let pidl_no_trailer = build_fs_pidl_with_hidden_ids(
                "uni.txt",
                &[(IDLHID_FILE_UPDATE_INFORMATION, &blob_uni)],
                false,
            );
            let mut item_uni: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromIDList(
                    pidl_no_trailer.as_ptr(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut item_uni,
                ),
                S_OK
            );
            let mut cid: usize = 0;
            let mut aid: usize = 0;
            assert_eq!(
                GetCachedFileUpdateInformation(item_uni, &mut cid, &mut aid),
                S_OK
            );
            assert_eq!(hstring_to_string(cid), "日本語-id-99");
            assert_eq!(hstring_to_string(aid), "App.Ünicode!Main");
            assert_eq!(WindowsDeleteString(cid), S_OK);
            assert_eq!(WindowsDeleteString(aid), S_OK);
            com_call_release(item_uni);
        }
    }

    #[test]
    fn validates_partial_fields_missing_wrong_type_empty_and_atomicity() {
        unsafe {
            // Only ContentId present; AppId missing.
            let blob_only_cid = serialize_named_props(&[("ContentId", Some("only-cid"), None)]);
            let pidl = build_fs_pidl_with_hidden_ids(
                "partial.bin",
                &[(IDLHID_FILE_UPDATE_INFORMATION, &blob_only_cid)],
                true,
            );
            let mut item: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromIDList(pidl.as_ptr(), IID_IShellItem.to_bytes().as_ptr(), &mut item),
                S_OK
            );

            // Requesting only ContentId succeeds.
            let mut cid: usize = 0;
            assert_eq!(
                GetCachedFileUpdateInformation(item, &mut cid, null_mut()),
                S_OK
            );
            assert_eq!(hstring_to_string(cid), "only-cid");
            assert_eq!(WindowsDeleteString(cid), S_OK);

            // Requesting both fails with E_FAIL and leaves *content_id == 0 (atomic cleanup).
            cid = 0x1234;
            let mut aid: usize = 0x5678;
            assert_eq!(
                GetCachedFileUpdateInformation(item, &mut cid, &mut aid),
                E_FAIL
            );
            assert_eq!(cid, 0);
            assert_eq!(aid, 0);
            com_call_release(item);

            // Empty ContentId / empty AppId -> E_INVALIDARG (0x80070057).
            let blob_empty_app = serialize_named_props(&[
                ("ContentId", Some("good-cid"), None),
                ("AppId", Some(""), None),
            ]);
            let pidl_empty = build_fs_pidl_with_hidden_ids(
                "empty.bin",
                &[(IDLHID_FILE_UPDATE_INFORMATION, &blob_empty_app)],
                true,
            );
            let mut item_empty: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromIDList(
                    pidl_empty.as_ptr(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut item_empty,
                ),
                S_OK
            );
            cid = 0x9999;
            aid = 0x8888;
            assert_eq!(
                GetCachedFileUpdateInformation(item_empty, &mut cid, &mut aid),
                E_INVALIDARG
            );
            assert_eq!(cid, 0);
            assert_eq!(aid, 0);
            com_call_release(item_empty);

            // Wrong PROPVARIANT type (VT_UI4 instead of VT_LPWSTR) -> E_FAIL.
            let blob_u32 = serialize_named_props(&[("ContentId", None, Some(77))]);
            let pidl_u32 = build_fs_pidl_with_hidden_ids(
                "u32.bin",
                &[(IDLHID_FILE_UPDATE_INFORMATION, &blob_u32)],
                true,
            );
            let mut item_u32: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromIDList(
                    pidl_u32.as_ptr(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut item_u32,
                ),
                S_OK
            );
            assert_eq!(
                GetCachedFileUpdateInformation(item_u32, &mut cid, null_mut()),
                E_FAIL
            );
            assert_eq!(cid, 0);
            com_call_release(item_u32);
        }
    }

    #[test]
    fn rejects_invalid_pidls_corrupt_stores_aliasing_guards_and_reentrancy() {
        unsafe {
            // 1. NULL psi -> E_NOINTERFACE, zeroes caller outs.
            let mut cid: usize = 0x1111;
            let mut aid: usize = 0x2222;
            assert_eq!(
                GetCachedFileUpdateInformation(null_mut(), &mut cid, &mut aid),
                E_NOINTERFACE
            );
            assert_eq!(cid, 0);
            assert_eq!(aid, 0);

            // 2. Overlapping content_id / app_id -> E_INVALIDARG.
            let mut overlap = [0xFFu8; 16];
            let p0 = overlap.as_mut_ptr().cast::<usize>();
            let p1 = overlap.as_mut_ptr().add(4).cast::<usize>();
            assert_eq!(GetCachedFileUpdateInformation(null_mut(), p0, p1), E_INVALIDARG);
            assert_eq!(overlap[0..12], [0u8; 12]);

            // 3. Corrupt [MS-PROPSTORE] inside 0xBEEF0023 -> ERROR_INVALID_DATA (0x8007000D).
            let corrupt_pidl = build_fs_pidl_with_hidden_ids(
                "bad.bin",
                &[(IDLHID_FILE_UPDATE_INFORMATION, b"\x20\x00\x00\x00BAD!")],
                true,
            );
            let mut bad_item: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromIDList(
                    corrupt_pidl.as_ptr(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut bad_item,
                ),
                S_OK
            );
            assert_eq!(
                GetCachedFileUpdateInformation(bad_item, &mut cid, null_mut()),
                HRESULT_INVALID_DATA
            );
            com_call_release(bad_item);

            // 4. Item without 0xBEEF0023 -> ERROR_NOT_FOUND (0x80070490).
            let plain_pidl = build_fs_pidl_with_hidden_ids("plain.bin", &[], true);
            let mut plain_item: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromIDList(
                    plain_pidl.as_ptr(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut plain_item,
                ),
                S_OK
            );
            assert_eq!(
                GetCachedFileUpdateInformation(plain_item, &mut cid, null_mut()),
                HRESULT_ERROR_NOT_FOUND
            );
            com_call_release(plain_item);

            // 5. IPersistFolder2 positive + NULL PIDL -> ERROR_FILE_NOT_FOUND (0x80070002).
            let blob = serialize_named_props(&[
                ("ContentId", Some("folder2-cid"), None),
                ("AppId", Some("folder2-aid"), None),
            ]);
            let mut pf2 = MockPersistObj {
                vtbl: mock_persist_vtable(),
                refs: 1,
                accept_iid: IID_IPERSIST_FOLDER2,
                pidl_bytes: build_fs_pidl_with_hidden_ids(
                    "pf2.txt",
                    &[(IDLHID_FILE_UPDATE_INFORMATION, &blob)],
                    true,
                ),
                return_null_pidl: false,
                get_hr: S_OK,
                protect_target: null_mut(),
                reenter_depth: 0,
                reenter_last_hr: S_OK,
                reenter_self: false,
            };
            assert_eq!(
                GetCachedFileUpdateInformation(
                    &mut pf2 as *mut _ as *mut c_void,
                    &mut cid,
                    &mut aid,
                ),
                S_OK
            );
            assert_eq!(hstring_to_string(cid), "folder2-cid");
            assert_eq!(hstring_to_string(aid), "folder2-aid");
            assert_eq!(WindowsDeleteString(cid), S_OK);
            assert_eq!(WindowsDeleteString(aid), S_OK);
            assert_eq!(pf2.refs, 1);

            pf2.return_null_pidl = true;
            assert_eq!(
                GetCachedFileUpdateInformation(
                    &mut pf2 as *mut _ as *mut c_void,
                    &mut cid,
                    null_mut(),
                ),
                HRESULT_ERROR_FILE_NOT_FOUND
            );
            assert_eq!(pf2.refs, 1);

            // 6. Output overlapping psi COM header -> E_POINTER without clobbering vtable.
            let saved_vtbl = pf2.vtbl;
            assert_eq!(
                GetCachedFileUpdateInformation(
                    &mut pf2 as *mut _ as *mut c_void,
                    (&mut pf2 as *mut MockPersistObj).cast::<usize>(),
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(pf2.vtbl, saved_vtbl);

            // 7. Recursive reentrancy capped cleanly -> E_FAIL.
            pf2.return_null_pidl = false;
            pf2.reenter_self = true;
            assert_eq!(
                GetCachedFileUpdateInformation(
                    &mut pf2 as *mut _ as *mut c_void,
                    &mut cid,
                    null_mut(),
                ),
                E_FAIL
            );
            assert_eq!(pf2.reenter_depth, MAX_CALLBACK_DEPTH);
            assert_eq!(pf2.reenter_last_hr, E_FAIL);
            assert_eq!(pf2.refs, 1);
            pf2.reenter_self = false;

            // 8. Guard page + mid-call VirtualProtect rollback -> E_POINTER, zero leaks.
            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            assert!(!region.is_null());
            let page0 = region as *mut u8;
            let page1 = page0.add(PAGE_STRIDE);
            let mut old: u32 = 0;
            assert_ne!(
                VirtualProtect(page1.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                0
            );
            // Straddling PAGE_NOACCESS boundary
            assert_eq!(
                GetCachedFileUpdateInformation(
                    &mut pf2 as *mut _ as *mut c_void,
                    page1.sub(4).cast::<usize>(),
                    null_mut(),
                ),
                E_POINTER
            );
            // Mid-call VirtualProtect(PAGE_READONLY) during GetCurFolder
            pf2.protect_target = page0.cast();
            assert_eq!(
                GetCachedFileUpdateInformation(
                    &mut pf2 as *mut _ as *mut c_void,
                    page0.cast::<usize>(),
                    null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(pf2.refs, 1);
            pf2.protect_target = null_mut();

            // Clean up VirtualAlloc region.
            assert_ne!(
                VirtualProtect(page0.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old),
                0
            );
            assert_ne!(VirtualFree(region, 0, MEM_RELEASE), 0);

            // Verify ILFree helper link works cleanly in test build.
            let tmp_pidl = alloc_cotask_pidl(&plain_pidl);
            ILFree(tmp_pidl);
        }
    }

    #[test]
    fn handles_hidden_id_edge_cases_parent_only_and_folder_view() {
        unsafe {
            // 1. Unit checks on hidden-ID framing and ILAppendHiddenID trailer stripping.
            assert!(find_beef0023_payload(&[0, 0]).is_none());
            // first_off == 0
            assert!(find_beef0023_payload(&[10, 0, 0x32, 0, 0, 0, 0, 0, 0, 0]).is_none());
            // Bad signature (0xDEAD0023 instead of 0xBEEFxxxx)
            let bad_sig = [
                16, 0, 0x32, 0, 0x00, 0x00, // base (6 bytes), first_off = 6
                10, 0, 0, 0, 0x23, 0x00, 0xAD, 0xDE, 6, 0,
            ];
            assert!(find_beef0023_payload(&bad_sig).is_none());
            // Empty 0-byte payload with ILAppendHiddenID 2-byte trailer (hid_cb = 10)
            let empty_hid = [
                16, 0, 0x32, 0, 0, 0, // base (6 bytes), first_off = 6
                10, 0, 0, 0, 0x23, 0x00, 0xEF, 0xBE, 6, 0,
            ];
            let (raw, off) = find_beef0023_payload(&empty_hid).expect("empty 0xBEEF0023");
            assert_eq!(off, 6);
            assert!(strip_hidden_id_trailer(raw, off).is_empty());

            // 2. Non-footer trailing garbage after valid [MS-PROPSTORE] is NOT stripped -> ERROR_INVALID_DATA.
            let mut blob_garbage = serialize_named_props(&[
                ("ContentId", Some("cid"), None),
                ("AppId", Some("aid"), None),
            ]);
            blob_garbage.extend_from_slice(&[0xAD, 0xDE]);
            let pidl_garbage = build_fs_pidl_with_hidden_ids(
                "garbage.bin",
                &[(IDLHID_FILE_UPDATE_INFORMATION, &blob_garbage)],
                false,
            );
            let mut item_garbage: *mut c_void = null_mut();
            assert_eq!(
                SHCreateItemFromIDList(
                    pidl_garbage.as_ptr(),
                    IID_IShellItem.to_bytes().as_ptr(),
                    &mut item_garbage,
                ),
                S_OK
            );
            let mut cid: usize = 0;
            assert_eq!(
                GetCachedFileUpdateInformation(item_garbage, &mut cid, null_mut()),
                HRESULT_INVALID_DATA
            );
            com_call_release(item_garbage);

            // 3. 0xBEEF0023 on an earlier parent SHITEMID (not last item) -> ERROR_NOT_FOUND.
            let blob = serialize_named_props(&[
                ("ContentId", Some("parent-cid"), None),
                ("AppId", Some("parent-aid"), None),
            ]);
            let mut parent_only = build_fs_pidl_with_hidden_ids(
                "folder",
                &[(IDLHID_FILE_UPDATE_INFORMATION, &blob)],
                true,
            );
            // Strip trailing 0x0000 terminator, append a plain leaf SHITEMID with no hidden IDs.
            parent_only.truncate(parent_only.len() - 2);
            let mut leaf = vec![0u8; 24];
            leaf[0..2].copy_from_slice(&(24u16).to_le_bytes());
            leaf[2] = 0x32;
            leaf[14..23].copy_from_slice(b"PLAIN.TX\0");
            parent_only.extend_from_slice(&leaf);
            parent_only.extend_from_slice(&0u16.to_le_bytes());
            let mut parent_obj = MockPersistObj {
                vtbl: mock_persist_vtable(),
                refs: 1,
                accept_iid: IID_IPersistIDList,
                pidl_bytes: parent_only,
                return_null_pidl: false,
                get_hr: S_OK,
                protect_target: null_mut(),
                reenter_depth: 0,
                reenter_last_hr: S_OK,
                reenter_self: false,
            };
            assert_eq!(
                GetCachedFileUpdateInformation(
                    &mut parent_obj as *mut _ as *mut c_void,
                    &mut cid,
                    null_mut(),
                ),
                HRESULT_ERROR_NOT_FOUND
            );
            assert_eq!(parent_obj.refs, 1);

            // 4. IFolderView -> GetFolder(IID_IShellFolder) -> IPersistIDList positive path.
            #[repr(C)]
            struct MockFolderView {
                vtbl: *const usize,
                refs: u32,
                folder: *mut MockPersistObj,
            }
            unsafe extern "win64" fn fv_qi(
                this: *mut c_void,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                ppv.write_unaligned(null_mut());
                let iid = riid.read_unaligned();
                if iid == IID_IUnknown || iid == IID_IFOLDER_VIEW {
                    let obj = &mut *(this as *mut MockFolderView);
                    obj.refs += 1;
                    ppv.write_unaligned(this);
                    S_OK
                } else {
                    E_NOINTERFACE
                }
            }
            unsafe extern "win64" fn fv_addref(this: *mut c_void) -> u32 {
                let obj = &mut *(this as *mut MockFolderView);
                obj.refs += 1;
                obj.refs
            }
            unsafe extern "win64" fn fv_release(this: *mut c_void) -> u32 {
                let obj = &mut *(this as *mut MockFolderView);
                obj.refs = obj.refs.saturating_sub(1);
                obj.refs
            }
            unsafe extern "win64" fn fv_get_folder(
                this: *mut c_void,
                riid: *const Guid,
                ppv: *mut *mut c_void,
            ) -> HRESULT {
                ppv.write_unaligned(null_mut());
                if riid.read_unaligned() != IID_ISHELL_FOLDER {
                    return E_NOINTERFACE;
                }
                let obj = &mut *(this as *mut MockFolderView);
                (*obj.folder).refs += 1;
                ppv.write_unaligned(obj.folder.cast());
                S_OK
            }
            static FV_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
            let fv_vtbl = register_vtable_once(&FV_VTBL, || {
                [
                    fv_qi as *const () as usize,
                    fv_addref as *const () as usize,
                    fv_release as *const () as usize,
                    mock_stub as *const () as usize,
                    mock_stub as *const () as usize,
                    fv_get_folder as *const () as usize,
                ]
            });

            let mut folder_obj = MockPersistObj {
                vtbl: mock_persist_vtable(),
                refs: 1,
                accept_iid: IID_IPersistIDList,
                pidl_bytes: build_fs_pidl_with_hidden_ids(
                    "view.txt",
                    &[(IDLHID_FILE_UPDATE_INFORMATION, &blob)],
                    true,
                ),
                return_null_pidl: false,
                get_hr: S_OK,
                protect_target: null_mut(),
                reenter_depth: 0,
                reenter_last_hr: S_OK,
                reenter_self: false,
            };
            let mut view_obj = MockFolderView {
                vtbl: fv_vtbl,
                refs: 1,
                folder: &mut folder_obj,
            };
            let mut aid: usize = 0;
            assert_eq!(
                GetCachedFileUpdateInformation(
                    &mut view_obj as *mut _ as *mut c_void,
                    &mut cid,
                    &mut aid,
                ),
                S_OK
            );
            assert_eq!(hstring_to_string(cid), "parent-cid");
            assert_eq!(hstring_to_string(aid), "parent-aid");
            assert_eq!(WindowsDeleteString(cid), S_OK);
            assert_eq!(WindowsDeleteString(aid), S_OK);
            assert_eq!(view_obj.refs, 1);
            assert_eq!(folder_obj.refs, 1);
        }
    }
}
