//! Verified guest-local Win64 `windows.storage.dll` ordinal `#898` (`SHCreateLinksEx`)
//! replacing the Wine 12 stub row (`898 stub @`) in `db/wine12_exports.tsv`:
//!
//! - Retail Windows 11 x64 `windows.storage.dll`
//!   (SHA-256 `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`,
//!   ImageBase `0x180000000`, ordinal `#898` unnamed export at RVA `0x581580`, matching
//!   public `Windows.Storage.pdb` S_PUB32 `SHCreateLinksEx`; internal caller
//!   `CFSFolder::_CreateFileLinks(HWND, IUnknown *, IDataObject *, PCWSTR, DWORD)` at
//!   RVA `0x4ecf18`; `#172` `SHCreateLinks` at RVA `0x581550` delegates directly to
//!   `SHCreateLinksEx(hwnd, NULL, pszDir, pDataObj, uFlags, NULL, 0)`).
//! - Historical ordinal audit (zero conflicting ordinal reuse):
//!   - Windows XP SP3 and Windows Server 2003 `shell32.dll` (max ordinal `756`): `#898` absent.
//!   - Windows 7 x64 `shell32.dll` (max ordinal `943`): `#898` RVA `0x24d630` = `SHCreateLinksEx`
//!     with the identical 7-argument ABI (`#172` RVA `0x24d600` delegates to `#898`).
//!   - Windows 10/11 x64 `shell32.dll` (max ordinal `2002`): `#898` RVA `0x214f40` is a
//!     delay-load forwarder thunk to `windows.storage.dll!#898` (`SHCreateLinksEx`).
//!
//! # Verified Win64 ABI & behavioral semantics
//! ```c
//! HRESULT WINAPI SHCreateLinksEx(
//!     HWND              hwnd,       // rcx: owner window (only used for interactive retry UI)
//!     IUnknown         *punkSite,   // rdx: optional site (ignored in SHCreateLinksEx body)
//!     PCWSTR            pszDir,     // r8 : destination directory (NULL treated as L"")
//!     IDataObject      *pDataObj,   // r9 : source selection carrying CFSTR_SHELLIDLIST (CIDA)
//!     UINT              fFlags,     // [rsp+0x28]: SHCLF_* flags (0x0001..=0x0100)
//!     PIDLIST_ABSOLUTE *ppidl,      // [rsp+0x30]: optional output array of cLinks PIDLs
//!     UINT              cLinks      // [rsp+0x38]: element count; must equal CIDA.cidl when ppidl != NULL
//! );
//! ```
//! - Extracts `CFSTR_SHELLIDLIST` (`Shell IDList Array` / `CIDA`) via `IDataObject::GetData`
//!   with `DVASPECT_CONTENT`, `lindex = -1`, `TYMED_HGLOBAL`, combining `aoffset[0]` (parent
//!   PIDL) and each `aoffset[1 + i]` (child PIDL) with bounded unaligned reads into private
//!   owned `Vec<u8>` absolute PIDLs.
//! - Copies `pszDir` (or `L""` when `NULL`) into a `MAX_PATH` (260-WCHAR) buffer, returning
//!   `STRSAFE_E_INSUFFICIENT_BUFFER` (`0x8007007A`) on overflow.
//! - If `ppidl != NULL`, enforces `cLinks == CIDA.cidl` (`E_INVALIDARG`).
//! - Computes effective flags: when `SHCLF_CREATEONDESKTOP` (`0x02`) is clear, forces
//!   `SHCLF_USETARGETDIR` (`0x04`). When `SHCLF_USETARGETDIR` is clear (`0x02` without `0x04`),
//!   targets `FOLDERID_Desktop`; otherwise targets `pszDir` (never silently redirecting to
//!   Desktop in non-interactive execution).
//! - For each item, computes the canonical link filename via `SHGetNewLinkInfoW`, drives the
//!   real COM Shell link implementation (`CLSID_ShellLink`, `CLSID_InternetShortcut` for
//!   `0x100`, or `CLSID_FolderShortcut` for `0x08` on folders) through `SHCoCreateInstance`
//!   (honoring guest `CoRegisterClassObject` factories before the built-in `CLSID_ShellLink`
//!   COM server), applies `IShellLinkDataList` flags (`SLDF_ENABLE_TARGET_METADATA` unless
//!   `0x20`; `SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING` when `0x80`), sets target IDList/path
//!   and working directory (parent directory for regular filesystem files), persists through
//!   `IPersistFile::Save` / `GetCurFile` (or bounded non-destructive copy when `fMustCopy` is
//!   set for an existing `.lnk` target), and commits the entire batch transactionally and
//!   non-destructively under the VFS via `kernel32::file::staging::Slot` (`RENAME_EXCL`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::com::{guid, Guid};
use crate::kernel32::file::{
    staging::{capture_creation, Slot, Temporary},
    GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::{GlobalLock, GlobalSize, GlobalUnlock};
use crate::misc::combase::interface;
use crate::misc::ole32::{CoTaskMemFree, ReleaseStgMedium};
use crate::misc::shell32;
use crate::strings::to_wide_z;
use crate::teb::last_error;
use crate::types::{
    err, BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE,
    HRESULT, HWND, LPCWSTR, LPWSTR, S_OK, TRUE,
};
use crate::user32::misc::RegisterClipboardFormatW;

// Verified COM CLSIDs & IIDs from windows.storage.dll .rdata & public SDK.
const CLSID_SHELL_LINK: Guid = guid("00021401-0000-0000-c000-000000000046");
const CLSID_INTERNET_SHORTCUT: Guid = guid("fbf23b40-e3f0-101b-8488-00aa003e56f8");
const CLSID_FOLDER_SHORTCUT: Guid = guid("0afaced1-e828-11d1-9187-b532f1e9575d");
const FOLDERID_DESKTOP: Guid = guid("b4bfcc3a-db2c-424c-b029-7fe99a87c641");

const IID_ISHELL_LINK_W: Guid = guid("000214f9-0000-0000-c000-000000000046");
const IID_ISHELL_LINK_DATA_LIST: Guid = guid("45e2b4ae-b1c3-11d0-b92f-00a0c90312e1");
const IID_IPERSIST_FILE: Guid = guid("0000010b-0000-0000-c000-000000000046");

// SHCreateLinksEx / CreateLinkToPidl flags verified from windows.storage.dll 0x581580 & 0x1bae30.
const SHCLF_PREFIXNAME: u32 = 0x0001;
const SHCLF_CREATEONDESKTOP: u32 = 0x0002;
const SHCLF_USETARGETDIR: u32 = 0x0004;
const SHCLF_CREATEFOLDERSHORTCUT: u32 = 0x0008;
const SHCLF_NOUNIQUE: u32 = 0x0010;
const SHCLF_NOTARGETMETADATA: u32 = 0x0020;
const SHCLF_NOLOCNAME: u32 = 0x0040;
const SHCLF_DISABLEKNOWNFOLDERTRACKING: u32 = 0x0080;
const SHCLF_USEINTERNETSHORTCUT: u32 = 0x0100;
const SHCLF_ALL_KNOWN: u32 = 0x01FF;

// SHGetNewLinkInfoW flags (shellapi.h & windows.storage.dll 0x1bb34c).
const SHGNLI_PIDL: u32 = 0x0001;
const SHGNLI_PREFIXNAME: u32 = 0x0002;
const SHGNLI_NOUNIQUE: u32 = 0x0004;
const SHGNLI_NOLNK: u32 = 0x0008;
const SHGNLI_NOLOCNAME: u32 = 0x0010;
const SHGNLI_USEURLEXT: u32 = 0x0020;

// SHELL_LINK_DATA_FLAGS set by CreateLinkToPidl (0x1801bb30e & 0x1801bb1d1).
const SLDF_ENABLE_TARGET_METADATA: u32 = 0x0008_0000;
const SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING: u32 = 0x0020_0000;

const KF_FLAG_CREATE: u32 = 0x0000_8000;
const TYMED_HGLOBAL: u32 = 1;
const SHCNE_CREATE: i32 = 0x0000_0002;
const SHCNE_UPDATEITEM: i32 = 0x0000_2000;
const SHCNF_PATHW: u32 = 0x0005;
const SHCNF_FLUSH: u32 = 0x1000;

const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const ERROR_DIRECTORY: u32 = 267;

const STRSAFE_E_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as HRESULT;
const DV_E_FORMATETC: HRESULT = 0x8004_0064u32 as HRESULT;
const DV_E_TYMED: HRESULT = 0x8004_0069u32 as HRESULT;

const MAX_PATH_CHARS: usize = 260;
const MAX_CIDA_BYTES: usize = 16 * 1024 * 1024;
const MAX_LINKS: usize = 4096;
const MAX_PIDL_BYTES: usize = u16::MAX as usize;
const MAX_LINK_BYTES: usize = 4 * 1024 * 1024;
const MAX_UNIQUE_ATTEMPTS: u32 = 1000;

static STAGE_SERIAL: AtomicU64 = AtomicU64::new(1);

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

#[inline]
fn last_failure_hr() -> HRESULT {
    match last_error() {
        0 => E_FAIL,
        code => hresult_from_win32(code),
    }
}

/// Owned COM interface pointer that validates slot 2 (`Release`) on adoption
/// and revalidates before every call and on drop.
struct CheckedComPtr(*mut c_void);

impl CheckedComPtr {
    unsafe fn adopt(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_NOINTERFACE);
        }
        interface::method(raw, 2)?;
        Ok(Self(raw))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    unsafe fn call_slot(&self, slot: usize, a1: u64, a2: u64, a3: u64) -> Result<HRESULT, HRESULT> {
        let target = interface::method(self.0, slot)?;
        Ok(crate::call_guest8(target, self.0 as u64, a1, a2, a3, 0, 0, 0, 0) as HRESULT)
    }

    unsafe fn query_interface(&self, iid: &Guid) -> Result<Self, HRESULT> {
        let mut out: *mut c_void = null_mut();
        let hr = self.call_slot(0, iid as *const Guid as u64, (&raw mut out) as u64, 0)?;
        if hr < 0 {
            return Err(hr);
        }
        Self::adopt(out)
    }
}

impl Drop for CheckedComPtr {
    fn drop(&mut self) {
        unsafe {
            let _ = self.call_slot(2, 0, 0, 0);
        }
    }
}

/// RAII wrapper ensuring `GlobalUnlock` runs before `ReleaseStgMedium`.
struct GlobalLockGuard(HANDLE);

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        unsafe {
            GlobalUnlock(self.0);
        }
    }
}

/// RAII wrapper ensuring a retrieved `STGMEDIUM` is always released cleanly
/// with callback validation on `pUnkForRelease`.
struct StgMediumGuard {
    medium: [u64; 3],
    active: bool,
}

impl StgMediumGuard {
    fn new() -> Self {
        Self {
            medium: [0u64; 3],
            active: false,
        }
    }

    fn arm(&mut self) {
        self.active = true;
    }

    fn tymed(&self) -> u32 {
        self.medium[0] as u32
    }

    fn hglobal(&self) -> HANDLE {
        self.medium[1] as HANDLE
    }
}

impl Drop for StgMediumGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        unsafe {
            let punk = self.medium[2] as *mut c_void;
            if !punk.is_null() && interface::method(punk, 2).is_err() {
                // Corrupt pUnkForRelease vtable: zero it so ReleaseStgMedium does not jump
                // through an invalid function pointer, while avoiding freeing guest-owned memory.
                self.medium[2] = 0;
                self.medium[1] = 0;
            }
            ReleaseStgMedium(self.medium.as_mut_ptr().cast());
        }
    }
}

/// RAII guard for freeing pre-allocated output PIDLs on rollback.
struct PidlListGuard(Vec<*mut u8>);

impl PidlListGuard {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn push(&mut self, pidl: *mut u8) {
        self.0.push(pidl);
    }

    fn into_inner(mut self) -> Vec<*mut u8> {
        std::mem::take(&mut self.0)
    }
}

impl Drop for PidlListGuard {
    fn drop(&mut self) {
        unsafe {
            for pidl in self.0.drain(..) {
                shell32::ILFree(pidl);
            }
        }
    }
}

/// RAII guard removing a freshly-created staging file produced by `IPersistFile::Save`
/// if an error occurs before its bytes are transferred into a `staging::Temporary`.
struct StageFileGuard(Option<Slot>);

impl Drop for StageFileGuard {
    fn drop(&mut self) {
        if let Some(slot) = self.0.take() {
            let _ = slot.remove();
        }
    }
}

struct StagedLink {
    dest_slot: Slot,
    temp: Temporary,
    final_path: String,
}

// ---------------------------------------------------------------------------
// Bounded unaligned CIDA (CFSTR_SHELLIDLIST) extraction
// ---------------------------------------------------------------------------

#[inline]
unsafe fn read_u16_checked(base: *const u8, size: usize, off: usize) -> Option<u16> {
    if off.checked_add(2)? > size {
        return None;
    }
    Some(base.add(off).cast::<u16>().read_unaligned())
}

#[inline]
unsafe fn read_u32_checked(base: *const u8, size: usize, off: usize) -> Option<u32> {
    if off.checked_add(4)? > size {
        return None;
    }
    Some(base.add(off).cast::<u32>().read_unaligned())
}

/// Walks a `SHITEMID` chain inside `[offset, size)` with strict unaligned reads
/// and explicit bounds, returning an owned private copy including the 2-byte NUL
/// terminator.
unsafe fn read_bounded_pidl(
    base: *const u8,
    size: usize,
    offset: usize,
) -> Result<Vec<u8>, HRESULT> {
    let mut pos = offset;
    loop {
        let cb = read_u16_checked(base, size, pos).ok_or(E_INVALIDARG)? as usize;
        if cb == 0 {
            let total = pos
                .checked_sub(offset)
                .and_then(|n| n.checked_add(2))
                .ok_or(E_INVALIDARG)?;
            if total > MAX_PIDL_BYTES {
                return Err(E_OUTOFMEMORY);
            }
            let mut out = Vec::new();
            out.try_reserve_exact(total).map_err(|_| E_OUTOFMEMORY)?;
            out.resize(total, 0);
            std::ptr::copy_nonoverlapping(base.add(offset), out.as_mut_ptr(), total);
            return Ok(out);
        }
        if cb < 2 {
            return Err(E_INVALIDARG);
        }
        pos = pos.checked_add(cb).ok_or(E_INVALIDARG)?;
        if pos >= size || pos - offset > MAX_PIDL_BYTES {
            return Err(E_INVALIDARG);
        }
    }
}

/// Queries `p_data_obj` for `CFSTR_SHELLIDLIST` (`Shell IDList Array`) and
/// snapshots every combined absolute PIDL (`ILCombine(aoffset[0], aoffset[1+i])`)
/// into private owned `Vec<u8>` buffers while holding `medium_guard` for release
/// on exit.
unsafe fn extract_cida_pidls(
    p_data_obj: *mut c_void,
    medium_guard: &mut StgMediumGuard,
) -> Result<Vec<Vec<u8>>, HRESULT> {
    if p_data_obj.is_null() {
        return Err(E_INVALIDARG);
    }
    interface::method(p_data_obj, 3)?;

    let cf_name = to_wide_z("Shell IDList Array");
    let cf = RegisterClipboardFormatW(cf_name.as_ptr()) as u16;
    if cf == 0 {
        return Err(DV_E_FORMATETC);
    }

    // Win64 FORMATETC (32 bytes): { cfFormat, ptd=NULL, dwAspect=DVASPECT_CONTENT(1),
    // lindex=-1, tymed=TYMED_HGLOBAL(1) }, matching windows.storage.dll 0x180248429..0x18024845e.
    let fe: [u64; 4] = [cf as u64, 0, 0xFFFF_FFFF_0000_0001u64, TYMED_HGLOBAL as u64];

    let target = interface::method(p_data_obj, 3)?;
    let hr = crate::call_guest8(
        target,
        p_data_obj as u64,
        fe.as_ptr() as u64,
        medium_guard.medium.as_mut_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    medium_guard.arm();

    if medium_guard.tymed() != TYMED_HGLOBAL || medium_guard.hglobal().is_null() {
        return Err(DV_E_TYMED);
    }

    let hglobal = medium_guard.hglobal();
    let size = GlobalSize(hglobal);
    if size < 8 {
        return Err(E_INVALIDARG);
    }
    if size > MAX_CIDA_BYTES {
        return Err(E_OUTOFMEMORY);
    }

    let base = GlobalLock(hglobal).cast::<u8>();
    if base.is_null() {
        return Err(last_failure_hr());
    }
    let _unlock_guard = GlobalLockGuard(hglobal);

    if !shell32::accessible(base, size, false) {
        return Err(E_POINTER);
    }

    let cidl = read_u32_checked(base, size, 0).ok_or(E_INVALIDARG)? as usize;
    if cidl > MAX_LINKS {
        return Err(E_OUTOFMEMORY);
    }
    if cidl == 0 {
        return Ok(Vec::new());
    }

    let header_size = cidl
        .checked_add(2)
        .and_then(|n| n.checked_mul(4))
        .ok_or(E_INVALIDARG)?;
    if header_size > size {
        return Err(E_INVALIDARG);
    }

    let parent_off = read_u32_checked(base, size, 4).ok_or(E_INVALIDARG)? as usize;
    if parent_off < header_size || parent_off >= size {
        return Err(E_INVALIDARG);
    }
    let parent_pidl = read_bounded_pidl(base, size, parent_off)?;
    let parent_prefix = &parent_pidl[..parent_pidl.len() - 2];

    let mut items = Vec::new();
    items.try_reserve_exact(cidl).map_err(|_| E_OUTOFMEMORY)?;
    let mut total_bytes = 0usize;

    for i in 0..cidl {
        let child_off = read_u32_checked(base, size, 8 + i * 4).ok_or(E_INVALIDARG)? as usize;
        if child_off < header_size || child_off >= size {
            return Err(E_INVALIDARG);
        }
        let child_pidl = read_bounded_pidl(base, size, child_off)?;
        let combined_len = parent_prefix
            .len()
            .checked_add(child_pidl.len())
            .ok_or(E_OUTOFMEMORY)?;
        if combined_len > MAX_PIDL_BYTES {
            return Err(E_OUTOFMEMORY);
        }
        total_bytes = total_bytes.checked_add(combined_len).ok_or(E_OUTOFMEMORY)?;
        if total_bytes > MAX_CIDA_BYTES {
            return Err(E_OUTOFMEMORY);
        }

        let mut combined = Vec::new();
        combined
            .try_reserve_exact(combined_len)
            .map_err(|_| E_OUTOFMEMORY)?;
        combined.extend_from_slice(parent_prefix);
        combined.extend_from_slice(&child_pidl);
        items.push(combined);
    }

    Ok(items)
}

// ---------------------------------------------------------------------------
// Path, destination directory, and unique link naming helpers
// ---------------------------------------------------------------------------

unsafe fn read_optional_dir_w(psz_dir: LPCWSTR) -> Result<String, HRESULT> {
    if psz_dir.is_null() {
        return Ok(String::new());
    }
    match shell32::checked_units(psz_dir, MAX_PATH_CHARS) {
        Ok(units) if units.len() < MAX_PATH_CHARS => String::from_utf16(&units)
            .map_err(|_| hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION)),
        Ok(_) => Err(STRSAFE_E_INSUFFICIENT_BUFFER),
        Err(err::ERROR_NOACCESS) => Err(E_POINTER),
        Err(code) => Err(hresult_from_win32(code)),
    }
}

fn join_dir_leaf(dir: &str, leaf: &str) -> String {
    if dir.ends_with('\\') {
        format!("{dir}{leaf}")
    } else {
        format!(r"{dir}\{leaf}")
    }
}

fn parent_dir_of_file(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let (parent, _) = trimmed.rsplit_once(['\\', '/'])?;
    if parent.is_empty() {
        return None;
    }
    if parent.len() == 2 && parent.as_bytes()[1] == b':' {
        Some(format!(r"{parent}\"))
    } else {
        Some(parent.to_string())
    }
}

fn split_dir_leaf(path: &str) -> Option<(String, &str)> {
    let (dir, leaf) = path.rsplit_once('\\')?;
    if leaf.is_empty() {
        return None;
    }
    let norm_dir = if dir.len() == 2 && dir.as_bytes()[1] == b':' {
        format!(r"{dir}\")
    } else {
        dir.to_string()
    };
    Some((norm_dir, leaf))
}

fn same_win_dir(a: &str, b: &str) -> bool {
    let na = crate::path::absolute(a);
    let nb = crate::path::absolute(b);
    na.trim_end_matches('\\')
        .eq_ignore_ascii_case(nb.trim_end_matches('\\'))
}

/// Resolves and validates the target directory under the guest VFS.
/// Rejects symlinks, non-directories, UNC paths, and protected roots.
unsafe fn resolve_dest_dir(dir_input: &str, eff_flags: u32) -> Result<String, HRESULT> {
    let raw_dir = if eff_flags & SHCLF_USETARGETDIR == 0 {
        let mut desktop_ptr: LPWSTR = null_mut();
        let hr = shell32::SHGetKnownFolderPath(
            FOLDERID_DESKTOP.to_bytes().as_ptr(),
            KF_FLAG_CREATE,
            null_mut(),
            &mut desktop_ptr,
        );
        if hr < 0 {
            return Err(hr);
        }
        if desktop_ptr.is_null() {
            return Err(E_FAIL);
        }
        let read_res = match shell32::checked_units(desktop_ptr, MAX_PATH_CHARS) {
            Ok(units) if units.len() < MAX_PATH_CHARS => String::from_utf16(&units)
                .map_err(|_| hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION)),
            Ok(_) => Err(STRSAFE_E_INSUFFICIENT_BUFFER),
            Err(code) => Err(hresult_from_win32(code)),
        };
        CoTaskMemFree(desktop_ptr.cast());
        read_res?
    } else {
        if dir_input.is_empty() {
            // Matches _CreateLinkRetryDesktop 0x180580f45..0x180580fd0 without interactive UI.
            return Err(E_FAIL);
        }
        dir_input.to_string()
    };

    if raw_dir.is_empty()
        || raw_dir.contains('%')
        || raw_dir.starts_with(r"\\")
        || crate::path::is_unc_path(&raw_dir)
    {
        return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
    }

    let norm = crate::path::absolute(&raw_dir);
    let norm = if norm.len() > 3 {
        norm.trim_end_matches('\\').to_string()
    } else {
        norm
    };
    if norm.as_bytes().get(1..3) != Some(b":\\") || norm[2..].contains([':', '?', '*']) {
        return Err(hresult_from_win32(err::ERROR_INVALID_NAME));
    }
    if norm.encode_utf16().count() >= MAX_PATH_CHARS {
        return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
    }

    let host = shell32::checked_host(&norm, false).map_err(hresult_from_win32)?;
    match host.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => Err(hresult_from_win32(err::ERROR_ACCESS_DENIED)),
        Ok(meta) if !meta.is_dir() => Err(hresult_from_win32(ERROR_DIRECTORY)),
        Ok(_) => Ok(norm),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(hresult_from_win32(err::ERROR_PATH_NOT_FOUND))
        }
        Err(_) => Err(hresult_from_win32(err::ERROR_ACCESS_DENIED)),
    }
}

/// Computes a verified, non-existent destination `Slot` in `dest_dir` for one link item,
/// respecting `SHCLF_NOUNIQUE` (never overwriting an existing file) and deduplicating
/// against earlier planned names in the same batch.
fn reserve_unique_dest_slot(
    dest_dir: &str,
    initial_candidate: &str,
    no_unique: bool,
    planned: &mut HashSet<String>,
) -> Result<(String, Slot), HRESULT> {
    let initial_abs = crate::path::absolute(initial_candidate);
    let (cand_dir, cand_leaf) =
        split_dir_leaf(&initial_abs).ok_or(hresult_from_win32(err::ERROR_INVALID_NAME))?;
    if !same_win_dir(&cand_dir, dest_dir) {
        return Err(hresult_from_win32(err::ERROR_ACCESS_DENIED));
    }

    let first_path = join_dir_leaf(dest_dir, cand_leaf);
    if first_path.encode_utf16().count() >= MAX_PATH_CHARS {
        return Err(hresult_from_win32(ERROR_FILENAME_EXCED_RANGE));
    }

    let first_key = first_path.to_ascii_lowercase();
    if !planned.contains(&first_key) {
        let slot = Slot::destination(&first_path).map_err(hresult_from_win32)?;
        if !slot.exists() {
            planned.insert(first_key);
            return Ok((first_path, slot));
        }
    }

    if no_unique {
        return Err(hresult_from_win32(err::ERROR_ALREADY_EXISTS));
    }

    let (stem, ext) = match cand_leaf.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (cand_leaf, String::new()),
    };

    for n in 2..=MAX_UNIQUE_ATTEMPTS {
        let leaf = format!("{stem} ({n}){ext}");
        let candidate = join_dir_leaf(dest_dir, &leaf);
        if candidate.encode_utf16().count() >= MAX_PATH_CHARS {
            return Err(hresult_from_win32(ERROR_FILENAME_EXCED_RANGE));
        }
        let key = candidate.to_ascii_lowercase();
        if planned.contains(&key) {
            continue;
        }
        let slot = Slot::destination(&candidate).map_err(hresult_from_win32)?;
        if !slot.exists() {
            planned.insert(key);
            return Ok((candidate, slot));
        }
    }

    Err(hresult_from_win32(err::ERROR_ALREADY_EXISTS))
}

/// Allocates a unique non-existent staging path inside `dest_dir` for `IPersistFile::Save`
/// to write into, preserving the link extension while never colliding with existing files
/// or planned batch destinations.
fn pick_stage_path(
    dest_dir: &str,
    ext: &str,
    planned: &HashSet<String>,
) -> Result<String, HRESULT> {
    let pid = std::process::id() & 0xFFFF;
    for _ in 0..256 {
        let seq = STAGE_SERIAL.fetch_add(1, Ordering::Relaxed) & 0xFFFF_FFFF;
        let stem = format!("~s{pid:x}_{seq:x}");
        let leaf = format!("{stem}{ext}");
        let full = join_dir_leaf(dest_dir, &leaf);
        if full.encode_utf16().count() >= MAX_PATH_CHARS {
            return Err(hresult_from_win32(ERROR_FILENAME_EXCED_RANGE));
        }
        if planned.contains(&full.to_ascii_lowercase()) {
            continue;
        }
        let probe = Slot::destination(&full).map_err(hresult_from_win32)?;
        if !probe.exists() {
            return Ok(full);
        }
    }
    Err(hresult_from_win32(err::ERROR_FILE_EXISTS))
}

// ---------------------------------------------------------------------------
// COM ShellLink configuration and staging (mirroring CreateLinkToPidl 0x1bae30)
// ---------------------------------------------------------------------------

/// Mirrors `SetLinkFlags` (`windows.storage.dll` `0x1800b5a90`): queries
/// `IID_IShellLinkDataList`, reads current flags (slot 6), and updates bits in
/// `mask` via `SetFlags` (slot 7). Non-fatal if `IShellLinkDataList` is absent.
unsafe fn set_link_flags(psl: &CheckedComPtr, flags: u32, mask: u32) {
    if mask == 0 {
        return;
    }
    let Ok(dl) = psl.query_interface(&IID_ISHELL_LINK_DATA_LIST) else {
        return;
    };
    let mut old_flags: DWORD = 0;
    if dl
        .call_slot(6, (&mut old_flags as *mut DWORD) as u64, 0, 0)
        .is_ok_and(|hr| hr >= 0)
    {
        let new_flags = (old_flags & !mask) | (flags & mask);
        let _ = dl.call_slot(7, new_flags as u64, 0, 0);
    }
}

/// Computes `SHGetNewLinkInfoW` flags matching `CreateLinkToPidl` (`0x1801baef0..0x1801baf7b`).
fn compute_gnli_flags(item_flags: u32) -> u32 {
    let mut gnli = SHGNLI_PIDL
        | if item_flags & SHCLF_PREFIXNAME != 0 {
            SHGNLI_PREFIXNAME
        } else {
            0
        };
    if item_flags & SHCLF_CREATEFOLDERSHORTCUT != 0 {
        gnli |= SHGNLI_NOLNK;
    }
    if item_flags & SHCLF_USEINTERNETSHORTCUT != 0 {
        // Retail 0x1801bb231: and ecx, -0xb; or ecx, 0x20 (clears PREFIXNAME|NOLNK, sets USEURLEXT).
        gnli = (gnli & !(SHGNLI_PREFIXNAME | SHGNLI_NOLNK)) | SHGNLI_USEURLEXT;
    }
    if item_flags & SHCLF_NOUNIQUE != 0 {
        gnli |= SHGNLI_NOUNIQUE;
    }
    if item_flags & SHCLF_NOLOCNAME != 0 {
        gnli |= SHGNLI_NOLOCNAME;
    }
    gnli
}

/// Stages one link item into a `(Slot, Temporary, final_path)` tuple without
/// committing anything to the final path yet.
unsafe fn stage_link_for_pidl(
    abs_pidl: &[u8],
    dest_dir: &str,
    eff_flags: u32,
    planned: &mut HashSet<String>,
) -> Result<StagedLink, HRESULT> {
    let mut target_buf = [0u16; MAX_PATH_CHARS];
    if shell32::SHGetPathFromIDListW(abs_pidl.as_ptr(), target_buf.as_mut_ptr()) == FALSE {
        return Err(E_INVALIDARG);
    }
    let target_len = target_buf
        .iter()
        .position(|&c| c == 0)
        .ok_or(E_INVALIDARG)?;
    let target_path = String::from_utf16(&target_buf[..target_len])
        .map_err(|_| hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION))?;
    if target_path.is_empty() {
        return Err(E_INVALIDARG);
    }

    let target_w = to_wide_z(&target_path);
    let attrs = GetFileAttributesW(target_w.as_ptr());
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(last_failure_hr());
    }
    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;

    // Retail 0x1801bb1ea: SHCLF_CREATEFOLDERSHORTCUT only applies to folders.
    let item_flags = if is_dir {
        eff_flags
    } else {
        eff_flags & !SHCLF_CREATEFOLDERSHORTCUT
    };

    let gnli_flags = compute_gnli_flags(item_flags);
    let dest_dir_w = to_wide_z(dest_dir);
    let mut link_name_buf = [0u16; MAX_PATH_CHARS];
    let mut must_copy: BOOL = FALSE;

    if shell32::SHGetNewLinkInfoW(
        abs_pidl.as_ptr().cast(),
        dest_dir_w.as_ptr(),
        link_name_buf.as_mut_ptr(),
        &mut must_copy,
        gnli_flags,
    ) == FALSE
    {
        return Err(last_failure_hr());
    }

    let link_name_len = link_name_buf
        .iter()
        .position(|&c| c == 0)
        .ok_or(hresult_from_win32(ERROR_FILENAME_EXCED_RANGE))?;
    let initial_candidate = String::from_utf16(&link_name_buf[..link_name_len])
        .map_err(|_| hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION))?;

    let (final_path, dest_slot) = reserve_unique_dest_slot(
        dest_dir,
        &initial_candidate,
        (item_flags & SHCLF_NOUNIQUE) != 0,
        planned,
    )?;

    // Retail 0x1801baf97..0x1801bb25b: existing .lnk target -> non-destructive bounded copy.
    if must_copy != FALSE {
        let src_slot = Slot::source(&target_path).map_err(hresult_from_win32)?;
        let bytes = src_slot
            .read_all(MAX_LINK_BYTES)
            .map_err(hresult_from_win32)?;
        let temp = dest_slot.temporary("slx").map_err(hresult_from_win32)?;
        temp.write_all(&bytes).map_err(hresult_from_win32)?;
        return Ok(StagedLink {
            dest_slot,
            temp,
            final_path,
        });
    }

    // Retail 0x1801bafa5..0x1801bb113: select CLSID and instantiate via SHCoCreateInstance
    // so guest CoRegisterClassObject factories take precedence over built-in ShellLink.
    let use_folder_shortcut = (item_flags & SHCLF_CREATEFOLDERSHORTCUT) != 0;
    let use_internet_shortcut =
        !use_folder_shortcut && (item_flags & SHCLF_USEINTERNETSHORTCUT) != 0;
    let clsid = if use_folder_shortcut {
        CLSID_FOLDER_SHORTCUT
    } else if use_internet_shortcut {
        CLSID_INTERNET_SHORTCUT
    } else {
        CLSID_SHELL_LINK
    };

    let mut raw_psl: *mut c_void = null_mut();
    let hr_co = shell32::SHCoCreateInstance(
        null(),
        clsid.to_bytes().as_ptr(),
        null_mut(),
        IID_ISHELL_LINK_W.to_bytes().as_ptr(),
        &mut raw_psl,
    );
    if hr_co < 0 {
        return Err(hr_co);
    }
    let psl = CheckedComPtr::adopt(raw_psl)?;

    // Retail 0x1801bafde -> 0x1801bb309: set SLDF_ENABLE_TARGET_METADATA unless 0x20 is set.
    if (item_flags & SHCLF_NOTARGETMETADATA) == 0 {
        set_link_flags(
            &psl,
            SLDF_ENABLE_TARGET_METADATA,
            SLDF_ENABLE_TARGET_METADATA,
        );
    }

    // Retail 0x1801bafe8..0x1801bb126: SetPath (slot 20) for InternetShortcut, else SetIDList (slot 5).
    let hr_bind = if use_internet_shortcut {
        psl.call_slot(20, target_w.as_ptr() as u64, 0, 0)?
    } else {
        psl.call_slot(5, abs_pidl.as_ptr() as u64, 0, 0)?
    };
    if hr_bind < 0 {
        return Err(hr_bind);
    }

    // Retail 0x1801bb188..0x1801bb1c7: for regular filesystem files (not directories),
    // set WorkingDirectory (slot 9) to the target's parent directory.
    if !is_dir {
        if let Some(parent_dir) = parent_dir_of_file(&target_path) {
            let parent_w = to_wide_z(&parent_dir);
            if interface::method(psl.as_ptr(), 9).is_ok() {
                let _ = psl.call_slot(9, parent_w.as_ptr() as u64, 0, 0);
            }
        }
    }

    // Retail 0x1801bb029..0x1801bb049: QueryInterface(IID_IPersistFile).
    let ppf = psl.query_interface(&IID_IPERSIST_FILE)?;

    // Retail 0x1801bb04b -> 0x1801bb1cc: set SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING when 0x80 set.
    if (item_flags & SHCLF_DISABLEKNOWNFOLDERTRACKING) != 0 {
        set_link_flags(
            &psl,
            SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING,
            SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING,
        );
    }

    // Persist through real IPersistFile::Save + GetCurFile into an exclusive staging
    // filename inside dest_dir, then verify & transfer into a `Slot::temporary` so the
    // final destination is never overwritten or partially populated on batch failure.
    let ext = if use_folder_shortcut {
        ""
    } else if use_internet_shortcut {
        ".url"
    } else {
        ".lnk"
    };
    let stage_path = pick_stage_path(dest_dir, ext, planned)?;
    let stage_w = to_wide_z(&stage_path);

    let (result, saved) = capture_creation(&stage_path, || {
        ppf.call_slot(6, stage_w.as_ptr() as u64, TRUE as u64, 0)
    })
    .map_err(hresult_from_win32)?;
    let stage_guard = saved.map(|slot| StageFileGuard(Some(slot)));
    let hr_save = result?;
    if hr_save < 0 {
        return Err(hr_save);
    }

    // Pin exactly the file Save produced before any further guest callbacks.
    // GetCurFile may report a different path, but cannot authorize deletion.
    let mut stage_guard = stage_guard.map_err(hresult_from_win32)?;
    let mut cur_ptr: LPWSTR = null_mut();
    let hr_cur = ppf.call_slot(8, (&mut cur_ptr as *mut LPWSTR) as u64, 0, 0)?;
    if hr_cur < 0 {
        return Err(hr_cur);
    }
    let denied = hresult_from_win32(err::ERROR_ACCESS_DENIED);
    let bytes = crate::misc::combase::malloc::extent(cur_ptr.cast()).ok_or(denied)?;
    let limit = MAX_PATH_CHARS.min(bytes / 2);
    let cur = shell32::checked_units(cur_ptr, limit).ok()
        .filter(|units| !units.is_empty() && units.len() < limit)
        .and_then(|units| String::from_utf16(&units).ok());
    CoTaskMemFree(cur_ptr.cast());
    if hr_cur != S_OK || !cur.is_some_and(|s| s.eq_ignore_ascii_case(&stage_path)) {
        return Err(denied);
    }

    drop(ppf);
    drop(psl);

    let link_bytes = stage_guard
        .0
        .as_ref()
        .unwrap()
        .read_all(MAX_LINK_BYTES)
        .map_err(hresult_from_win32)?;

    let temp = dest_slot.temporary("slx").map_err(hresult_from_win32)?;
    temp.write_all(&link_bytes).map_err(hresult_from_win32)?;

    // Remove staging file cleanly via pinned Slot::remove (never touches symlinks or hardlinks).
    stage_guard
        .0
        .take()
        .unwrap()
        .remove()
        .map_err(hresult_from_win32)?;

    Ok(StagedLink {
        dest_slot,
        temp,
        final_path,
    })
}

/// Rolls back any newly installed link files from an aborted batch commit.
fn rollback_installed_links(installed: Vec<(String, Slot)>) {
    for (_, slot) in installed.into_iter().rev() {
        if let Err(code) = slot.remove() {
            log::warn!("SHCreateLinksEx: could not roll back installed link ({code})");
        }
    }
}

// ---------------------------------------------------------------------------
// Exported ordinal #898: windows.storage.dll!SHCreateLinksEx
// ---------------------------------------------------------------------------

/// `windows.storage.dll` ordinal `#898` (`SHCreateLinksEx`, RVA `0x581580`).
pub(super) unsafe extern "win64" fn sh_create_links_ex(
    _hwnd: HWND,
    _punk_site: *mut c_void,
    psz_dir: LPCWSTR,
    p_data_obj: *mut c_void,
    f_flags: u32,
    ppidl: *mut *mut u8,
    c_links: u32,
) -> HRESULT {
    if f_flags & !SHCLF_ALL_KNOWN != 0 {
        return E_INVALIDARG;
    }

    if !ppidl.is_null() && c_links > 0 {
        if (c_links as usize) > MAX_LINKS {
            return E_INVALIDARG;
        }
        if !shell32::accessible(ppidl, c_links as usize, true) {
            return E_POINTER;
        }
    }

    // Validate psz_dir readability before invoking guest COM callbacks, preserving
    // STRSAFE_E_INSUFFICIENT_BUFFER (0x8007007A) on >= 260-WCHAR inputs.
    let dir_str = match read_optional_dir_w(psz_dir) {
        Ok(s) => s,
        Err(hr) => return hr,
    };

    let mut medium_guard = StgMediumGuard::new();
    let pidls = match extract_cida_pidls(p_data_obj, &mut medium_guard) {
        Ok(v) => v,
        Err(hr) => {
            drop(medium_guard);
            shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
            return hr;
        }
    };

    if !ppidl.is_null() {
        if pidls.len() != c_links as usize {
            drop(medium_guard);
            shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
            return E_INVALIDARG;
        }
        if c_links > 0 {
            if !shell32::accessible(ppidl, c_links as usize, true) {
                drop(medium_guard);
                shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
                return E_POINTER;
            }
            for i in 0..c_links as usize {
                ppidl.add(i).write_unaligned(null_mut());
            }
        }
    }

    if pidls.is_empty() {
        drop(medium_guard);
        shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
        return S_OK;
    }

    // Retail 0x18058165d..0x180581667: when SHCLF_CREATEONDESKTOP is clear, force SHCLF_USETARGETDIR.
    let eff_flags = if (f_flags & SHCLF_CREATEONDESKTOP) == 0 {
        f_flags | SHCLF_USETARGETDIR
    } else {
        f_flags
    };

    let dest_dir = match resolve_dest_dir(&dir_str, eff_flags) {
        Ok(d) => d,
        Err(hr) => {
            drop(medium_guard);
            shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
            return hr;
        }
    };

    // Phase 1: Stage all links through real COM Shell link implementations before
    // installing anything into `dest_dir`, guaranteeing all-or-nothing transactionality.
    let mut planned = HashSet::new();
    let mut staged = Vec::new();
    if staged.try_reserve_exact(pidls.len()).is_err() {
        drop(medium_guard);
        shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
        return E_OUTOFMEMORY;
    }

    for abs_pidl in &pidls {
        match stage_link_for_pidl(abs_pidl, &dest_dir, eff_flags, &mut planned) {
            Ok(item) => staged.push(item),
            Err(hr) => {
                drop(staged);
                drop(medium_guard);
                shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
                return hr;
            }
        }
    }

    // Phase 2: Pre-allocate output PIDLs before committing files so OOM cannot leave
    // partial outputs on disk.
    let mut out_pidls = PidlListGuard::new();
    if !ppidl.is_null() {
        for item in &staged {
            let final_w = to_wide_z(&item.final_path);
            let pidl = shell32::SHSimpleIDListFromPath(final_w.as_ptr());
            if pidl.is_null() {
                drop(out_pidls);
                drop(staged);
                drop(medium_guard);
                shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
                return E_OUTOFMEMORY;
            }
            out_pidls.push(pidl);
        }
        if !shell32::accessible(ppidl, c_links as usize, true) {
            drop(out_pidls);
            drop(staged);
            drop(medium_guard);
            shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
            return E_POINTER;
        }
    }

    // Each install uses RENAME_EXCL. Roll back earlier installs on error.
    let mut installed_paths = Vec::with_capacity(staged.len());
    for item in staged {
        let StagedLink {
            dest_slot,
            temp,
            final_path,
        } = item;
        match dest_slot.install_new(temp) {
            Ok(slot) => installed_paths.push((final_path, slot)),
            Err(code) => {
                rollback_installed_links(installed_paths);
                drop(out_pidls);
                drop(medium_guard);
                shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
                return hresult_from_win32(code);
            }
        }
    }

    // Phase 4: Revalidate output array and publish PIDLs; rollback if unmapped concurrently.
    if !ppidl.is_null() {
        if !shell32::accessible(ppidl, c_links as usize, true) {
            rollback_installed_links(installed_paths);
            drop(out_pidls);
            drop(medium_guard);
            shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
            return E_POINTER;
        }
        for (i, pidl) in out_pidls.into_inner().into_iter().enumerate() {
            ppidl.add(i).write_unaligned(pidl);
        }
    }

    // Phase 5: Emit Shell change notifications and release STGMEDIUM (retail 0x1805816c4..0x1805816db).
    for (path, pin) in installed_paths {
        drop(pin);
        let wide = to_wide_z(&path);
        shell32::SHChangeNotify(SHCNE_CREATE, SHCNF_PATHW, wide.as_ptr().cast(), null());
        shell32::SHChangeNotify(SHCNE_UPDATEITEM, SHCNF_PATHW, wide.as_ptr().cast(), null());
    }
    drop(medium_guard);
    shell32::SHChangeNotify(0, SHCNF_FLUSH, null(), null());
    S_OK
}

// ---------------------------------------------------------------------------
// Native tests (kept strictly at bottom of file for win32-rt/build.rs scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, register_vtable_once, IID_IUnknown};
    use crate::kernel32::memory::{
        GlobalAlloc, GlobalFree, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use crate::misc::ole32::{
        CoCreateInstance, CoInitializeEx, CoRegisterClassObject, CoRevokeClassObject,
        CoTaskMemAlloc, CoUninitialize,
    };
    use crate::path::tests::temp_mount;
    use crate::types::E_NOTIMPL;
    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicU32};
    use std::sync::{Mutex, OnceLock};

    const IID_IDATA_OBJECT: Guid = guid("0000010e-0000-0000-c000-000000000046");
    const IID_ICLASS_FACTORY: Guid = guid("00000001-0000-0000-c000-000000000046");
    const CLSCTX_INPROC_SERVER: u32 = 1;
    const REGCLS_MULTIPLEUSE: u32 = 1;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_STRIDE: usize = 0x4000;

    static COM_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn save_cannot_claim_a_replacement_or_another_threads_file() {
        let mount = temp_mount(r"Q:\LinkCapture213");
        let name = r"Q:\LinkCapture213\item.lnk";
        let file = mount.root.join("item.lnk");
        let (_, saved) = capture_creation(name, || {
            let slot = Slot::destination(name).unwrap();
            let temp = slot.temporary("slx").unwrap();
            temp.write_all(b"original").unwrap();
            slot.install(temp).unwrap();
            fs::rename(&file, mount.root.join("moved.lnk")).unwrap();
            std::thread::spawn(move || {
                let slot = Slot::destination(name).unwrap();
                let temp = slot.temporary("new").unwrap();
                temp.write_all(b"replacement").unwrap();
                slot.install(temp).unwrap();
            })
            .join()
            .unwrap();
        })
        .unwrap();
        assert!(matches!(saved, Err(err::ERROR_ACCESS_DENIED)));
        assert_eq!(fs::read(file).unwrap(), b"replacement");
    }

    #[test]
    fn batch_rollback_does_not_delete_a_replacement_link() {
        let mount = temp_mount(r"Q:\LinkRollback213");
        let name = r"Q:\LinkRollback213\item.lnk";
        let slot = Slot::destination(name).unwrap();
        let temp = slot.temporary("slx").unwrap();
        temp.write_all(b"original").unwrap();
        let installed = slot.install_new(temp).unwrap();
        let file = mount.root.join("item.lnk");
        fs::rename(&file, mount.root.join("moved.lnk")).unwrap();
        fs::write(&file, b"replacement").unwrap();
        rollback_installed_links(vec![(name.to_string(), installed)]);
        assert_eq!(fs::read(file).unwrap(), b"replacement");
    }

    unsafe fn make_data_object(dir: &str, files: &[&str]) -> *mut c_void {
        let dir_w = to_wide_z(dir);
        let parent = shell32::SHSimpleIDListFromPath(dir_w.as_ptr());
        assert!(!parent.is_null());

        let mut fulls = Vec::with_capacity(files.len());
        let mut children: Vec<*const u8> = Vec::with_capacity(files.len());
        for f in files {
            let full_w = to_wide_z(f);
            let full = shell32::SHSimpleIDListFromPath(full_w.as_ptr());
            assert!(!full.is_null());
            let child = shell32::ILFindChild(parent, full);
            assert!(!child.is_null());
            children.push(child.cast_const());
            fulls.push(full);
        }

        let mut obj: *mut c_void = null_mut();
        let hr = shell32::SHCreateDataObject(
            parent,
            children.len() as u32,
            children.as_ptr(),
            null_mut(),
            IID_IDATA_OBJECT.to_bytes().as_ptr(),
            &mut obj,
        );
        for full in fulls {
            shell32::ILFree(full);
        }
        shell32::ILFree(parent);
        assert_eq!(hr, S_OK);
        assert!(!obj.is_null());
        obj
    }

    unsafe fn pidl_to_path(pidl: *const u8) -> String {
        let mut buf = [0u16; MAX_PATH_CHARS];
        assert_ne!(shell32::SHGetPathFromIDListW(pidl, buf.as_mut_ptr()), FALSE);
        let len = buf.iter().position(|&c| c == 0).unwrap();
        String::from_utf16(&buf[..len]).unwrap()
    }

    /// Loads a persisted `.lnk` file through a fresh built-in `CLSID_ShellLink`
    /// (`IPersistFile::Load`) and returns `(target_path, working_dir, link_flags)`.
    unsafe fn inspect_lnk_via_com(lnk_path: &str) -> (String, String, u32) {
        let mut raw_pf: *mut c_void = null_mut();
        assert_eq!(
            CoCreateInstance(
                CLSID_SHELL_LINK.to_bytes().as_ptr(),
                null_mut(),
                CLSCTX_INPROC_SERVER,
                IID_IPERSIST_FILE.to_bytes().as_ptr(),
                &mut raw_pf,
            ),
            S_OK
        );
        let pf = CheckedComPtr::adopt(raw_pf).unwrap();
        let lnk_w = to_wide_z(lnk_path);
        assert_eq!(pf.call_slot(5, lnk_w.as_ptr() as u64, 0, 0).unwrap(), S_OK);

        let sl = pf.query_interface(&IID_ISHELL_LINK_W).unwrap();
        let mut target_pidl: *mut u8 = null_mut();
        assert_eq!(
            sl.call_slot(4, (&mut target_pidl as *mut *mut u8) as u64, 0, 0)
                .unwrap(),
            S_OK
        );
        assert!(!target_pidl.is_null());
        let target_path = pidl_to_path(target_pidl);
        shell32::ILFree(target_pidl);

        let mut work_buf = [0u16; MAX_PATH_CHARS];
        assert_eq!(
            sl.call_slot(8, work_buf.as_mut_ptr() as u64, MAX_PATH_CHARS as u64, 0)
                .unwrap(),
            S_OK
        );
        let wlen = work_buf.iter().position(|&c| c == 0).unwrap();
        let work_dir = String::from_utf16(&work_buf[..wlen]).unwrap();

        let dl = pf.query_interface(&IID_ISHELL_LINK_DATA_LIST).unwrap();
        let mut flags: DWORD = 0;
        assert_eq!(
            dl.call_slot(6, (&mut flags as *mut DWORD) as u64, 0, 0)
                .unwrap(),
            S_OK
        );

        (target_path, work_dir, flags)
    }

    // Minimal custom IDataObject for testing arbitrary raw CIDA bytes & invalid TYMED.
    #[repr(C)]
    struct RawDataObj {
        vtbl: *const usize,
        refs: AtomicU32,
        bytes: Vec<u8>,
        tymed: u32,
        get_hr: HRESULT,
    }

    static RAW_DO_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

    unsafe extern "win64" fn raw_do_qi(
        this: *mut RawDataObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if riid.is_null() {
            return E_INVALIDARG;
        }
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_IDATA_OBJECT {
            (*this).refs.fetch_add(1, Ordering::Relaxed);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn raw_do_add_ref(this: *mut RawDataObj) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn raw_do_release(this: *mut RawDataObj) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn raw_do_get_data(
        this: *mut RawDataObj,
        _fe: *const u8,
        medium: *mut u64,
    ) -> HRESULT {
        let obj = &*this;
        if obj.get_hr < 0 {
            return obj.get_hr;
        }
        if obj.tymed != TYMED_HGLOBAL {
            medium.write_unaligned(obj.tymed as u64);
            medium.add(1).write_unaligned(0);
            medium.add(2).write_unaligned(0);
            return S_OK;
        }
        let hmem = GlobalAlloc(0x0042, obj.bytes.len().max(1));
        if hmem.is_null() {
            return E_OUTOFMEMORY;
        }
        if !obj.bytes.is_empty() {
            let dst = GlobalLock(hmem).cast::<u8>();
            if dst.is_null() {
                GlobalFree(hmem);
                return E_OUTOFMEMORY;
            }
            std::ptr::copy_nonoverlapping(obj.bytes.as_ptr(), dst, obj.bytes.len());
            GlobalUnlock(hmem);
        }
        medium.write_unaligned(obj.tymed as u64);
        medium.add(1).write_unaligned(hmem as u64);
        medium.add(2).write_unaligned(0);
        S_OK
    }

    unsafe fn new_raw_data_obj(bytes: Vec<u8>, tymed: u32, get_hr: HRESULT) -> *mut c_void {
        let vtbl = register_vtable_once(&RAW_DO_VTBL, || {
            [
                raw_do_qi as *const () as usize,
                raw_do_add_ref as *const () as usize,
                raw_do_release as *const () as usize,
                raw_do_get_data as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(RawDataObj {
            vtbl,
            refs: AtomicU32::new(1),
            bytes,
            tymed,
            get_hr,
        }))
        .cast()
    }

    // Custom guest-registered CLSID_ShellLink server verifying CoRegisterClassObject precedence.
    struct MockLinkState {
        set_idlist_calls: AtomicU32,
        set_workdir_calls: AtomicU32,
        set_flags_calls: AtomicU32,
        save_calls: AtomicU32,
        get_cur_calls: AtomicU32,
        last_flags: AtomicU32,
        fail_on_save_call: AtomicU32,
        bad_cur_file: AtomicBool,
        last_workdir: Mutex<String>,
        cur_file: Mutex<String>,
    }

    #[repr(C)]
    struct MockLinkObj {
        vtbl_sl: *const usize,
        vtbl_dl: *const usize,
        vtbl_pf: *const usize,
        refs: AtomicU32,
        state: *mut MockLinkState,
    }

    #[repr(C)]
    struct MockLinkFactory {
        vtbl: *const usize,
        refs: AtomicU32,
        state: *mut MockLinkState,
    }

    static MOCK_SL_VTBL: OnceLock<[usize; 21]> = OnceLock::new();
    static MOCK_DL_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    static MOCK_PF_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    static MOCK_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

    unsafe fn mock_from_face(this: *mut c_void, face_idx: usize) -> *mut MockLinkObj {
        (this as usize - face_idx * std::mem::size_of::<usize>()) as *mut MockLinkObj
    }

    unsafe fn mock_qi_common(
        base: *mut MockLinkObj,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if riid.is_null() {
            return E_INVALIDARG;
        }
        let iid = riid.read_unaligned();
        let ptr = if iid == IID_IUnknown || iid == IID_ISHELL_LINK_W {
            (&raw mut (*base).vtbl_sl).cast::<c_void>()
        } else if iid == IID_ISHELL_LINK_DATA_LIST {
            (&raw mut (*base).vtbl_dl).cast::<c_void>()
        } else if iid == IID_IPERSIST_FILE {
            (&raw mut (*base).vtbl_pf).cast::<c_void>()
        } else {
            return E_NOINTERFACE;
        };
        (*base).refs.fetch_add(1, Ordering::Relaxed);
        ppv.write_unaligned(ptr);
        S_OK
    }

    unsafe fn mock_release_common(base: *mut MockLinkObj) -> u32 {
        let prev = (*base).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(base));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn msl_qi(
        t: *mut c_void,
        r: *const Guid,
        p: *mut *mut c_void,
    ) -> HRESULT {
        mock_qi_common(mock_from_face(t, 0), r, p)
    }
    unsafe extern "win64" fn msl_add(t: *mut c_void) -> u32 {
        let b = mock_from_face(t, 0);
        (*b).refs.fetch_add(1, Ordering::Relaxed) + 1
    }
    unsafe extern "win64" fn msl_rel(t: *mut c_void) -> u32 {
        mock_release_common(mock_from_face(t, 0))
    }
    unsafe extern "win64" fn msl_unimpl(_t: *mut c_void) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn msl_set_idlist(t: *mut c_void, pidl: *const u8) -> HRESULT {
        if pidl.is_null() {
            return E_INVALIDARG;
        }
        let b = mock_from_face(t, 0);
        (*(*b).state)
            .set_idlist_calls
            .fetch_add(1, Ordering::Relaxed);
        S_OK
    }
    unsafe extern "win64" fn msl_set_workdir(t: *mut c_void, dir: LPCWSTR) -> HRESULT {
        let b = mock_from_face(t, 0);
        let st = &*(*b).state;
        st.set_workdir_calls.fetch_add(1, Ordering::Relaxed);
        if !dir.is_null() {
            if let Ok(u) = shell32::checked_units(dir, MAX_PATH_CHARS) {
                if let Ok(s) = String::from_utf16(&u) {
                    *st.last_workdir.lock().unwrap() = s;
                }
            }
        }
        S_OK
    }

    unsafe extern "win64" fn mdl_qi(
        t: *mut c_void,
        r: *const Guid,
        p: *mut *mut c_void,
    ) -> HRESULT {
        mock_qi_common(mock_from_face(t, 1), r, p)
    }
    unsafe extern "win64" fn mdl_add(t: *mut c_void) -> u32 {
        let b = mock_from_face(t, 1);
        (*b).refs.fetch_add(1, Ordering::Relaxed) + 1
    }
    unsafe extern "win64" fn mdl_rel(t: *mut c_void) -> u32 {
        mock_release_common(mock_from_face(t, 1))
    }
    unsafe extern "win64" fn mdl_get_flags(t: *mut c_void, out: *mut DWORD) -> HRESULT {
        let b = mock_from_face(t, 1);
        out.write_unaligned((*(*b).state).last_flags.load(Ordering::Relaxed));
        S_OK
    }
    unsafe extern "win64" fn mdl_set_flags(t: *mut c_void, flags: DWORD) -> HRESULT {
        let b = mock_from_face(t, 1);
        let st = &*(*b).state;
        st.set_flags_calls.fetch_add(1, Ordering::Relaxed);
        st.last_flags.store(flags, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn mpf_qi(
        t: *mut c_void,
        r: *const Guid,
        p: *mut *mut c_void,
    ) -> HRESULT {
        mock_qi_common(mock_from_face(t, 2), r, p)
    }
    unsafe extern "win64" fn mpf_add(t: *mut c_void) -> u32 {
        let b = mock_from_face(t, 2);
        (*b).refs.fetch_add(1, Ordering::Relaxed) + 1
    }
    unsafe extern "win64" fn mpf_rel(t: *mut c_void) -> u32 {
        mock_release_common(mock_from_face(t, 2))
    }
    unsafe extern "win64" fn mpf_save(t: *mut c_void, path: LPCWSTR, _rem: BOOL) -> HRESULT {
        let b = mock_from_face(t, 2);
        let st = &*(*b).state;
        let n = st.save_calls.fetch_add(1, Ordering::Relaxed) + 1;
        let fail_at = st.fail_on_save_call.load(Ordering::Relaxed);
        let units = shell32::checked_units(path, MAX_PATH_CHARS).unwrap();
        let win_path = String::from_utf16(&units).unwrap();
        let slot = Slot::destination(&win_path).unwrap();
        let temp = slot.temporary("test").unwrap();
        temp.write_all(b"CUSTOM_GUEST_LNK_PAYLOAD_213").unwrap();
        slot.install(temp).unwrap();
        if fail_at != 0 && n == fail_at {
            return E_FAIL;
        }
        *st.cur_file.lock().unwrap() = win_path;
        S_OK
    }
    unsafe extern "win64" fn mpf_get_cur(t: *mut c_void, out: *mut LPWSTR) -> HRESULT {
        let b = mock_from_face(t, 2);
        let st = &*(*b).state;
        st.get_cur_calls.fetch_add(1, Ordering::Relaxed);
        let text = if st.bad_cur_file.load(Ordering::Relaxed) {
            // A different extension is not the file Save produced, even
            // with the exact same directory and staging stem.
            let saved = st.cur_file.lock().unwrap();
            format!("{}.other", saved.strip_suffix(".lnk").unwrap())
        } else {
            st.cur_file.lock().unwrap().clone()
        };
        let wide = to_wide_z(&text);
        let mem = CoTaskMemAlloc(wide.len() * 2).cast::<u16>();
        std::ptr::copy_nonoverlapping(wide.as_ptr(), mem, wide.len());
        out.write_unaligned(mem);
        S_OK
    }

    unsafe extern "win64" fn mcf_qi(
        this: *mut MockLinkFactory,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        let iid = riid.read_unaligned();
        if iid == IID_IUnknown || iid == IID_ICLASS_FACTORY {
            (*this).refs.fetch_add(1, Ordering::Relaxed);
            ppv.write_unaligned(this.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mcf_add(this: *mut MockLinkFactory) -> u32 {
        (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }
    unsafe extern "win64" fn mcf_rel(this: *mut MockLinkFactory) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
    }
    unsafe extern "win64" fn mcf_create(
        this: *mut MockLinkFactory,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !outer.is_null() {
            return 0x8004_0110u32 as HRESULT;
        }
        let vtbl_sl = register_vtable_once(&MOCK_SL_VTBL, || {
            [
                msl_qi as *const () as usize,
                msl_add as *const () as usize,
                msl_rel as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_set_idlist as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_set_workdir as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
            ]
        });
        let vtbl_dl = register_vtable_once(&MOCK_DL_VTBL, || {
            [
                mdl_qi as *const () as usize,
                mdl_add as *const () as usize,
                mdl_rel as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                mdl_get_flags as *const () as usize,
                mdl_set_flags as *const () as usize,
            ]
        });
        let vtbl_pf = register_vtable_once(&MOCK_PF_VTBL, || {
            [
                mpf_qi as *const () as usize,
                mpf_add as *const () as usize,
                mpf_rel as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                msl_unimpl as *const () as usize,
                mpf_save as *const () as usize,
                msl_unimpl as *const () as usize,
                mpf_get_cur as *const () as usize,
            ]
        });
        let state = (*this).state;
        let obj = Box::into_raw(Box::new(MockLinkObj {
            vtbl_sl,
            vtbl_dl,
            vtbl_pf,
            refs: AtomicU32::new(1),
            state,
        }));
        let hr = mock_qi_common(obj, riid, ppv);
        mock_release_common(obj);
        hr
    }
    unsafe extern "win64" fn mcf_lock(_this: *mut MockLinkFactory, _f: BOOL) -> HRESULT {
        S_OK
    }

    #[test]
    fn creates_multi_item_links_with_flags_uniqueness_and_non_destructive_semantics() {
        let _guard = COM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mount = temp_mount(r"Q:\Links213A");
        fs::create_dir(mount.root.join("Out")).unwrap();
        fs::create_dir(mount.root.join("FolderTarget")).unwrap();
        fs::write(mount.root.join("alpha.txt"), b"alpha-body").unwrap();
        fs::write(mount.root.join("beta.txt"), b"beta-body").unwrap();

        let src_dir = r"Q:\Links213A";
        let out_dir = r"Q:\Links213A\Out";
        let out_dir_w = to_wide_z(out_dir);

        unsafe {
            let _ = CoInitializeEx(null_mut(), 2);

            // 1. Multi-item batch (file + directory) with default flags (sets SLDF_ENABLE_TARGET_METADATA).
            let dobj = make_data_object(
                src_dir,
                &[r"Q:\Links213A\alpha.txt", r"Q:\Links213A\FolderTarget"],
            );

            // Mismatched cLinks must fail with E_INVALIDARG before creating anything.
            let mut wrong_out = [null_mut::<u8>(); 1];
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    out_dir_w.as_ptr(),
                    dobj,
                    0,
                    wrong_out.as_mut_ptr(),
                    1,
                ),
                E_INVALIDARG
            );
            assert_eq!(fs::read_dir(mount.root.join("Out")).unwrap().count(), 0);

            // Valid 2-item creation with unaligned output array.
            let mut raw_out = [0xAAu8; 20];
            let out_ptr = raw_out.as_mut_ptr().add(1).cast::<*mut u8>();
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    out_dir_w.as_ptr(),
                    dobj,
                    0,
                    out_ptr,
                    2,
                ),
                S_OK
            );
            assert_eq!(
                (raw_out[0], raw_out[17], raw_out[18], raw_out[19]),
                (0xAA, 0xAA, 0xAA, 0xAA)
            );

            let pidl0 = out_ptr.read_unaligned();
            let pidl1 = out_ptr.add(1).read_unaligned();
            assert!(!pidl0.is_null() && !pidl1.is_null());
            let lnk0 = pidl_to_path(pidl0);
            let lnk1 = pidl_to_path(pidl1);
            shell32::ILFree(pidl0);
            shell32::ILFree(pidl1);
            assert!(lnk0.ends_with(".lnk") && lnk1.ends_with(".lnk"));
            assert_ne!(lnk0.to_ascii_lowercase(), lnk1.to_ascii_lowercase());

            // Verify persisted MS-SHLLINK via fresh CLSID_ShellLink IPersistFile::Load.
            let (t0, wd0, fl0) = inspect_lnk_via_com(&lnk0);
            assert!(t0.eq_ignore_ascii_case(r"Q:\Links213A\alpha.txt"));
            assert!(wd0.eq_ignore_ascii_case(r"Q:\Links213A"));
            assert_ne!(fl0 & SLDF_ENABLE_TARGET_METADATA, 0);
            assert_eq!(fl0 & SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING, 0);

            let (t1, wd1, fl1) = inspect_lnk_via_com(&lnk1);
            assert!(t1.eq_ignore_ascii_case(r"Q:\Links213A\FolderTarget"));
            assert!(wd1.is_empty()); // Directory targets do not set WorkingDirectory.
            assert_ne!(fl1 & SLDF_ENABLE_TARGET_METADATA, 0);

            // 2. SHCLF_NOUNIQUE must refuse to overwrite an existing link file.
            let orig_bytes = fs::read(shell32::checked_host(&lnk0, false).unwrap()).unwrap();
            let single = make_data_object(src_dir, &[r"Q:\Links213A\alpha.txt"]);
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    out_dir_w.as_ptr(),
                    single,
                    SHCLF_NOUNIQUE,
                    null_mut(),
                    0,
                ),
                hresult_from_win32(err::ERROR_ALREADY_EXISTS)
            );
            assert_eq!(
                fs::read(shell32::checked_host(&lnk0, false).unwrap()).unwrap(),
                orig_bytes
            );

            // 3. SHCLF_PREFIXNAME + SHCLF_NOTARGETMETADATA + SHCLF_DISABLEKNOWNFOLDERTRACKING.
            let mut pidl_pref: *mut u8 = null_mut();
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    out_dir_w.as_ptr(),
                    single,
                    SHCLF_PREFIXNAME | SHCLF_NOTARGETMETADATA | SHCLF_DISABLEKNOWNFOLDERTRACKING,
                    &mut pidl_pref,
                    1,
                ),
                S_OK
            );
            let lnk_pref = pidl_to_path(pidl_pref);
            shell32::ILFree(pidl_pref);
            assert!(lnk_pref.contains("Shortcut to "));
            let (_tp, _wdp, flp) = inspect_lnk_via_com(&lnk_pref);
            assert_eq!(flp & SLDF_ENABLE_TARGET_METADATA, 0);
            assert_ne!(flp & SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING, 0);

            // 4. Copying an existing .lnk target (fMustCopy path) is non-destructive and exact.
            let copy_out = mount.root.join("CopyOut");
            fs::create_dir(&copy_out).unwrap();
            let copy_out_w = to_wide_z(r"Q:\Links213A\CopyOut");
            let lnk_dobj = make_data_object(out_dir, &[&lnk0]);
            let mut copied_pidl: *mut u8 = null_mut();
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    copy_out_w.as_ptr(),
                    lnk_dobj,
                    0,
                    &mut copied_pidl,
                    1,
                ),
                S_OK
            );
            let copied_path = pidl_to_path(copied_pidl);
            shell32::ILFree(copied_pidl);
            assert_eq!(
                fs::read(shell32::checked_host(&copied_path, false).unwrap()).unwrap(),
                orig_bytes
            );

            // 5. Same-batch duplicate basename gets distinct unique names.
            let dup_out = mount.root.join("DupOut");
            fs::create_dir(&dup_out).unwrap();
            let dup_out_w = to_wide_z(r"Q:\Links213A\DupOut");
            let dup_dobj = make_data_object(
                src_dir,
                &[r"Q:\Links213A\beta.txt", r"Q:\Links213A\beta.txt"],
            );
            let mut dup_pidls = [null_mut::<u8>(); 2];
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    dup_out_w.as_ptr(),
                    dup_dobj,
                    0,
                    dup_pidls.as_mut_ptr(),
                    2,
                ),
                S_OK
            );
            let d0 = pidl_to_path(dup_pidls[0]);
            let d1 = pidl_to_path(dup_pidls[1]);
            shell32::ILFree(dup_pidls[0]);
            shell32::ILFree(dup_pidls[1]);
            assert_ne!(d0.to_ascii_lowercase(), d1.to_ascii_lowercase());

            com_call_release(dup_dobj);
            com_call_release(lnk_dobj);
            com_call_release(single);
            com_call_release(dobj);
            CoUninitialize();
        }
    }

    #[test]
    fn honors_registered_shell_link_factory_and_rolls_back_failed_batches() {
        let _guard = COM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mount = temp_mount(r"Q:\Links213B");
        fs::create_dir(mount.root.join("Out")).unwrap();
        fs::write(mount.root.join("one.txt"), b"1").unwrap();
        fs::write(mount.root.join("two.txt"), b"2").unwrap();

        let out_dir_w = to_wide_z(r"Q:\Links213B\Out");
        unsafe {
            let _ = CoInitializeEx(null_mut(), 2);
            let mut state = Box::new(MockLinkState {
                set_idlist_calls: AtomicU32::new(0),
                set_workdir_calls: AtomicU32::new(0),
                set_flags_calls: AtomicU32::new(0),
                save_calls: AtomicU32::new(0),
                get_cur_calls: AtomicU32::new(0),
                last_flags: AtomicU32::new(0),
                fail_on_save_call: AtomicU32::new(0),
                bad_cur_file: AtomicBool::new(false),
                last_workdir: Mutex::new(String::new()),
                cur_file: Mutex::new(String::new()),
            });
            let cf_vtbl = register_vtable_once(&MOCK_CF_VTBL, || {
                [
                    mcf_qi as *const () as usize,
                    mcf_add as *const () as usize,
                    mcf_rel as *const () as usize,
                    mcf_create as *const () as usize,
                    mcf_lock as *const () as usize,
                ]
            });
            let mut factory = Box::new(MockLinkFactory {
                vtbl: cf_vtbl,
                refs: AtomicU32::new(1),
                state: &raw mut *state,
            });
            let mut cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    CLSID_SHELL_LINK.to_bytes().as_ptr(),
                    (&raw mut *factory).cast(),
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie,
                ),
                S_OK
            );

            let dobj = make_data_object(
                r"Q:\Links213B",
                &[r"Q:\Links213B\one.txt", r"Q:\Links213B\two.txt"],
            );

            // 1. Fail on 2nd item Save -> transactional rollback leaves Out empty & ppidl NULL.
            state.fail_on_save_call.store(2, Ordering::Relaxed);
            let mut out = [0x1usize as *mut u8; 2];
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    out_dir_w.as_ptr(),
                    dobj,
                    0,
                    out.as_mut_ptr(),
                    2,
                ),
                E_FAIL
            );
            assert!(out[0].is_null() && out[1].is_null());
            assert_eq!(fs::read_dir(mount.root.join("Out")).unwrap().count(), 0);

            // 2. GetCurFile cannot substitute a different extension.
            state.fail_on_save_call.store(0, Ordering::Relaxed);
            state.bad_cur_file.store(true, Ordering::Relaxed);
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    out_dir_w.as_ptr(),
                    dobj,
                    0,
                    out.as_mut_ptr(),
                    2,
                ),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(fs::read_dir(mount.root.join("Out")).unwrap().count(), 0);

            // 3. Normal success through guest-registered CLSID_ShellLink.
            state.bad_cur_file.store(false, Ordering::Relaxed);
            state.set_idlist_calls.store(0, Ordering::Relaxed);
            state.set_workdir_calls.store(0, Ordering::Relaxed);
            state.set_flags_calls.store(0, Ordering::Relaxed);
            state.save_calls.store(0, Ordering::Relaxed);
            state.get_cur_calls.store(0, Ordering::Relaxed);
            state.last_flags.store(0, Ordering::Relaxed);
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    out_dir_w.as_ptr(),
                    dobj,
                    SHCLF_DISABLEKNOWNFOLDERTRACKING,
                    out.as_mut_ptr(),
                    2,
                ),
                S_OK
            );
            assert_eq!(state.set_idlist_calls.load(Ordering::Relaxed), 2);
            assert_eq!(state.set_workdir_calls.load(Ordering::Relaxed), 2);
            assert_eq!(state.set_flags_calls.load(Ordering::Relaxed), 4);
            assert_eq!(state.save_calls.load(Ordering::Relaxed), 2);
            assert_eq!(state.get_cur_calls.load(Ordering::Relaxed), 2);
            assert_eq!(
                state.last_flags.load(Ordering::Relaxed),
                SLDF_ENABLE_TARGET_METADATA | SLDF_DISABLE_KNOWNFOLDER_RELATIVE_TRACKING
            );
            assert!(state
                .last_workdir
                .lock()
                .unwrap()
                .eq_ignore_ascii_case(r"Q:\Links213B"));

            for p in out {
                let path = pidl_to_path(p);
                shell32::ILFree(p);
                assert_eq!(
                    fs::read(shell32::checked_host(&path, false).unwrap()).unwrap(),
                    b"CUSTOM_GUEST_LNK_PAYLOAD_213"
                );
            }

            com_call_release(dobj);
            assert_eq!(CoRevokeClassObject(cookie), S_OK);
            CoUninitialize();
        }
    }

    #[test]
    fn rejects_symlinks_malformed_cida_invalid_flags_and_guard_pages() {
        let _guard = COM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mount = temp_mount(r"Q:\Links213C");
        fs::create_dir(mount.root.join("RealOut")).unwrap();
        std::os::unix::fs::symlink(mount.root.join("RealOut"), mount.root.join("LinkOut")).unwrap();
        fs::write(mount.root.join("doc.txt"), b"hello").unwrap();

        unsafe {
            let _ = CoInitializeEx(null_mut(), 2);
            let dobj = make_data_object(r"Q:\Links213C", &[r"Q:\Links213C\doc.txt"]);

            // 1. Symlink destination directory is denied and never written through.
            let sym_dir_w = to_wide_z(r"Q:\Links213C\LinkOut");
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    sym_dir_w.as_ptr(),
                    dobj,
                    0,
                    null_mut(),
                    0
                ),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(fs::read_dir(mount.root.join("RealOut")).unwrap().count(), 0);

            // 2. Unknown flag bits rejected.
            let real_dir_w = to_wide_z(r"Q:\Links213C\RealOut");
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    real_dir_w.as_ptr(),
                    dobj,
                    0x0200,
                    null_mut(),
                    0,
                ),
                E_INVALIDARG
            );

            // 3. NULL pDataObj and overlong >= 260-WCHAR pszDir.
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    real_dir_w.as_ptr(),
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                ),
                E_INVALIDARG
            );
            let overlong = to_wide_z(&format!(r"Q:\{}", "a".repeat(265)));
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    overlong.as_ptr(),
                    dobj,
                    0,
                    null_mut(),
                    0,
                ),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );

            // 4. Empty pszDir without SHCLF_CREATEONDESKTOP returns E_FAIL without redirecting to Desktop.
            assert_eq!(
                sh_create_links_ex(null_mut(), null_mut(), null(), dobj, 0, null_mut(), 0),
                E_FAIL
            );

            // 5. Malformed CIDA (cidl=1 with out-of-bounds offset, and bad TYMED).
            let mut bad_cida = Vec::new();
            bad_cida.extend_from_slice(&1u32.to_le_bytes()); // cidl = 1
            bad_cida.extend_from_slice(&12u32.to_le_bytes()); // aoffset[0] = 12
            bad_cida.extend_from_slice(&999u32.to_le_bytes()); // aoffset[1] OOB
            bad_cida.extend_from_slice(&0u16.to_le_bytes());
            let bad_obj = new_raw_data_obj(bad_cida, TYMED_HGLOBAL, S_OK);
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    real_dir_w.as_ptr(),
                    bad_obj,
                    0,
                    null_mut(),
                    0
                ),
                E_INVALIDARG
            );
            com_call_release(bad_obj);

            let bad_tymed_obj = new_raw_data_obj(vec![0u8; 8], 4 /* TYMED_ISTREAM */, S_OK);
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    real_dir_w.as_ptr(),
                    bad_tymed_obj,
                    0,
                    null_mut(),
                    0,
                ),
                DV_E_TYMED
            );
            com_call_release(bad_tymed_obj);

            // SHCLF_CREATEONDESKTOP | SHCLF_USETARGETDIR (0x06) with missing dir must NOT
            // silently fall back to Desktop in non-interactive execution.
            let missing_dir_w = to_wide_z(r"Q:\Links213C\DoesNotExist");
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    missing_dir_w.as_ptr(),
                    dobj,
                    SHCLF_CREATEONDESKTOP | SHCLF_USETARGETDIR,
                    null_mut(),
                    0,
                ),
                hresult_from_win32(err::ERROR_PATH_NOT_FOUND)
            );

            // Empty CIDA (cidl=0): succeeds with cLinks=0, fails E_INVALIDARG with cLinks=1.
            let empty_cida = vec![0u8; 8];
            let empty_obj = new_raw_data_obj(empty_cida, TYMED_HGLOBAL, S_OK);
            let mut slot = null_mut::<u8>();
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    real_dir_w.as_ptr(),
                    empty_obj,
                    0,
                    &mut slot,
                    1
                ),
                E_INVALIDARG
            );
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    real_dir_w.as_ptr(),
                    empty_obj,
                    0,
                    &mut slot,
                    0
                ),
                S_OK
            );
            com_call_release(empty_obj);

            // 6. PAGE_NOACCESS guard page for pszDir and ppidl.
            let base = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let mut old_prot = 0u32;
            let guard_page = (base as usize + PAGE_STRIDE) as *mut c_void;
            assert_ne!(
                VirtualProtect(guard_page, PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                FALSE
            );
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    guard_page.cast(),
                    dobj,
                    0,
                    null_mut(),
                    0
                ),
                E_POINTER
            );
            assert_eq!(
                sh_create_links_ex(
                    null_mut(),
                    null_mut(),
                    real_dir_w.as_ptr(),
                    dobj,
                    0,
                    guard_page.cast(),
                    1,
                ),
                E_POINTER
            );
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), FALSE);

            com_call_release(dobj);
            CoUninitialize();
        }
    }
}
