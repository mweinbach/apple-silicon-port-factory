//! Historical Windows NT 4.0 / Windows 2000 (`5.0`) `shell32.dll` shell-link
//! extra-data and PIDL pseudo-name exports plus real `CLSID_ShellLink` COM
//! implementation (`IShellLinkW`, `IShellLinkA`, `IShellLinkDataList`,
//! `IPersistStream`, `IPersistFile`) replacing 4 Wine 12 stub rows in
//! `db/wine12_exports.tsv`:
//!   - `#187` `ILGetPseudoNameW`
//!   - `#206` `Link_AddExtraDataSection`
//!   - `#207` `Link_ReadExtraDataSection`
//!   - `#208` `Link_RemoveExtraDataSection`
//!
//! # Primary static ABI & behavioral evidence (historical Microsoft retail MSDL)
//! Verified read-only via PE/CodeView MSF 2.00 PDB public symbol parsing and
//! `xcrun llvm-objdump -d --no-show-raw-insn --print-imm-hex` against two
//! independent official Microsoft Windows 2000 SP4 `shell32.dll` builds (all 4
//! exported bodies are instruction-for-instruction identical across both):
//!
//! 1. **Windows 2000 SP4 `shell32.dll` `5.0.3900.7105`** (KB921398,
//!    `Machine=0x014c`, `TimeDateStamp=0x44b5f1a2`, `SizeOfImage=0x246000`,
//!    `ImageBase=0x7cf30000`, MSDL key `44B5F1A2246000`,
//!    SHA-256 `4eb671e5a7bc05489f3b9a337c04ad0f5b4e01258907ae1299066312c49521ed`)
//!    with matching MSDL **`shell32.dbg`** (`44B5F1A2246000`,
//!    SHA-256 `4b80e2f358d09dae304567399bdf43b89feb2c91043b82c67e08794f554a1544`)
//!    and NB10 **`shell32.pdb`** (`44B508211`,
//!    SHA-256 `0c2861f858b76d07cd7f0f53f54b23d35c97a9733ccb349298d766629bc7d82f`):
//!    - `#187` `_ILGetPseudoNameW@16` (RVA `0x27e51`):
//!      `BOOL WINAPI ILGetPseudoNameW(LPCITEMIDLIST pidl, int csidl, LPWSTR pszOut, int iUnused)`.
//!      Resolves `SHGetSpecialFolderPathW(NULL, szFolder, csidl, FALSE)` and
//!      `SHGetNameAndFlagsW(pidl, SHGDN_FORPARSING (0x8000), szName, 0x824, NULL)`
//!      (`SHBindToIDListParent` -> `IShellFolder::GetDisplayNameOf` -> `StrRetToBufW`).
//!      Computes `cchCommon = shlwapi!PathCommonPrefixW(szFolder, szName, NULL)`.
//!      When `cchCommon != 0 && cchCommon == lstrlenW(szFolder)`, formats
//!      `L"%%csidl%d%%%s"` (`0x7cf35fd4`) with `(csidl, &szName[cchCommon])` into
//!      `pszOut`; otherwise copies `szName` into `pszOut`, and returns `TRUE`.
//!    - `#206` `_Link_AddExtraDataSection@8` (RVA `0x9c250`) ->
//!      `CShellLink::_AddExtraDataSection` (RVA `0x9b97a`):
//!      calls `shlwapi!SHAddDataBlock(&this->pExtraData, pDataBlock)`, marks link
//!      dirty when `TRUE`, leaving `SHAddDataBlock`'s `BOOL` result in `EAX`.
//!    - `#207` `_Link_ReadExtraDataSection@8` (RVA `0x9c270`) ->
//!      `CShellLink::_ReadExtraDataSection` (RVA `0x9b9be`):
//!      invokes `IShellLinkDataList::CopyDataBlock(dwSig, &pData)` (slot 4,
//!      RVA `0x9e0c5`, allocating via `LocalAlloc(LPTR=0x40, cbSize)`) and returns
//!      `pData` (`NULL` on not found / failure; caller owns and frees via `LocalFree`).
//!    - `#208` `_Link_RemoveExtraDataSection@8` (RVA `0x9c260`) ->
//!      `CShellLink::_RemoveExtraDataSection` (RVA `0x9b99c`):
//!      calls `shlwapi!SHRemoveDataBlock(&this->pExtraData, dwSig)`, marks link
//!      dirty when `TRUE`, leaving `SHRemoveDataBlock`'s `BOOL` result in `EAX`.
//!    - Internal COM wrappers in the same binary (`_CopyDataBlock@8` RVA `0xe2475`,
//!      `_RemoveDataBlock@8` RVA `0xe24b2`, `_AddDataBlock@8` RVA `0xe24e3`)
//!      dispatch through `IUnknown::QueryInterface(IID_IShellLinkDataList)`
//!      (`{45e2b4ae-b1c3-11d0-b92f-00a0c90312e1}`) -> `AddDataBlock` (slot 3) /
//!      `CopyDataBlock` (slot 4) / `RemoveDataBlock` (slot 5) -> `Release`,
//!      enabling safe operation on any interface pointer of `CLSID_ShellLink` or
//!      any guest COM object implementing `IShellLinkDataList`.
//!    - `IShellLinkDataList` vtable (`0x7cf3ea00`):
//!      slot 3 `AddDataBlock`, slot 4 `CopyDataBlock` (`E_FAIL` when absent,
//!      `LocalAlloc(LPTR)` copy when found), slot 5 `RemoveDataBlock`, slot 6
//!      `GetFlags`, slot 7 `SetFlags` (`S_OK` if changed + dirty, `S_FALSE` if unchanged).
//!
//! 2. **Windows 2000 SP4 `shell32.dll` `5.0.3900.7071`** (KB908531 v2,
//!    MSDL key `4422460D246000`,
//!    SHA-256 `5b74efd721fbb02081c3c28be30622c1d82976eda17d629d2a02f6340327a304`):
//!    identical instruction sequences at `#187` (`0x27d6d`), `#206` (`0x9be1f`),
//!    `#207` (`0x9be3f`), and `#208` (`0x9be2f`).
//!
//! 3. **Windows XP SP3 `shell32.dll` `6.0.2900.5512`** (MSDL key `4802A111817000`,
//!    PDB `69B3829BB6884926A5B97BF04E812C6B2`):
//!    confirms identical `CShellLink::AddDataBlock`/`CopyDataBlock`/`RemoveDataBlock`/
//!    `GetFlags`/`SetFlags` semantics (`0x147c01`, `0x5beda`, `0x147c1f`, `0x147c3d`,
//!    `0x147c5b`). `#187` (`_ILGetPseudoNameW@16`, RVA `0xf7811`) was retired to a
//!    stub in XP; this implementation preserves the genuine positive Windows 2000
//!    contract.

use super::wine_com::SHBindToParent;
use super::wine_paths::{accessible, checked_units, writable};
use super::{
    alloc_cotask_bytes, build_pidl_bytes_for_path, decode_pidl_bytes_to_path, hresult_from_win32,
    ILFree, PathCommonPrefixW, SHGetSpecialFolderPathW, CLASS_E_NOAGGREGATION, MAX_PATH_CHARS,
};
use crate::com::{
    guid, read_guid_from_bytes, register_vtable_once, write_null_out, Guid, IID_IPersist,
    IID_IUnknown,
};
use crate::kernel32::file::{
    get_file, staging::Slot, CreateFileW, FileKind, GetFileAttributesW, GetFileSizeEx, ReadFile,
    INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::{inaccessible, LocalAlloc, LocalFree};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::kernel32::threads::CloseHandle;
use crate::misc::combase::interface as com_iface;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shlwapi::StrRetToBufW;
use crate::strings::to_wide_z;
use crate::teb::last_error;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

pub(super) const CLSID_SHELL_LINK: Guid = guid("00021401-0000-0000-c000-000000000046");

const IID_ISHELL_FOLDER: Guid = guid("000214e6-0000-0000-c000-000000000046");
const IID_ISHELL_LINK_A: Guid = guid("000214ee-0000-0000-c000-000000000046");
const IID_ISHELL_LINK_W: Guid = guid("000214f9-0000-0000-c000-000000000046");
const IID_ISHELL_LINK_DATA_LIST: Guid = guid("45e2b4ae-b1c3-11d0-b92f-00a0c90312e1");
const IID_IPERSIST_STREAM: Guid = guid("00000109-0000-0000-c000-000000000046");
const IID_IPERSIST_FILE: Guid = guid("0000010b-0000-0000-c000-000000000046");

const SHGDN_FORPARSING: u32 = 0x8000;
const INTERNET_MAX_URL_LENGTH: usize = 0x824; // 2084 WCHARs (exact Win2000 buffer size)
const DATABLOCK_HEADER_SIZE: usize = 8;
const CONTAINER_SIG: u32 = u32::MAX;
const MAX_DATA_BLOCK_BYTES: usize = 16 * 1024 * 1024;
const MAX_LINK_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINK_TEXT_CHARS: usize = 32_768;
const MAX_EXTRA_BLOCKS: usize = 4096;
const MAX_PIDL_BYTES: usize = 0x10_0000;

const SHLLINK_HEADER_SIZE: usize = 0x4C;
const SLDF_HAS_ID_LIST: u32 = 0x0000_0001;
const SLDF_HAS_LINK_INFO: u32 = 0x0000_0002;
const SLDF_HAS_NAME: u32 = 0x0000_0004;
const SLDF_HAS_RELPATH: u32 = 0x0000_0008;
const SLDF_HAS_WORKINGDIR: u32 = 0x0000_0010;
const SLDF_HAS_ARGS: u32 = 0x0000_0020;
const SLDF_HAS_ICONLOCATION: u32 = 0x0000_0040;
const SLDF_UNICODE: u32 = 0x0000_0080;
const SLDF_STRUCTURAL_MASK: u32 = 0x0000_00FF;

const SW_SHOWNORMAL: i32 = 1;
const LMEM_ZEROINIT: u32 = 0x0040;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;
const STG_E_WRITEFAULT: HRESULT = 0x8003_001Du32 as HRESULT;
const STG_E_READFAULT: HRESULT = 0x8003_001Eu32 as HRESULT;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as HRESULT;
const STG_E_INVALIDFLAG: HRESULT = 0x8003_00FFu32 as HRESULT;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_SHARE_DELETE: u32 = 0x0000_0004;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

const STGM_READWRITE: u32 = 0x0000_0002;
const STGM_SHARE_EXCLUSIVE: u32 = 0x0000_0010;
const STGM_SHARE_DENY_WRITE: u32 = 0x0000_0020;
const STGM_SHARE_DENY_READ: u32 = 0x0000_0030;
const STGM_SHARE_DENY_NONE: u32 = 0x0000_0040;
const STGM_CREATE: u32 = 0x0000_1000;
const STGM_TRANSACTED: u32 = 0x0001_0000;
const STGM_CONVERT: u32 = 0x0002_0000;
const STGM_DELETEONRELEASE: u32 = 0x0400_0000;

const WIN32_FIND_DATAA_SIZE: usize = 320;
const WIN32_FIND_DATAW_SIZE: usize = 592;

// ---------------------------------------------------------------------------
// Bounded unaligned guest-memory, PIDL, and checked COM dispatch helpers
// ---------------------------------------------------------------------------

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

unsafe fn readable_bytes(ptr: *const c_void, len: usize) -> bool {
    if ptr.is_null() {
        return false;
    }
    if (ptr as usize).checked_add(len).is_none() {
        return false;
    }
    if inaccessible(ptr as usize, len, false).is_some() {
        return false;
    }
    crate::heap::size(ptr.cast_mut()).is_none_or(|size| size >= len)
}

/// Snapshot a caller-supplied `DATABLOCK_HEADER`-prefixed block safely,
/// enforcing `cbSize >= 8`, `cbSize <= MAX_DATA_BLOCK_BYTES`, non-container
/// signature, full byte readability (including unaligned pointers and
/// guard-page boundaries), and post-copy header stability against TOCTOU.
unsafe fn snapshot_data_block(ptr: *const c_void) -> Result<Vec<u8>, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    if !readable_bytes(ptr, DATABLOCK_HEADER_SIZE) {
        return Err(E_POINTER);
    }
    let raw = ptr.cast::<u8>();
    let cb_size = raw.cast::<u32>().read_unaligned() as usize;
    let dw_sig = raw.add(4).cast::<u32>().read_unaligned();
    if cb_size < DATABLOCK_HEADER_SIZE
        || cb_size > MAX_DATA_BLOCK_BYTES
        || dw_sig == CONTAINER_SIG
    {
        return Err(E_INVALIDARG);
    }
    if !readable_bytes(ptr, cb_size) {
        return Err(E_POINTER);
    }
    let mut out = Vec::<u8>::new();
    if out.try_reserve_exact(cb_size).is_err() {
        return Err(E_OUTOFMEMORY);
    }
    ptr::copy_nonoverlapping(raw, out.as_mut_ptr(), cb_size);
    out.set_len(cb_size);
    if read_u32_le(&out[0..4]) != Some(cb_size as u32)
        || read_u32_le(&out[4..8]) != Some(dw_sig)
    {
        return Err(E_INVALIDARG);
    }
    Ok(out)
}

/// Snapshot a caller-supplied PIDL safely from an arbitrary (possibly odd)
/// address in one checked pass, enforcing per-item `inaccessible` checks,
/// `heap::size` bounds, `checked_add` overflow guards, post-copy `cb`
/// stability against TOCTOU, and final structural validation.
unsafe fn read_pidl_bytes_checked(pidl: *const u8) -> Option<Vec<u8>> {
    if pidl.is_null() {
        return None;
    }
    let base = pidl as usize;
    let heap_extent = crate::heap::size(pidl.cast_mut().cast());
    let mut out = Vec::<u8>::new();
    let mut off = 0usize;
    loop {
        let hdr_end = off.checked_add(2)?;
        if hdr_end > MAX_PIDL_BYTES {
            return None;
        }
        if let Some(ext) = heap_extent {
            if hdr_end > ext {
                return None;
            }
        }
        let addr = base.checked_add(off)?;
        if addr.checked_add(2).is_none() || inaccessible(addr, 2, false).is_some() {
            return None;
        }
        let lo = ptr::read_unaligned(addr as *const u8);
        let hi = ptr::read_unaligned((addr + 1) as *const u8);
        let cb = u16::from_le_bytes([lo, hi]) as usize;
        if cb == 0 {
            out.try_reserve_exact(2).ok()?;
            out.extend_from_slice(&[0, 0]);
            break;
        }
        if cb < 2 {
            return None;
        }
        let item_end = off.checked_add(cb)?;
        if item_end.checked_add(2)? > MAX_PIDL_BYTES {
            return None;
        }
        if let Some(ext) = heap_extent {
            if item_end > ext {
                return None;
            }
        }
        if addr.checked_add(cb).is_none() || inaccessible(addr, cb, false).is_some() {
            return None;
        }
        out.try_reserve(cb).ok()?;
        let old_len = out.len();
        ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr().add(old_len), cb);
        out.set_len(old_len + cb);
        if read_u16_le(&out[old_len..old_len + 2]) != Some(cb as u16) {
            return None;
        }
        off = item_end;
    }
    validate_idlist_bytes(&out)?;
    Some(out)
}

unsafe fn write_wide_z_unaligned(dst: LPWSTR, units: &[u16]) -> bool {
    let Some(needed) = units.len().checked_add(1) else {
        return false;
    };
    if !writable(dst, needed) {
        return false;
    }
    for (i, &u) in units.iter().enumerate() {
        dst.add(i).write_unaligned(u);
    }
    dst.add(units.len()).write_unaligned(0u16);
    true
}

unsafe fn write_wide_trunc_unaligned(text: &str, buf: LPWSTR, cap: usize) {
    let units: Vec<u16> = text.encode_utf16().collect();
    let take = units.len().min(cap - 1);
    for (i, &u) in units[..take].iter().enumerate() {
        buf.add(i).write_unaligned(u);
    }
    buf.add(take).write_unaligned(0u16);
}

unsafe fn write_ansi_trunc_unaligned(text: &str, buf: LPSTR, cap: usize) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    if let Ok((mb, _)) = wide_to_mb(0, 0, &wide, None) {
        let take = mb.len().min(cap - 1);
        if take > 0 {
            ptr::copy_nonoverlapping(mb.as_ptr(), buf, take);
        }
        buf.add(take).write_unaligned(0u8);
    } else {
        let bytes = text.as_bytes();
        let take = bytes.len().min(cap - 1);
        if take > 0 {
            ptr::copy_nonoverlapping(bytes.as_ptr(), buf, take);
        }
        buf.add(take).write_unaligned(0u8);
    }
}

unsafe fn read_optional_wide(ptr: LPCWSTR) -> Result<Option<String>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    let units = checked_units(ptr, MAX_LINK_TEXT_CHARS).map_err(|code| {
        if code == err::ERROR_NOACCESS {
            E_POINTER
        } else {
            E_INVALIDARG
        }
    })?;
    if units.len() == MAX_LINK_TEXT_CHARS {
        return Err(E_INVALIDARG);
    }
    String::from_utf16(&units)
        .map(Some)
        .map_err(|_| hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION))
}

unsafe fn read_optional_ansi(ptr: LPCSTR) -> Result<Option<String>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = checked_units(ptr, MAX_LINK_TEXT_CHARS).map_err(|code| {
        if code == err::ERROR_NOACCESS {
            E_POINTER
        } else {
            E_INVALIDARG
        }
    })?;
    if bytes.len() == MAX_LINK_TEXT_CHARS {
        return Err(E_INVALIDARG);
    }
    let wide = mb_to_wide(0, 0, &bytes).map_err(hresult_from_win32)?;
    String::from_utf16(&wide)
        .map(Some)
        .map_err(|_| hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION))
}

unsafe fn copy_optional_wide_out(value: Option<&str>, buf: LPWSTR, cch: i32) -> HRESULT {
    if buf.is_null() || cch <= 0 {
        return E_INVALIDARG;
    }
    let cap = cch as usize;
    if !writable(buf, cap) {
        return E_POINTER;
    }
    write_wide_trunc_unaligned(value.unwrap_or(""), buf, cap);
    S_OK
}

unsafe fn copy_optional_ansi_out(value: Option<&str>, buf: LPSTR, cch: i32) -> HRESULT {
    if buf.is_null() || cch <= 0 {
        return E_INVALIDARG;
    }
    let cap = cch as usize;
    if !writable(buf, cap) {
        return E_POINTER;
    }
    write_ansi_trunc_unaligned(value.unwrap_or(""), buf, cap);
    S_OK
}

/// Owned COM interface pointer whose target methods and `Release` slot are
/// validated via `combase::interface::method` before every dispatch (zero
/// unchecked jumps and zero vtable TOCTOU).
struct CheckedComPtr(*mut c_void);

impl CheckedComPtr {
    /// Adopt an already-`AddRef`'d COM pointer after verifying `Release` (slot 2).
    unsafe fn adopt(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_POINTER);
        }
        com_iface::method(raw, 2)?;
        Ok(Self(raw))
    }

    /// Verify `AddRef` (slot 1) and `Release` (slot 2), then retain `raw`.
    unsafe fn retain(raw: *mut c_void) -> Result<Self, HRESULT> {
        if raw.is_null() {
            return Err(E_INVALIDARG);
        }
        let add_ref_fn = com_iface::method(raw, 1)?;
        com_iface::method(raw, 2)?;
        crate::call_guest8(add_ref_fn, raw as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(Self(raw))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    /// Validate `slot` and invoke the validated function pointer directly.
    unsafe fn call_slot(&self, slot: usize, a1: u64, a2: u64, a3: u64) -> Result<HRESULT, HRESULT> {
        let target = com_iface::method(self.0, slot)?;
        Ok(crate::call_guest8(target, self.0 as u64, a1, a2, a3, 0, 0, 0, 0) as HRESULT)
    }
}

impl Drop for CheckedComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if let Ok(release_fn) = com_iface::method(self.0, 2) {
                    crate::call_guest8(release_fn, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// MS-SHLLINK serialization & deserialization (including ExtraData blocks)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ShellLinkState {
    dirty: bool,
    revision: u64,
    flags: u32,
    file_attributes: u32,
    times: [u8; 24],
    file_size: u32,
    icon_index: i32,
    show_cmd: i32,
    hotkey: u16,
    idlist: Option<Vec<u8>>,
    link_info: Option<Vec<u8>>,
    description: Option<String>,
    relative_path: Option<String>,
    working_dir: Option<String>,
    arguments: Option<String>,
    icon_location: Option<String>,
    path: Option<String>,
    cur_file: Option<String>,
    extra_blocks: Vec<Vec<u8>>,
}

impl Default for ShellLinkState {
    fn default() -> Self {
        Self {
            dirty: false,
            revision: 1,
            flags: 0,
            file_attributes: 0,
            times: [0u8; 24],
            file_size: 0,
            icon_index: 0,
            show_cmd: SW_SHOWNORMAL,
            hotkey: 0,
            idlist: None,
            link_info: None,
            description: None,
            relative_path: None,
            working_dir: None,
            arguments: None,
            icon_location: None,
            path: None,
            cur_file: None,
            extra_blocks: Vec::new(),
        }
    }
}

impl ShellLinkState {
    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.bump_revision();
    }

    fn effective_path(&self) -> Option<String> {
        if let Some(ref p) = self.path {
            if !p.is_empty() {
                return Some(p.clone());
            }
        }
        self.idlist
            .as_deref()
            .and_then(decode_pidl_bytes_to_path)
            .filter(|s| !s.is_empty())
    }
}

fn read_u16_le(bytes: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(..2)?.try_into().ok()?))
}

fn read_u32_le(bytes: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
}

fn alloc_zeroed_vec(len: usize) -> Result<Vec<u8>, HRESULT> {
    if len > MAX_LINK_BYTES {
        return Err(STG_E_READFAULT);
    }
    let mut out = Vec::<u8>::new();
    out.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    out.resize(len, 0);
    Ok(out)
}

fn validate_idlist_bytes(mut items: &[u8]) -> Option<()> {
    if items.len() < 2 {
        return None;
    }
    while items.len() > 2 {
        let cb = read_u16_le(items)? as usize;
        if cb < 2 || cb.checked_add(2)? > items.len() {
            return None;
        }
        items = &items[cb..];
    }
    (items == [0, 0]).then_some(())
}

trait LinkReader {
    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), HRESULT>;
    fn try_read_u32(&mut self) -> Result<Option<u32>, HRESULT>;
}

struct StreamReader<'a> {
    stream: &'a CheckedComPtr,
    total_read: usize,
}

impl<'a> StreamReader<'a> {
    fn new(stream: &'a CheckedComPtr) -> Self {
        Self {
            stream,
            total_read: 0,
        }
    }

    fn read_some(&mut self, dst: &mut [u8]) -> Result<usize, HRESULT> {
        if dst.is_empty() {
            return Ok(0);
        }
        let max_req = dst.len().min(0x4000);
        let mut got: u32 = 0;
        let hr = unsafe {
            self.stream.call_slot(
                3,
                dst.as_mut_ptr() as u64,
                max_req as u64,
                (&mut got as *mut u32) as u64,
            )?
        };
        if hr < 0 {
            return Err(hr);
        }
        let n = got as usize;
        if n > max_req {
            return Err(STG_E_READFAULT);
        }
        let next_total = self.total_read.checked_add(n).ok_or(STG_E_READFAULT)?;
        if next_total > MAX_LINK_BYTES {
            return Err(STG_E_READFAULT);
        }
        self.total_read = next_total;
        Ok(n)
    }
}

impl LinkReader for StreamReader<'_> {
    fn read_exact(&mut self, mut buf: &mut [u8]) -> Result<(), HRESULT> {
        if self
            .total_read
            .checked_add(buf.len())
            .is_none_or(|t| t > MAX_LINK_BYTES)
        {
            return Err(STG_E_READFAULT);
        }
        while !buf.is_empty() {
            let n = self.read_some(buf)?;
            if n == 0 {
                return Err(STG_E_READFAULT);
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }

    fn try_read_u32(&mut self) -> Result<Option<u32>, HRESULT> {
        let mut raw = [0u8; 4];
        let mut filled = 0usize;
        while filled < 4 {
            let n = self.read_some(&mut raw[filled..])?;
            if n == 0 {
                return if filled == 0 {
                    Ok(None)
                } else {
                    Err(STG_E_READFAULT)
                };
            }
            filled += n;
        }
        Ok(Some(u32::from_le_bytes(raw)))
    }
}

struct SliceReader<'a> {
    data: &'a [u8],
}

impl LinkReader for SliceReader<'_> {
    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), HRESULT> {
        let (head, tail) = self
            .data
            .split_at_checked(buf.len())
            .ok_or(STG_E_READFAULT)?;
        buf.copy_from_slice(head);
        self.data = tail;
        Ok(())
    }

    fn try_read_u32(&mut self) -> Result<Option<u32>, HRESULT> {
        if self.data.is_empty() {
            return Ok(None);
        }
        let mut raw = [0u8; 4];
        self.read_exact(&mut raw)?;
        Ok(Some(u32::from_le_bytes(raw)))
    }
}

fn read_shllink_string(reader: &mut impl LinkReader, wide: bool) -> Result<String, HRESULT> {
    let mut count_buf = [0u8; 2];
    reader.read_exact(&mut count_buf)?;
    let count = u16::from_le_bytes(count_buf) as usize;
    if count > MAX_LINK_TEXT_CHARS {
        return Err(E_FAIL);
    }
    let byte_len = if wide {
        count.checked_mul(2).ok_or(E_FAIL)?
    } else {
        count
    };
    let mut raw = alloc_zeroed_vec(byte_len)?;
    reader.read_exact(&mut raw)?;
    if wide {
        let mut units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        if units.last() == Some(&0) {
            units.pop();
        }
        String::from_utf16(&units).map_err(|_| E_FAIL)
    } else {
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(&raw);
        if trimmed.is_empty() {
            return Ok(String::new());
        }
        let wide_units = unsafe { mb_to_wide(0, 0, trimmed) }.map_err(hresult_from_win32)?;
        String::from_utf16(&wide_units).map_err(|_| E_FAIL)
    }
}

fn read_ms_shllink(reader: &mut impl LinkReader) -> Result<ShellLinkState, HRESULT> {
    let mut hdr = [0u8; SHLLINK_HEADER_SIZE];
    reader.read_exact(&mut hdr)?;
    if read_u32_le(&hdr[0..4]) != Some(SHLLINK_HEADER_SIZE as u32)
        || hdr[4..20] != CLSID_SHELL_LINK.to_bytes()
    {
        return Err(E_FAIL);
    }
    let flags = read_u32_le(&hdr[20..24]).ok_or(E_FAIL)?;
    let mut state = ShellLinkState {
        dirty: false,
        revision: 1,
        flags,
        file_attributes: read_u32_le(&hdr[24..28]).ok_or(E_FAIL)?,
        times: hdr[28..52].try_into().map_err(|_| E_FAIL)?,
        file_size: read_u32_le(&hdr[52..56]).ok_or(E_FAIL)?,
        icon_index: read_u32_le(&hdr[56..60]).ok_or(E_FAIL)? as i32,
        show_cmd: read_u32_le(&hdr[60..64]).ok_or(E_FAIL)? as i32,
        hotkey: read_u16_le(&hdr[64..66]).ok_or(E_FAIL)?,
        ..ShellLinkState::default()
    };

    if flags & SLDF_HAS_ID_LIST != 0 {
        let mut len_buf = [0u8; 2];
        reader.read_exact(&mut len_buf)?;
        let len = u16::from_le_bytes(len_buf) as usize;
        if len < 2 {
            return Err(E_FAIL);
        }
        let mut idlist = alloc_zeroed_vec(len)?;
        reader.read_exact(&mut idlist)?;
        validate_idlist_bytes(&idlist).ok_or(E_FAIL)?;
        state.idlist = Some(idlist);
    }

    if flags & SLDF_HAS_LINK_INFO != 0 {
        let mut len_buf = [0u8; 4];
        reader.read_exact(&mut len_buf)?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len < 0x1C {
            return Err(E_FAIL);
        }
        if len > MAX_LINK_BYTES {
            return Err(STG_E_READFAULT);
        }
        let mut info = alloc_zeroed_vec(len)?;
        info[..4].copy_from_slice(&len_buf);
        reader.read_exact(&mut info[4..])?;
        let header_size = read_u32_le(&info[4..8]).ok_or(E_FAIL)? as usize;
        if header_size > len || (header_size != 0x1C && header_size < 0x24) {
            return Err(E_FAIL);
        }
        state.link_info = Some(info);
    }

    let wide = flags & SLDF_UNICODE != 0;
    if flags & SLDF_HAS_NAME != 0 {
        state.description = Some(read_shllink_string(reader, wide)?);
    }
    if flags & SLDF_HAS_RELPATH != 0 {
        state.relative_path = Some(read_shllink_string(reader, wide)?);
    }
    if flags & SLDF_HAS_WORKINGDIR != 0 {
        state.working_dir = Some(read_shllink_string(reader, wide)?);
    }
    if flags & SLDF_HAS_ARGS != 0 {
        state.arguments = Some(read_shllink_string(reader, wide)?);
    }
    if flags & SLDF_HAS_ICONLOCATION != 0 {
        state.icon_location = Some(read_shllink_string(reader, wide)?);
    }

    while let Some(block_size_u32) = reader.try_read_u32()? {
        let block_size = block_size_u32 as usize;
        if block_size < 4 {
            break;
        }
        if block_size < DATABLOCK_HEADER_SIZE {
            return Err(E_FAIL);
        }
        if block_size > MAX_LINK_BYTES || state.extra_blocks.len() >= MAX_EXTRA_BLOCKS {
            return Err(STG_E_READFAULT);
        }
        let mut block = alloc_zeroed_vec(block_size)?;
        block[..4].copy_from_slice(&block_size_u32.to_le_bytes());
        reader.read_exact(&mut block[4..])?;
        let sig = read_u32_le(&block[4..8]).ok_or(E_FAIL)?;
        if sig == CONTAINER_SIG {
            return Err(E_FAIL);
        }
        state
            .extra_blocks
            .try_reserve(1)
            .map_err(|_| E_OUTOFMEMORY)?;
        state.extra_blocks.push(block);
    }

    Ok(state)
}

fn push_bounded(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), HRESULT> {
    let next_len = out.len().checked_add(bytes.len()).ok_or(STG_E_MEDIUMFULL)?;
    if next_len > MAX_LINK_BYTES {
        return Err(STG_E_MEDIUMFULL);
    }
    out.try_reserve(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;
    out.extend_from_slice(bytes);
    Ok(())
}

fn encode_shllink_string_wide(out: &mut Vec<u8>, s: &str) -> Result<(), HRESULT> {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.len() > MAX_LINK_TEXT_CHARS {
        return Err(E_FAIL);
    }
    let count = u16::try_from(units.len()).map_err(|_| E_FAIL)?;
    push_bounded(out, &count.to_le_bytes())?;
    let byte_len = units.len().checked_mul(2).ok_or(STG_E_MEDIUMFULL)?;
    let next_len = out.len().checked_add(byte_len).ok_or(STG_E_MEDIUMFULL)?;
    if next_len > MAX_LINK_BYTES {
        return Err(STG_E_MEDIUMFULL);
    }
    out.try_reserve(byte_len).map_err(|_| E_OUTOFMEMORY)?;
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    Ok(())
}

fn encode_ms_shllink(state: &ShellLinkState) -> Result<Vec<u8>, HRESULT> {
    let mut structural: u32 = 0;
    if state.idlist.is_some() {
        structural |= SLDF_HAS_ID_LIST;
    }
    if state.link_info.is_some() {
        structural |= SLDF_HAS_LINK_INFO;
    }
    if state.description.is_some() {
        structural |= SLDF_HAS_NAME | SLDF_UNICODE;
    }
    if state.relative_path.is_some() {
        structural |= SLDF_HAS_RELPATH | SLDF_UNICODE;
    }
    if state.working_dir.is_some() {
        structural |= SLDF_HAS_WORKINGDIR | SLDF_UNICODE;
    }
    if state.arguments.is_some() {
        structural |= SLDF_HAS_ARGS | SLDF_UNICODE;
    }
    if state.icon_location.is_some() {
        structural |= SLDF_HAS_ICONLOCATION | SLDF_UNICODE;
    }
    let flags = (state.flags & !SLDF_STRUCTURAL_MASK) | structural;

    let mut out = alloc_zeroed_vec(SHLLINK_HEADER_SIZE)?;
    out[0..4].copy_from_slice(&(SHLLINK_HEADER_SIZE as u32).to_le_bytes());
    out[4..20].copy_from_slice(&CLSID_SHELL_LINK.to_bytes());
    out[20..24].copy_from_slice(&flags.to_le_bytes());
    out[24..28].copy_from_slice(&state.file_attributes.to_le_bytes());
    out[28..52].copy_from_slice(&state.times);
    out[52..56].copy_from_slice(&state.file_size.to_le_bytes());
    out[56..60].copy_from_slice(&(state.icon_index as u32).to_le_bytes());
    out[60..64].copy_from_slice(&(state.show_cmd as u32).to_le_bytes());
    out[64..66].copy_from_slice(&state.hotkey.to_le_bytes());

    if let Some(ref idlist) = state.idlist {
        let len = u16::try_from(idlist.len()).map_err(|_| E_FAIL)?;
        push_bounded(&mut out, &len.to_le_bytes())?;
        push_bounded(&mut out, idlist)?;
    }
    if let Some(ref info) = state.link_info {
        push_bounded(&mut out, info)?;
    }
    if let Some(ref s) = state.description {
        encode_shllink_string_wide(&mut out, s)?;
    }
    if let Some(ref s) = state.relative_path {
        encode_shllink_string_wide(&mut out, s)?;
    }
    if let Some(ref s) = state.working_dir {
        encode_shllink_string_wide(&mut out, s)?;
    }
    if let Some(ref s) = state.arguments {
        encode_shllink_string_wide(&mut out, s)?;
    }
    if let Some(ref s) = state.icon_location {
        encode_shllink_string_wide(&mut out, s)?;
    }
    for block in &state.extra_blocks {
        push_bounded(&mut out, block)?;
    }
    push_bounded(&mut out, &0u32.to_le_bytes())?;
    Ok(out)
}

unsafe fn write_all_to_stream(stream: &CheckedComPtr, data: &[u8]) -> HRESULT {
    let mut offset = 0usize;
    while offset < data.len() {
        let chunk = (data.len() - offset).min(0x4000);
        let mut written: u32 = 0;
        let hr = match stream.call_slot(
            4,
            data[offset..].as_ptr() as u64,
            chunk as u64,
            (&mut written as *mut u32) as u64,
        ) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr < 0 {
            return hr;
        }
        let n = written as usize;
        if n == 0 || n > chunk {
            return STG_E_WRITEFAULT;
        }
        offset += n;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Real CLSID_ShellLink COM object (private live registry + operation pins)
// ---------------------------------------------------------------------------

/// Guest-visible COM face block containing ONLY the 5 vtable pointers.
/// Refcounts, mutexes, and all Rust-owned state live exclusively in
/// `LIVE_SHELL_LINKS`, never inside the guest-accessible allocation.
#[repr(C)]
struct ShellLinkStub {
    vtbl_link_w: *const usize,
    vtbl_link_a: *const usize,
    vtbl_data_list: *const usize,
    vtbl_persist_stream: *const usize,
    vtbl_persist_file: *const usize,
}

const _: () = assert!(std::mem::size_of::<ShellLinkStub>() == 5 * std::mem::size_of::<usize>());

#[derive(Clone, Copy)]
enum Face {
    LinkW,
    LinkA,
    DataList,
    PersistStream,
    PersistFile,
}

impl Face {
    const fn offset(self) -> usize {
        match self {
            Self::LinkW => std::mem::offset_of!(ShellLinkStub, vtbl_link_w),
            Self::LinkA => std::mem::offset_of!(ShellLinkStub, vtbl_link_a),
            Self::DataList => std::mem::offset_of!(ShellLinkStub, vtbl_data_list),
            Self::PersistStream => std::mem::offset_of!(ShellLinkStub, vtbl_persist_stream),
            Self::PersistFile => std::mem::offset_of!(ShellLinkStub, vtbl_persist_file),
        }
    }

    fn vtbl(self) -> *const usize {
        match self {
            Self::LinkW => ShellLinkRegistry::link_w_vtbl(),
            Self::LinkA => ShellLinkRegistry::link_a_vtbl(),
            Self::DataList => ShellLinkRegistry::data_list_vtbl(),
            Self::PersistStream => ShellLinkRegistry::persist_stream_vtbl(),
            Self::PersistFile => ShellLinkRegistry::persist_file_vtbl(),
        }
    }
}

struct ShellLinkInner {
    stub_base: usize,
    live: AtomicBool,
    active_ops: AtomicUsize,
    state: Mutex<ShellLinkState>,
}

impl Drop for ShellLinkInner {
    fn drop(&mut self) {
        if self.stub_base != 0 {
            unsafe {
                drop(Box::from_raw(self.stub_base as *mut ShellLinkStub));
            }
        }
    }
}

struct LiveEntry {
    refs: u32,
    inner: Arc<ShellLinkInner>,
}

static LIVE_SHELL_LINKS: LazyLock<Mutex<HashMap<usize, LiveEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Operation pin retaining `Arc<ShellLinkInner>` across guest callbacks and I/O.
/// Keeps `ShellLinkInner` and `ShellLinkStub` alive even if a reentrant callback
/// drops the final external COM reference to zero, while `is_live()` immediately
/// reports `false` so stale results are never committed to a dead instance.
struct OperationPin {
    inner: Arc<ShellLinkInner>,
}

impl OperationPin {
    fn acquire(inner: Arc<ShellLinkInner>) -> Self {
        inner.active_ops.fetch_add(1, Ordering::AcqRel);
        Self { inner }
    }

    fn is_live(&self) -> bool {
        self.inner.live.load(Ordering::Acquire)
    }
}

impl Drop for OperationPin {
    fn drop(&mut self) {
        self.inner.active_ops.fetch_sub(1, Ordering::AcqRel);
    }
}

static VTBL_LINK_W: OnceLock<[usize; 21]> = OnceLock::new();
static VTBL_LINK_A: OnceLock<[usize; 21]> = OnceLock::new();
static VTBL_DATA_LIST: OnceLock<[usize; 8]> = OnceLock::new();
static VTBL_PERSIST_STREAM: OnceLock<[usize; 8]> = OnceLock::new();
static VTBL_PERSIST_FILE: OnceLock<[usize; 9]> = OnceLock::new();

struct ShellLinkRegistry;

impl ShellLinkRegistry {
    fn link_w_vtbl() -> *const usize {
        register_vtable_once(&VTBL_LINK_W, || {
            [
                slw_qi as *const () as usize,
                slw_add_ref as *const () as usize,
                slw_release as *const () as usize,
                slw_get_path as *const () as usize,
                slw_get_id_list as *const () as usize,
                slw_set_id_list as *const () as usize,
                slw_get_description as *const () as usize,
                slw_set_description as *const () as usize,
                slw_get_working_dir as *const () as usize,
                slw_set_working_dir as *const () as usize,
                slw_get_arguments as *const () as usize,
                slw_set_arguments as *const () as usize,
                slw_get_hotkey as *const () as usize,
                slw_set_hotkey as *const () as usize,
                slw_get_show_cmd as *const () as usize,
                slw_set_show_cmd as *const () as usize,
                slw_get_icon_location as *const () as usize,
                slw_set_icon_location as *const () as usize,
                slw_set_relative_path as *const () as usize,
                slw_resolve as *const () as usize,
                slw_set_path as *const () as usize,
            ]
        })
    }

    fn link_a_vtbl() -> *const usize {
        register_vtable_once(&VTBL_LINK_A, || {
            [
                sla_qi as *const () as usize,
                sla_add_ref as *const () as usize,
                sla_release as *const () as usize,
                sla_get_path as *const () as usize,
                sla_get_id_list as *const () as usize,
                sla_set_id_list as *const () as usize,
                sla_get_description as *const () as usize,
                sla_set_description as *const () as usize,
                sla_get_working_dir as *const () as usize,
                sla_set_working_dir as *const () as usize,
                sla_get_arguments as *const () as usize,
                sla_set_arguments as *const () as usize,
                sla_get_hotkey as *const () as usize,
                sla_set_hotkey as *const () as usize,
                sla_get_show_cmd as *const () as usize,
                sla_set_show_cmd as *const () as usize,
                sla_get_icon_location as *const () as usize,
                sla_set_icon_location as *const () as usize,
                sla_set_relative_path as *const () as usize,
                sla_resolve as *const () as usize,
                sla_set_path as *const () as usize,
            ]
        })
    }

    fn data_list_vtbl() -> *const usize {
        register_vtable_once(&VTBL_DATA_LIST, || {
            [
                sldl_qi as *const () as usize,
                sldl_add_ref as *const () as usize,
                sldl_release as *const () as usize,
                sldl_add_data_block as *const () as usize,
                sldl_copy_data_block as *const () as usize,
                sldl_remove_data_block as *const () as usize,
                sldl_get_flags as *const () as usize,
                sldl_set_flags as *const () as usize,
            ]
        })
    }

    fn persist_stream_vtbl() -> *const usize {
        register_vtable_once(&VTBL_PERSIST_STREAM, || {
            [
                slps_qi as *const () as usize,
                slps_add_ref as *const () as usize,
                slps_release as *const () as usize,
                slps_get_class_id as *const () as usize,
                slps_is_dirty as *const () as usize,
                slps_load as *const () as usize,
                slps_save as *const () as usize,
                slps_get_size_max as *const () as usize,
            ]
        })
    }

    fn persist_file_vtbl() -> *const usize {
        register_vtable_once(&VTBL_PERSIST_FILE, || {
            [
                slpf_qi as *const () as usize,
                slpf_add_ref as *const () as usize,
                slpf_release as *const () as usize,
                slpf_get_class_id as *const () as usize,
                slpf_is_dirty as *const () as usize,
                slpf_load as *const () as usize,
                slpf_save as *const () as usize,
                slpf_save_completed as *const () as usize,
                slpf_get_cur_file as *const () as usize,
            ]
        })
    }

    fn create() -> Result<usize, HRESULT> {
        let stub = Box::into_raw(Box::new(ShellLinkStub {
            vtbl_link_w: Self::link_w_vtbl(),
            vtbl_link_a: Self::link_a_vtbl(),
            vtbl_data_list: Self::data_list_vtbl(),
            vtbl_persist_stream: Self::persist_stream_vtbl(),
            vtbl_persist_file: Self::persist_file_vtbl(),
        }));
        let base = stub as usize;
        let inner = Arc::new(ShellLinkInner {
            stub_base: base,
            live: AtomicBool::new(true),
            active_ops: AtomicUsize::new(0),
            state: Mutex::new(ShellLinkState::default()),
        });
        let mut table = LIVE_SHELL_LINKS.lock().unwrap_or_else(|e| e.into_inner());
        if table.contains_key(&base) {
            return Err(E_UNEXPECTED);
        }
        table.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        table.insert(base, LiveEntry { refs: 1, inner });
        Ok(base)
    }

    unsafe fn pin(this: *mut c_void, face: Face) -> Option<OperationPin> {
        if this.is_null() {
            return None;
        }
        let base = (this as usize).checked_sub(face.offset())?;
        let inner = {
            let table = LIVE_SHELL_LINKS.lock().unwrap_or_else(|e| e.into_inner());
            let entry = table.get(&base)?;
            if entry.refs == 0 {
                return None;
            }
            Arc::clone(&entry.inner)
        };
        if this.cast::<*const usize>().read_unaligned() != face.vtbl() {
            return None;
        }
        Some(OperationPin::acquire(inner))
    }

    unsafe fn qi(
        this: *mut c_void,
        face: Face,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() || !writable(ppv, 1) {
            return E_POINTER;
        }
        write_null_out(ppv);
        if riid.is_null() || !accessible(riid.cast::<u8>(), 16, false) {
            return E_POINTER;
        }
        let Some(iid) = read_guid_from_bytes(riid.cast::<u8>()) else {
            return E_POINTER;
        };
        let Some(pin) = Self::pin(this, face) else {
            return E_INVALIDARG;
        };
        let target_face = if iid == IID_IUnknown || iid == IID_ISHELL_LINK_W {
            Face::LinkW
        } else if iid == IID_ISHELL_LINK_A {
            Face::LinkA
        } else if iid == IID_ISHELL_LINK_DATA_LIST {
            Face::DataList
        } else if iid == IID_IPersist || iid == IID_IPERSIST_STREAM {
            Face::PersistStream
        } else if iid == IID_IPERSIST_FILE {
            Face::PersistFile
        } else {
            return E_NOINTERFACE;
        };
        let base = pin.inner.stub_base;
        {
            let mut table = LIVE_SHELL_LINKS.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = table.get_mut(&base) else {
                return E_INVALIDARG;
            };
            if !Arc::ptr_eq(&entry.inner, &pin.inner) || entry.refs == 0 {
                return E_INVALIDARG;
            }
            let Some(next) = entry.refs.checked_add(1) else {
                return E_OUTOFMEMORY;
            };
            entry.refs = next;
        }
        let target = (base + target_face.offset()) as *mut c_void;
        ppv.write_unaligned(target);
        S_OK
    }

    unsafe fn add_ref(this: *mut c_void, face: Face) -> ULONG {
        let Some(pin) = Self::pin(this, face) else {
            return 0;
        };
        let base = pin.inner.stub_base;
        let mut table = LIVE_SHELL_LINKS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.get_mut(&base) else {
            return 0;
        };
        if !Arc::ptr_eq(&entry.inner, &pin.inner) || entry.refs == 0 {
            return 0;
        }
        entry.refs = entry.refs.saturating_add(1);
        entry.refs
    }

    unsafe fn release(this: *mut c_void, face: Face) -> ULONG {
        let Some(pin) = Self::pin(this, face) else {
            return 0;
        };
        let base = pin.inner.stub_base;
        let (remaining, retired) = {
            let mut table = LIVE_SHELL_LINKS.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = table.get_mut(&base) else {
                return 0;
            };
            if !Arc::ptr_eq(&entry.inner, &pin.inner) || entry.refs == 0 {
                return 0;
            }
            if entry.refs == 1 {
                entry.refs = 0;
                entry.inner.live.store(false, Ordering::Release);
                (0, table.remove(&base))
            } else {
                entry.refs -= 1;
                (entry.refs, None)
            }
        };
        drop(retired);
        drop(pin);
        remaining
    }
}

/// Returns `true` when `clsid` is `CLSID_ShellLink` (`{00021401-0000-0000-c000-000000000046}`).
pub(in crate::misc) fn is_class(clsid: &Guid) -> bool {
    *clsid == CLSID_SHELL_LINK
}

/// Creates a real `CLSID_ShellLink` COM object supporting `IShellLinkW`,
/// `IShellLinkA`, `IShellLinkDataList`, `IPersistStream`, and `IPersistFile`.
pub(super) unsafe fn create_instance(
    clsid: &Guid,
    iid: &Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    if *clsid != CLSID_SHELL_LINK {
        return None;
    }
    if out.is_null() || !writable(out, 1) {
        return Some(E_POINTER);
    }
    write_null_out(out);
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    let base = match ShellLinkRegistry::create() {
        Ok(b) => b,
        Err(hr) => return Some(hr),
    };
    let raw = base as *mut c_void;
    let hr = ShellLinkRegistry::qi(raw, Face::LinkW, iid as *const Guid, out);
    ShellLinkRegistry::release(raw, Face::LinkW);
    Some(hr)
}

// ---------------------------------------------------------------------------
// Shared IShellLinkW / IShellLinkA helpers
// ---------------------------------------------------------------------------

unsafe fn link_get_id_list(this: *mut c_void, face: Face, ppidl: *mut *mut u8) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, face) else {
        return E_INVALIDARG;
    };
    if ppidl.is_null() || !writable(ppidl, 1) {
        return E_POINTER;
    }
    ppidl.write_unaligned(null_mut());
    let bytes = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.idlist.clone()
    };
    let Some(bytes) = bytes else {
        return S_FALSE;
    };
    let alloc = alloc_cotask_bytes(&bytes);
    if alloc.is_null() {
        return E_OUTOFMEMORY;
    }
    if !writable(ppidl, 1) {
        ILFree(alloc);
        return E_POINTER;
    }
    ppidl.write_unaligned(alloc);
    S_OK
}

unsafe fn link_set_id_list(this: *mut c_void, face: Face, pidl: *const u8) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, face) else {
        return E_INVALIDARG;
    };
    let parsed = if pidl.is_null() {
        None
    } else {
        let Some(bytes) = read_pidl_bytes_checked(pidl) else {
            return E_INVALIDARG;
        };
        if bytes.len() > u16::MAX as usize {
            return E_INVALIDARG;
        }
        Some(bytes)
    };
    let path = parsed.as_deref().and_then(decode_pidl_bytes_to_path);
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.idlist = parsed;
    state.path = path;
    state.mark_dirty();
    S_OK
}

unsafe fn link_get_hotkey(this: *mut c_void, face: Face, out: *mut u16) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, face) else {
        return E_INVALIDARG;
    };
    if out.is_null() || !writable(out, 1) {
        return E_POINTER;
    }
    let hk = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .hotkey;
    out.write_unaligned(hk);
    S_OK
}

unsafe fn link_set_hotkey(this: *mut c_void, face: Face, hk: u16) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, face) else {
        return E_INVALIDARG;
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.hotkey = hk;
    state.mark_dirty();
    S_OK
}

unsafe fn link_get_show_cmd(this: *mut c_void, face: Face, out: *mut i32) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, face) else {
        return E_INVALIDARG;
    };
    if out.is_null() || !writable(out, 1) {
        return E_POINTER;
    }
    let cmd = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .show_cmd;
    out.write_unaligned(cmd);
    S_OK
}

unsafe fn link_set_show_cmd(this: *mut c_void, face: Face, cmd: i32) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, face) else {
        return E_INVALIDARG;
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.show_cmd = cmd;
    state.mark_dirty();
    S_OK
}

unsafe fn link_set_path_str(this: *mut c_void, face: Face, value: Option<String>) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, face) else {
        return E_INVALIDARG;
    };
    let idlist = value
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(|s| build_pidl_bytes_for_path(s, false, 0, 0x20));
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.path = value;
    state.idlist = idlist;
    state.mark_dirty();
    S_OK
}

unsafe fn link_resolve(this: *mut c_void, face: Face) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, face) else {
        return E_INVALIDARG;
    };
    let target = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.effective_path()
    };
    let Some(path) = target else {
        return S_FALSE;
    };
    let wide = to_wide_z(&path);
    if GetFileAttributesW(wide.as_ptr()) == INVALID_FILE_ATTRIBUTES {
        return hresult_from_win32(last_error());
    }
    S_OK
}

unsafe fn write_find_data_header(
    pfd: *mut c_void,
    size: usize,
    file_attributes: u32,
    times: &[u8; 24],
    file_size: u32,
) {
    let dst = pfd.cast::<u8>();
    dst.write_bytes(0, size);
    dst.cast::<u32>().write_unaligned(file_attributes);
    ptr::copy_nonoverlapping(times.as_ptr(), dst.add(4), 24);
    dst.add(32).cast::<u32>().write_unaligned(file_size);
}

// ---------------------------------------------------------------------------
// IShellLinkW vtable methods
// ---------------------------------------------------------------------------

unsafe extern "win64" fn slw_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ShellLinkRegistry::qi(this, Face::LinkW, riid, ppv)
}

unsafe extern "win64" fn slw_add_ref(this: *mut c_void) -> ULONG {
    ShellLinkRegistry::add_ref(this, Face::LinkW)
}

unsafe extern "win64" fn slw_release(this: *mut c_void) -> ULONG {
    ShellLinkRegistry::release(this, Face::LinkW)
}

unsafe extern "win64" fn slw_get_path(
    this: *mut c_void,
    psz_file: LPWSTR,
    cch: i32,
    pfd: *mut c_void,
    _flags: u32,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkW) else {
        return E_INVALIDARG;
    };
    if psz_file.is_null() || cch <= 0 {
        return E_INVALIDARG;
    }
    let cap = cch as usize;
    let Some(file_bytes) = cap.checked_mul(2) else {
        return E_INVALIDARG;
    };
    if !writable(psz_file, cap) {
        return E_POINTER;
    }
    if !pfd.is_null() {
        if !writable(pfd.cast::<u8>(), WIN32_FIND_DATAW_SIZE) {
            return E_POINTER;
        }
        if ranges_overlap(
            psz_file as usize,
            file_bytes,
            pfd as usize,
            WIN32_FIND_DATAW_SIZE,
        ) {
            return E_INVALIDARG;
        }
    }
    let (path, attrs, times, fsize) = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            state.effective_path(),
            state.file_attributes,
            state.times,
            state.file_size,
        )
    };
    if !pfd.is_null() {
        write_find_data_header(pfd, WIN32_FIND_DATAW_SIZE, attrs, &times, fsize);
    }
    write_wide_trunc_unaligned(path.as_deref().unwrap_or(""), psz_file, cap);
    if path.is_some() {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn slw_get_id_list(this: *mut c_void, ppidl: *mut *mut u8) -> HRESULT {
    link_get_id_list(this, Face::LinkW, ppidl)
}

unsafe extern "win64" fn slw_set_id_list(this: *mut c_void, pidl: *const u8) -> HRESULT {
    link_set_id_list(this, Face::LinkW, pidl)
}

unsafe extern "win64" fn slw_get_description(
    this: *mut c_void,
    buf: LPWSTR,
    cch: i32,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkW) else {
        return E_INVALIDARG;
    };
    let val = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .description
        .clone();
    copy_optional_wide_out(val.as_deref(), buf, cch)
}

unsafe extern "win64" fn slw_set_description(this: *mut c_void, text: LPCWSTR) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkW) else {
        return E_INVALIDARG;
    };
    let val = match read_optional_wide(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.description = val;
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn slw_get_working_dir(
    this: *mut c_void,
    buf: LPWSTR,
    cch: i32,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkW) else {
        return E_INVALIDARG;
    };
    let val = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .working_dir
        .clone();
    copy_optional_wide_out(val.as_deref(), buf, cch)
}

unsafe extern "win64" fn slw_set_working_dir(this: *mut c_void, text: LPCWSTR) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkW) else {
        return E_INVALIDARG;
    };
    let val = match read_optional_wide(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.working_dir = val;
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn slw_get_arguments(this: *mut c_void, buf: LPWSTR, cch: i32) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkW) else {
        return E_INVALIDARG;
    };
    let val = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .arguments
        .clone();
    copy_optional_wide_out(val.as_deref(), buf, cch)
}

unsafe extern "win64" fn slw_set_arguments(this: *mut c_void, text: LPCWSTR) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkW) else {
        return E_INVALIDARG;
    };
    let val = match read_optional_wide(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.arguments = val;
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn slw_get_hotkey(this: *mut c_void, out: *mut u16) -> HRESULT {
    link_get_hotkey(this, Face::LinkW, out)
}

unsafe extern "win64" fn slw_set_hotkey(this: *mut c_void, hk: u16) -> HRESULT {
    link_set_hotkey(this, Face::LinkW, hk)
}

unsafe extern "win64" fn slw_get_show_cmd(this: *mut c_void, out: *mut i32) -> HRESULT {
    link_get_show_cmd(this, Face::LinkW, out)
}

unsafe extern "win64" fn slw_set_show_cmd(this: *mut c_void, cmd: i32) -> HRESULT {
    link_set_show_cmd(this, Face::LinkW, cmd)
}

unsafe extern "win64" fn slw_get_icon_location(
    this: *mut c_void,
    buf: LPWSTR,
    cch: i32,
    pi_icon: *mut i32,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkW) else {
        return E_INVALIDARG;
    };
    if buf.is_null() || cch <= 0 {
        return E_INVALIDARG;
    }
    let cap = cch as usize;
    let Some(buf_bytes) = cap.checked_mul(2) else {
        return E_INVALIDARG;
    };
    if !writable(buf, cap) {
        return E_POINTER;
    }
    if !pi_icon.is_null() {
        if !writable(pi_icon, 1) {
            return E_POINTER;
        }
        if ranges_overlap(buf as usize, buf_bytes, pi_icon as usize, 4) {
            return E_INVALIDARG;
        }
    }
    let (val, idx) = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.icon_location.clone(), state.icon_index)
    };
    write_wide_trunc_unaligned(val.as_deref().unwrap_or(""), buf, cap);
    if !pi_icon.is_null() {
        pi_icon.write_unaligned(idx);
    }
    S_OK
}

unsafe extern "win64" fn slw_set_icon_location(
    this: *mut c_void,
    text: LPCWSTR,
    icon_idx: i32,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkW) else {
        return E_INVALIDARG;
    };
    let val = match read_optional_wide(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.icon_location = val;
    state.icon_index = icon_idx;
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn slw_set_relative_path(
    this: *mut c_void,
    text: LPCWSTR,
    _reserved: u32,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkW) else {
        return E_INVALIDARG;
    };
    let val = match read_optional_wide(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.relative_path = val;
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn slw_resolve(this: *mut c_void, _hwnd: HWND, _flags: u32) -> HRESULT {
    link_resolve(this, Face::LinkW)
}

unsafe extern "win64" fn slw_set_path(this: *mut c_void, text: LPCWSTR) -> HRESULT {
    let val = match read_optional_wide(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    link_set_path_str(this, Face::LinkW, val)
}

// ---------------------------------------------------------------------------
// IShellLinkA vtable methods
// ---------------------------------------------------------------------------

unsafe extern "win64" fn sla_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ShellLinkRegistry::qi(this, Face::LinkA, riid, ppv)
}

unsafe extern "win64" fn sla_add_ref(this: *mut c_void) -> ULONG {
    ShellLinkRegistry::add_ref(this, Face::LinkA)
}

unsafe extern "win64" fn sla_release(this: *mut c_void) -> ULONG {
    ShellLinkRegistry::release(this, Face::LinkA)
}

unsafe extern "win64" fn sla_get_path(
    this: *mut c_void,
    psz_file: LPSTR,
    cch: i32,
    pfd: *mut c_void,
    _flags: u32,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkA) else {
        return E_INVALIDARG;
    };
    if psz_file.is_null() || cch <= 0 {
        return E_INVALIDARG;
    }
    let cap = cch as usize;
    if !writable(psz_file, cap) {
        return E_POINTER;
    }
    if !pfd.is_null() {
        if !writable(pfd.cast::<u8>(), WIN32_FIND_DATAA_SIZE) {
            return E_POINTER;
        }
        if ranges_overlap(psz_file as usize, cap, pfd as usize, WIN32_FIND_DATAA_SIZE) {
            return E_INVALIDARG;
        }
    }
    let (path, attrs, times, fsize) = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            state.effective_path(),
            state.file_attributes,
            state.times,
            state.file_size,
        )
    };
    if !pfd.is_null() {
        write_find_data_header(pfd, WIN32_FIND_DATAA_SIZE, attrs, &times, fsize);
    }
    write_ansi_trunc_unaligned(path.as_deref().unwrap_or(""), psz_file, cap);
    if path.is_some() {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn sla_get_id_list(this: *mut c_void, ppidl: *mut *mut u8) -> HRESULT {
    link_get_id_list(this, Face::LinkA, ppidl)
}

unsafe extern "win64" fn sla_set_id_list(this: *mut c_void, pidl: *const u8) -> HRESULT {
    link_set_id_list(this, Face::LinkA, pidl)
}

unsafe extern "win64" fn sla_get_description(this: *mut c_void, buf: LPSTR, cch: i32) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkA) else {
        return E_INVALIDARG;
    };
    let val = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .description
        .clone();
    copy_optional_ansi_out(val.as_deref(), buf, cch)
}

unsafe extern "win64" fn sla_set_description(this: *mut c_void, text: LPCSTR) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkA) else {
        return E_INVALIDARG;
    };
    let val = match read_optional_ansi(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.description = val;
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn sla_get_working_dir(this: *mut c_void, buf: LPSTR, cch: i32) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkA) else {
        return E_INVALIDARG;
    };
    let val = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .working_dir
        .clone();
    copy_optional_ansi_out(val.as_deref(), buf, cch)
}

unsafe extern "win64" fn sla_set_working_dir(this: *mut c_void, text: LPCSTR) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkA) else {
        return E_INVALIDARG;
    };
    let val = match read_optional_ansi(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.working_dir = val;
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn sla_get_arguments(this: *mut c_void, buf: LPSTR, cch: i32) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkA) else {
        return E_INVALIDARG;
    };
    let val = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .arguments
        .clone();
    copy_optional_ansi_out(val.as_deref(), buf, cch)
}

unsafe extern "win64" fn sla_set_arguments(this: *mut c_void, text: LPCSTR) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkA) else {
        return E_INVALIDARG;
    };
    let val = match read_optional_ansi(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.arguments = val;
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn sla_get_hotkey(this: *mut c_void, out: *mut u16) -> HRESULT {
    link_get_hotkey(this, Face::LinkA, out)
}

unsafe extern "win64" fn sla_set_hotkey(this: *mut c_void, hk: u16) -> HRESULT {
    link_set_hotkey(this, Face::LinkA, hk)
}

unsafe extern "win64" fn sla_get_show_cmd(this: *mut c_void, out: *mut i32) -> HRESULT {
    link_get_show_cmd(this, Face::LinkA, out)
}

unsafe extern "win64" fn sla_set_show_cmd(this: *mut c_void, cmd: i32) -> HRESULT {
    link_set_show_cmd(this, Face::LinkA, cmd)
}

unsafe extern "win64" fn sla_get_icon_location(
    this: *mut c_void,
    buf: LPSTR,
    cch: i32,
    pi_icon: *mut i32,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkA) else {
        return E_INVALIDARG;
    };
    if buf.is_null() || cch <= 0 {
        return E_INVALIDARG;
    }
    let cap = cch as usize;
    if !writable(buf, cap) {
        return E_POINTER;
    }
    if !pi_icon.is_null() {
        if !writable(pi_icon, 1) {
            return E_POINTER;
        }
        if ranges_overlap(buf as usize, cap, pi_icon as usize, 4) {
            return E_INVALIDARG;
        }
    }
    let (val, idx) = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.icon_location.clone(), state.icon_index)
    };
    write_ansi_trunc_unaligned(val.as_deref().unwrap_or(""), buf, cap);
    if !pi_icon.is_null() {
        pi_icon.write_unaligned(idx);
    }
    S_OK
}

unsafe extern "win64" fn sla_set_icon_location(
    this: *mut c_void,
    text: LPCSTR,
    icon_idx: i32,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkA) else {
        return E_INVALIDARG;
    };
    let val = match read_optional_ansi(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.icon_location = val;
    state.icon_index = icon_idx;
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn sla_set_relative_path(
    this: *mut c_void,
    text: LPCSTR,
    _reserved: u32,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::LinkA) else {
        return E_INVALIDARG;
    };
    let val = match read_optional_ansi(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.relative_path = val;
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn sla_resolve(this: *mut c_void, _hwnd: HWND, _flags: u32) -> HRESULT {
    link_resolve(this, Face::LinkA)
}

unsafe extern "win64" fn sla_set_path(this: *mut c_void, text: LPCSTR) -> HRESULT {
    let val = match read_optional_ansi(text) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    link_set_path_str(this, Face::LinkA, val)
}

// ---------------------------------------------------------------------------
// IShellLinkDataList vtable methods (Win2000 0x7cf3ea00 / XP 0x7cb07c01)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn sldl_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ShellLinkRegistry::qi(this, Face::DataList, riid, ppv)
}

unsafe extern "win64" fn sldl_add_ref(this: *mut c_void) -> ULONG {
    ShellLinkRegistry::add_ref(this, Face::DataList)
}

unsafe extern "win64" fn sldl_release(this: *mut c_void) -> ULONG {
    ShellLinkRegistry::release(this, Face::DataList)
}

unsafe extern "win64" fn sldl_add_data_block(
    this: *mut c_void,
    p_data_block: *const c_void,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::DataList) else {
        return E_INVALIDARG;
    };
    let block = match snapshot_data_block(p_data_block) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.extra_blocks.len() >= MAX_EXTRA_BLOCKS {
        return E_OUTOFMEMORY;
    }
    if state.extra_blocks.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    state.extra_blocks.push(block);
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn sldl_copy_data_block(
    this: *mut c_void,
    dw_sig: DWORD,
    pp_data_block: *mut *mut c_void,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::DataList) else {
        return E_INVALIDARG;
    };
    if pp_data_block.is_null() || !writable(pp_data_block, 1) {
        return E_POINTER;
    }
    pp_data_block.write_unaligned(null_mut());
    if dw_sig == CONTAINER_SIG {
        return E_FAIL;
    }
    let found = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .extra_blocks
            .iter()
            .find(|b| b.len() >= DATABLOCK_HEADER_SIZE && read_u32_le(&b[4..8]) == Some(dw_sig))
            .cloned()
    };
    let Some(bytes) = found else {
        return E_FAIL;
    };
    // Allocate outside the lock (Win2000 0x7cfce0df: LocalAlloc(LPTR, cbSize)).
    let copy = LocalAlloc(LMEM_ZEROINIT, bytes.len());
    if copy.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), copy.cast::<u8>(), bytes.len());
    if !writable(pp_data_block, 1) {
        LocalFree(copy);
        return E_POINTER;
    }
    pp_data_block.write_unaligned(copy);
    S_OK
}

unsafe extern "win64" fn sldl_remove_data_block(this: *mut c_void, dw_sig: DWORD) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::DataList) else {
        return E_INVALIDARG;
    };
    if dw_sig == CONTAINER_SIG {
        return S_FALSE;
    }
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = state
        .extra_blocks
        .iter()
        .position(|b| b.len() >= DATABLOCK_HEADER_SIZE && read_u32_le(&b[4..8]) == Some(dw_sig))
    else {
        // S_FALSE is SUCCEEDED(hr) for IShellLinkDataList callers while letting
        // Link_RemoveExtraDataSection distinguish absent (FALSE) from removed (TRUE).
        return S_FALSE;
    };
    state.extra_blocks.remove(pos);
    state.mark_dirty();
    S_OK
}

unsafe extern "win64" fn sldl_get_flags(this: *mut c_void, pdw_flags: *mut DWORD) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::DataList) else {
        return E_INVALIDARG;
    };
    if pdw_flags.is_null() || !writable(pdw_flags, 1) {
        return E_POINTER;
    }
    let flags = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .flags;
    pdw_flags.write_unaligned(flags);
    S_OK
}

unsafe extern "win64" fn sldl_set_flags(this: *mut c_void, dw_flags: DWORD) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::DataList) else {
        return E_INVALIDARG;
    };
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    // Matches Win2000 0x7cfce149 and XP SP3 0x7cb07c5b: S_OK + dirty if changed, S_FALSE if same.
    if state.flags == dw_flags {
        return S_FALSE;
    }
    state.flags = dw_flags;
    state.mark_dirty();
    S_OK
}

// ---------------------------------------------------------------------------
// IPersistStream vtable methods (operation-pinned + revision-validated)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn slps_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ShellLinkRegistry::qi(this, Face::PersistStream, riid, ppv)
}

unsafe extern "win64" fn slps_add_ref(this: *mut c_void) -> ULONG {
    ShellLinkRegistry::add_ref(this, Face::PersistStream)
}

unsafe extern "win64" fn slps_release(this: *mut c_void) -> ULONG {
    ShellLinkRegistry::release(this, Face::PersistStream)
}

unsafe extern "win64" fn slps_get_class_id(this: *mut c_void, pclsid: *mut Guid) -> HRESULT {
    let Some(_pin) = ShellLinkRegistry::pin(this, Face::PersistStream) else {
        return E_INVALIDARG;
    };
    if pclsid.is_null() || !writable(pclsid.cast::<u8>(), 16) {
        return E_POINTER;
    }
    pclsid.write_unaligned(CLSID_SHELL_LINK);
    S_OK
}

unsafe extern "win64" fn slps_is_dirty(this: *mut c_void) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::PersistStream) else {
        return E_INVALIDARG;
    };
    let dirty = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dirty;
    if dirty {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn slps_load(this: *mut c_void, pstm: *mut c_void) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::PersistStream) else {
        return E_INVALIDARG;
    };
    if pstm.is_null() {
        return E_INVALIDARG;
    }
    let stream = match CheckedComPtr::retain(pstm) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if let Err(hr) = com_iface::method(stream.as_ptr(), 3) {
        return hr;
    }
    let start_rev = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.revision
    };
    // Read bounded MS-SHLLINK record with no internal lock held; `pin` keeps
    // `ShellLinkInner` and `ShellLinkStub` alive across guest callbacks.
    let mut reader = StreamReader::new(&stream);
    let parsed = match read_ms_shllink(&mut reader) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    drop(stream);
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !pin.is_live() || state.revision != start_rev {
        return E_UNEXPECTED;
    }
    let next_rev = start_rev.wrapping_add(1).max(1);
    *state = parsed;
    state.revision = next_rev;
    S_OK
}

unsafe extern "win64" fn slps_save(
    this: *mut c_void,
    pstm: *mut c_void,
    clear_dirty: BOOL,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::PersistStream) else {
        return E_INVALIDARG;
    };
    if pstm.is_null() {
        return E_INVALIDARG;
    }
    let stream = match CheckedComPtr::retain(pstm) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    if let Err(hr) = com_iface::method(stream.as_ptr(), 4) {
        return hr;
    }
    let (encoded, saved_rev) = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        match encode_ms_shllink(&state) {
            Ok(bytes) => (bytes, state.revision),
            Err(hr) => return hr,
        }
    };
    let hr = write_all_to_stream(&stream, &encoded);
    drop(stream);
    if hr < 0 {
        return hr;
    }
    if clear_dirty != FALSE {
        let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if pin.is_live() && state.revision == saved_rev {
            state.dirty = false;
        }
    }
    S_OK
}

unsafe extern "win64" fn slps_get_size_max(this: *mut c_void, pcb_size: *mut u64) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::PersistStream) else {
        return E_INVALIDARG;
    };
    if pcb_size.is_null() || !writable(pcb_size, 1) {
        return E_POINTER;
    }
    let encoded = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        encode_ms_shllink(&state)
    };
    match encoded {
        Ok(bytes) => {
            if !writable(pcb_size, 1) {
                return E_POINTER;
            }
            pcb_size.write_unaligned(bytes.len() as u64);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// IPersistFile vtable methods (staged sharing-aware persistence)
// ---------------------------------------------------------------------------

fn load_open_params(dw_mode: DWORD) -> Result<(u32, u32), HRESULT> {
    if (dw_mode & 0x0000_000F) > STGM_READWRITE
        || (dw_mode & (STGM_CREATE | STGM_TRANSACTED | STGM_CONVERT | STGM_DELETEONRELEASE)) != 0
    {
        return Err(STG_E_INVALIDFLAG);
    }
    let access = if (dw_mode & 0x0000_000F) != 0 {
        GENERIC_READ | GENERIC_WRITE
    } else {
        GENERIC_READ
    };
    let share = match dw_mode & 0x0000_00F0 {
        0 | STGM_SHARE_DENY_WRITE => FILE_SHARE_READ | FILE_SHARE_DELETE,
        STGM_SHARE_EXCLUSIVE => 0,
        STGM_SHARE_DENY_READ => FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        STGM_SHARE_DENY_NONE => FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        _ => return Err(STG_E_INVALIDFLAG),
    };
    Ok((access, share))
}

unsafe extern "win64" fn slpf_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ShellLinkRegistry::qi(this, Face::PersistFile, riid, ppv)
}

unsafe extern "win64" fn slpf_add_ref(this: *mut c_void) -> ULONG {
    ShellLinkRegistry::add_ref(this, Face::PersistFile)
}

unsafe extern "win64" fn slpf_release(this: *mut c_void) -> ULONG {
    ShellLinkRegistry::release(this, Face::PersistFile)
}

unsafe extern "win64" fn slpf_get_class_id(this: *mut c_void, pclsid: *mut Guid) -> HRESULT {
    let Some(_pin) = ShellLinkRegistry::pin(this, Face::PersistFile) else {
        return E_INVALIDARG;
    };
    if pclsid.is_null() || !writable(pclsid.cast::<u8>(), 16) {
        return E_POINTER;
    }
    pclsid.write_unaligned(CLSID_SHELL_LINK);
    S_OK
}

unsafe extern "win64" fn slpf_is_dirty(this: *mut c_void) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::PersistFile) else {
        return E_INVALIDARG;
    };
    let dirty = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dirty;
    if dirty {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn slpf_load(
    this: *mut c_void,
    psz_file_name: LPCWSTR,
    dw_mode: DWORD,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::PersistFile) else {
        return E_INVALIDARG;
    };
    let path = match read_optional_wide(psz_file_name) {
        Ok(Some(p)) if !p.is_empty() => p,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };
    let (access, share) = match load_open_params(dw_mode) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let start_rev = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.revision
    };
    let wide = to_wide_z(&path);
    let h = CreateFileW(
        wide.as_ptr(),
        access,
        share,
        null_mut(),
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL,
    );
    if h == INVALID_HANDLE_VALUE {
        return hresult_from_win32(last_error());
    }
    let handle_guard = HandleGuard(h);
    if !get_file(h).is_some_and(|f| f.kind == FileKind::Disk) {
        return hresult_from_win32(err::ERROR_ACCESS_DENIED);
    }
    let mut file_size: i64 = 0;
    if GetFileSizeEx(h, &mut file_size) == FALSE {
        return hresult_from_win32(last_error());
    }
    if file_size < 0 || file_size as usize > MAX_LINK_BYTES {
        return STG_E_READFAULT;
    }
    let mut data = Vec::<u8>::new();
    if data.try_reserve_exact(file_size as usize).is_err() {
        return E_OUTOFMEMORY;
    }
    let mut buf = [0u8; 4096];
    loop {
        let mut got: u32 = 0;
        if ReadFile(h, buf.as_mut_ptr().cast(), buf.len() as u32, &mut got, null_mut()) == FALSE {
            return hresult_from_win32(last_error());
        }
        if got == 0 {
            break;
        }
        let n = got as usize;
        if n > buf.len() || data.len().checked_add(n).is_none_or(|t| t > MAX_LINK_BYTES) {
            return STG_E_READFAULT;
        }
        if data.try_reserve(n).is_err() {
            return E_OUTOFMEMORY;
        }
        data.extend_from_slice(&buf[..n]);
    }
    drop(handle_guard);
    let mut reader = SliceReader { data: &data };
    let mut parsed = match read_ms_shllink(&mut reader) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    parsed.cur_file = Some(path);
    let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !pin.is_live() || state.revision != start_rev {
        return E_UNEXPECTED;
    }
    let next_rev = start_rev.wrapping_add(1).max(1);
    *state = parsed;
    state.revision = next_rev;
    S_OK
}

unsafe extern "win64" fn slpf_save(
    this: *mut c_void,
    psz_file_name: LPCWSTR,
    f_remember: BOOL,
) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::PersistFile) else {
        return E_INVALIDARG;
    };
    let explicit = match read_optional_wide(psz_file_name) {
        Ok(Some(p)) if p.is_empty() => return E_INVALIDARG,
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let (target_path, encoded, saved_rev) = {
        let state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let path = match explicit.clone().or_else(|| state.cur_file.clone()) {
            Some(p) if !p.is_empty() => p,
            _ => return E_INVALIDARG,
        };
        let encoded = match encode_ms_shllink(&state) {
            Ok(b) => b,
            Err(hr) => return hr,
        };
        (path, encoded, state.revision)
    };
    // Stage into a sibling O_CREAT|O_EXCL temporary file and atomically swap
    // via `kernel32::file::staging::Slot` (enforces Win32 share leases,
    // read-only / symlink / mount protection, and leaves the destination
    // intact on any failure — never destructive CREATE_ALWAYS).
    let dest = match Slot::destination(&target_path) {
        Ok(slot) => slot,
        Err(code) => return hresult_from_win32(code),
    };
    let temp = match dest.temporary("slk") {
        Ok(t) => t,
        Err(code) => return hresult_from_win32(code),
    };
    if let Err(code) = temp.write_all(&encoded) {
        return hresult_from_win32(code);
    }
    if let Err(code) = dest.install(temp) {
        return hresult_from_win32(code);
    }
    if f_remember != FALSE || explicit.is_none() {
        let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if pin.is_live() && state.revision == saved_rev {
            if f_remember != FALSE {
                state.cur_file = Some(target_path);
            }
            state.dirty = false;
        }
    }
    S_OK
}

unsafe extern "win64" fn slpf_save_completed(this: *mut c_void, psz_file_name: LPCWSTR) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::PersistFile) else {
        return E_INVALIDARG;
    };
    let explicit = match read_optional_wide(psz_file_name) {
        Ok(Some(p)) if p.is_empty() => return E_INVALIDARG,
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if let Some(path) = explicit {
        let mut state = pin.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.cur_file = Some(path);
        state.bump_revision();
    }
    S_OK
}

unsafe extern "win64" fn slpf_get_cur_file(this: *mut c_void, ppsz_file_name: *mut LPWSTR) -> HRESULT {
    let Some(pin) = ShellLinkRegistry::pin(this, Face::PersistFile) else {
        return E_INVALIDARG;
    };
    if ppsz_file_name.is_null() || !writable(ppsz_file_name, 1) {
        return E_POINTER;
    }
    ppsz_file_name.write_unaligned(null_mut());
    let cur = pin
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cur_file
        .clone();
    let Some(path) = cur else {
        return S_FALSE;
    };
    let units = to_wide_z(&path);
    let Some(byte_len) = units.len().checked_mul(2) else {
        return E_OUTOFMEMORY;
    };
    let buf = CoTaskMemAlloc(byte_len).cast::<u16>();
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), buf.cast::<u8>(), byte_len);
    if !writable(ppsz_file_name, 1) {
        CoTaskMemFree(buf.cast());
        return E_POINTER;
    }
    ppsz_file_name.write_unaligned(buf);
    S_OK
}

// ---------------------------------------------------------------------------
// Checked internal COM dispatch helpers for Link_*ExtraDataSection & PIDLs
// ---------------------------------------------------------------------------

unsafe fn query_data_list(psl: *mut c_void, required_slot: usize) -> Option<CheckedComPtr> {
    if psl.is_null() {
        return None;
    }
    let qi_fn = com_iface::method(psl, 0).ok()?;
    let mut dl: *mut c_void = null_mut();
    let iid = IID_ISHELL_LINK_DATA_LIST.to_bytes();
    let hr = crate::call_guest8(
        qi_fn,
        psl as u64,
        iid.as_ptr() as u64,
        (&mut dl as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 || dl.is_null() {
        return None;
    }
    let owned = CheckedComPtr::adopt(dl).ok()?;
    com_iface::method(owned.as_ptr(), required_slot).ok()?;
    Some(owned)
}

unsafe fn resolve_pidl_parsing_name(pidl_bytes: &[u8]) -> Option<Vec<u16>> {
    let mut parent: *mut c_void = null_mut();
    let mut child: *const u8 = ptr::null();
    let hr = SHBindToParent(
        pidl_bytes.as_ptr(),
        IID_ISHELL_FOLDER.to_bytes().as_ptr(),
        &mut parent,
        &mut child,
    );
    if hr < 0 || parent.is_null() {
        return None;
    }
    let owned = CheckedComPtr::adopt(parent).ok()?;
    let base = pidl_bytes.as_ptr() as usize;
    let end = base.checked_add(pidl_bytes.len())?;
    let child_addr = child as usize;
    if child.is_null() || child_addr < base || child_addr.checked_add(2)? > end {
        return None;
    }
    // Win64 STRRET is 272 bytes (u32 uType + 4 pad + 260-byte cStr union rounded to 8).
    let mut strret = [0u64; 34];
    let hr = owned
        .call_slot(
            11,
            child as u64,
            SHGDN_FORPARSING as u64,
            strret.as_mut_ptr() as u64,
        )
        .ok()?;
    drop(owned);
    if hr < 0 {
        return None;
    }
    let mut name_buf = vec![0u16; INTERNET_MAX_URL_LENGTH];
    if StrRetToBufW(
        strret.as_mut_ptr().cast(),
        child,
        name_buf.as_mut_ptr(),
        INTERNET_MAX_URL_LENGTH as u32,
    ) < 0
    {
        return None;
    }
    let len = name_buf
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(name_buf.len());
    name_buf.truncate(len);
    Some(name_buf)
}

// ---------------------------------------------------------------------------
// Exported shell32.dll entry points (#187, #206, #207, #208)
// ---------------------------------------------------------------------------

/// `shell32.dll` `#206` (`Link_AddExtraDataSection`).
///
/// Verified against Windows 2000 SP4 `shell32.dll` (`KB921398` RVA `0x9c250` ->
/// `CShellLink::_AddExtraDataSection` RVA `0x9b97a`; `KB908531 v2` RVA `0x9be1f`)
/// and `shell32!_AddDataBlock@8` (RVA `0xe24e3`).
/// Dispatches through `IShellLinkDataList::AddDataBlock` (slot 3) on `psl`.
pub unsafe extern "win64" fn Link_AddExtraDataSection(
    psl: *mut c_void,
    data: *const c_void,
) -> BOOL {
    let Ok(block) = snapshot_data_block(data) else {
        return FALSE;
    };
    let Some(dl) = query_data_list(psl, 3) else {
        return FALSE;
    };
    let Ok(hr) = dl.call_slot(3, block.as_ptr() as u64, 0, 0) else {
        return FALSE;
    };
    drop(dl);
    (hr >= 0) as BOOL
}

/// `shell32.dll` `#207` (`Link_ReadExtraDataSection`).
///
/// Verified against Windows 2000 SP4 `shell32.dll` (`KB921398` RVA `0x9c270` ->
/// `CShellLink::_ReadExtraDataSection` RVA `0x9b9be` -> `IShellLinkDataList::CopyDataBlock`
/// RVA `0x9e0c5`; `KB908531 v2` RVA `0x9be3f`) and `shell32!_CopyDataBlock@8` (RVA `0xe2475`).
/// Returns a `LocalAlloc(LPTR)`-owned copy of the requested data block (caller frees via
/// `LocalFree`), or `NULL` if absent or invalid.
pub unsafe extern "win64" fn Link_ReadExtraDataSection(
    psl: *mut c_void,
    sig: DWORD,
) -> *mut c_void {
    let Some(dl) = query_data_list(psl, 4) else {
        return null_mut();
    };
    let mut out: *mut c_void = null_mut();
    let Ok(hr) = dl.call_slot(4, sig as u64, (&mut out as *mut *mut c_void) as u64, 0) else {
        return null_mut();
    };
    drop(dl);
    if hr < 0 {
        null_mut()
    } else {
        out
    }
}

/// `shell32.dll` `#208` (`Link_RemoveExtraDataSection`).
///
/// Verified against Windows 2000 SP4 `shell32.dll` (`KB921398` RVA `0x9c260` ->
/// `CShellLink::_RemoveExtraDataSection` RVA `0x9b99c`; `KB908531 v2` RVA `0x9be2f`)
/// and `shell32!_RemoveDataBlock@8` (RVA `0xe24b2`).
/// Dispatches through `IShellLinkDataList::RemoveDataBlock` (slot 5) on `psl`.
/// Returns `TRUE` when a matching section was removed (`S_OK`) and `FALSE`
/// otherwise (`S_FALSE` or failure HRESULT).
pub unsafe extern "win64" fn Link_RemoveExtraDataSection(psl: *mut c_void, sig: DWORD) -> BOOL {
    let Some(dl) = query_data_list(psl, 5) else {
        return FALSE;
    };
    let Ok(hr) = dl.call_slot(5, sig as u64, 0, 0) else {
        return FALSE;
    };
    drop(dl);
    (hr == S_OK) as BOOL
}

/// `shell32.dll` `#187` (`ILGetPseudoNameW`).
///
/// Verified against Windows 2000 SP4 `shell32.dll` (`KB921398` RVA `0x27e51` and
/// `KB908531 v2` RVA `0x27d6d`, `_ILGetPseudoNameW@16`).
/// Resolves `csidl` via `SHGetSpecialFolderPathW(NULL, folder, csidl, FALSE)` and
/// `pidl`'s `SHGDN_FORPARSING` (`0x8000`) name via `SHBindToParent` +
/// `IShellFolder::GetDisplayNameOf` + `StrRetToBufW`. If `PathCommonPrefixW`
/// matches the entire special-folder path on a component boundary, writes
/// `%csidl<csidl>%<tail>` into `out`; otherwise copies the full parsing name into
/// `out`, and returns `TRUE`.
pub unsafe extern "win64" fn ILGetPseudoNameW(
    pidl: *const u8,
    csidl: i32,
    out: LPWSTR,
    _unused: i32,
) -> BOOL {
    if pidl.is_null() || out.is_null() || !writable(out, 1) {
        return FALSE;
    }
    let Some(pidl_bytes) = read_pidl_bytes_checked(pidl) else {
        return FALSE;
    };

    let mut folder_buf = [0u16; MAX_PATH_CHARS];
    let got_folder = SHGetSpecialFolderPathW(NULL, folder_buf.as_mut_ptr(), csidl, FALSE) != FALSE;
    let folder_len = if got_folder {
        folder_buf.iter().position(|&u| u == 0).unwrap_or(0)
    } else {
        0
    };

    let Some(name_units) = resolve_pidl_parsing_name(&pidl_bytes) else {
        return FALSE;
    };
    let mut name_z = Vec::with_capacity(name_units.len() + 1);
    name_z.extend_from_slice(&name_units);
    name_z.push(0);

    let common = if folder_len > 0 {
        PathCommonPrefixW(folder_buf.as_ptr(), name_z.as_ptr(), null_mut()).max(0) as usize
    } else {
        0
    };

    let formatted: Vec<u16> = if common > 0 && common == folder_len && common <= name_units.len() {
        let prefix = format!("%csidl{csidl}%");
        let mut units: Vec<u16> = prefix.encode_utf16().collect();
        units.extend_from_slice(&name_units[common..]);
        units
    } else {
        name_units
    };

    if !write_wide_z_unaligned(out, &formatted) {
        return FALSE;
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_add_ref, com_call_qi_bytes, com_call_release, com_call_slot};
    use crate::kernel32::file::{CreateDirectoryW, DeleteFileW, RemoveDirectoryW};
    use crate::kernel32::memory::{LocalSize, VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::ole32::CreateStreamOnHGlobal;
    use crate::strings::from_wide;
    use std::sync::atomic::AtomicU32;

    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const GUARD_STRIDE: usize = 0x4000;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    struct GuardPair {
        base: *mut u8,
    }

    impl GuardPair {
        unsafe fn new() -> Self {
            let base = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!base.is_null());
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(
                    base.add(GUARD_STRIDE).cast(),
                    GUARD_STRIDE,
                    PAGE_NOACCESS,
                    &mut old
                ),
                TRUE
            );
            Self { base }
        }

        unsafe fn boundary(&self) -> *mut u8 {
            self.base.add(GUARD_STRIDE)
        }
    }

    impl Drop for GuardPair {
        fn drop(&mut self) {
            unsafe {
                VirtualFree(self.base.cast(), 0, MEM_RELEASE);
            }
        }
    }

    struct RoPage {
        base: *mut u8,
    }

    impl RoPage {
        unsafe fn new() -> Self {
            let base =
                VirtualAlloc(null_mut(), GUARD_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE)
                    .cast::<u8>();
            assert!(!base.is_null());
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(base.cast(), GUARD_STRIDE, PAGE_READONLY, &mut old),
                TRUE
            );
            Self { base }
        }
    }

    impl Drop for RoPage {
        fn drop(&mut self) {
            unsafe {
                VirtualFree(self.base.cast(), 0, MEM_RELEASE);
            }
        }
    }

    fn make_block(sig: u32, payload: &[u8]) -> Vec<u8> {
        let total = (DATABLOCK_HEADER_SIZE + payload.len()) as u32;
        let mut out = Vec::with_capacity(total as usize);
        out.extend_from_slice(&total.to_le_bytes());
        out.extend_from_slice(&sig.to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn shell_link_extra_data_lifecycle_persistence_and_guard_pages() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. Activate real CLSID_ShellLink and verify COM identity & interfaces.
            let mut slw: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_ISHELL_LINK_W, null_mut(), &mut slw),
                Some(S_OK)
            );
            assert!(!slw.is_null());
            assert!(is_class(&CLSID_SHELL_LINK));

            // Aggregation must fail with CLASS_E_NOAGGREGATION.
            let mut agg_out: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_IUnknown, slw, &mut agg_out),
                Some(CLASS_E_NOAGGREGATION)
            );
            assert!(agg_out.is_null());

            // Query secondary interfaces and verify canonical IUnknown identity.
            let mut sla: *mut c_void = null_mut();
            let mut dl: *mut c_void = null_mut();
            let mut ps: *mut c_void = null_mut();
            let mut pf: *mut c_void = null_mut();
            assert_eq!(com_call_qi_bytes(slw, IID_ISHELL_LINK_A.to_bytes().as_ptr(), &mut sla), S_OK);
            assert_eq!(com_call_qi_bytes(slw, IID_ISHELL_LINK_DATA_LIST.to_bytes().as_ptr(), &mut dl), S_OK);
            assert_eq!(com_call_qi_bytes(slw, IID_IPERSIST_STREAM.to_bytes().as_ptr(), &mut ps), S_OK);
            assert_eq!(com_call_qi_bytes(slw, IID_IPERSIST_FILE.to_bytes().as_ptr(), &mut pf), S_OK);

            let mut unk_from_w: *mut c_void = null_mut();
            let mut unk_from_dl: *mut c_void = null_mut();
            let mut unk_from_pf: *mut c_void = null_mut();
            assert_eq!(com_call_qi_bytes(slw, IID_IUnknown.to_bytes().as_ptr(), &mut unk_from_w), S_OK);
            assert_eq!(com_call_qi_bytes(dl, IID_IUnknown.to_bytes().as_ptr(), &mut unk_from_dl), S_OK);
            assert_eq!(com_call_qi_bytes(pf, IID_IUnknown.to_bytes().as_ptr(), &mut unk_from_pf), S_OK);
            assert_eq!(unk_from_w, unk_from_dl);
            assert_eq!(unk_from_w, unk_from_pf);
            com_call_release(unk_from_w);
            com_call_release(unk_from_dl);
            com_call_release(unk_from_pf);

            // Initially clean.
            assert_eq!(com_call_slot(ps, 4, 0, 0, 0), S_FALSE); // IsDirty
            assert_eq!(com_call_slot(pf, 4, 0, 0, 0), S_FALSE); // IsDirty

            // 2. Link_AddExtraDataSection with odd-aligned non-DWORD-multiple block
            //    and a second block via IShellLinkA pointer.
            let blk1 = make_block(0xA000_0002, b"ConsoleProp!"); // 20 bytes
            let blk2 = make_block(0xA000_000B, b"Odd5!"); // 13 bytes (non-DWORD multiple)
            let mut unaligned = vec![0xCCu8; blk2.len() + 3];
            unaligned[1..1 + blk2.len()].copy_from_slice(&blk2);

            assert_eq!(Link_AddExtraDataSection(slw, blk1.as_ptr().cast()), TRUE);
            assert_eq!(com_call_slot(ps, 4, 0, 0, 0), S_OK); // dirty!
            assert_eq!(
                Link_AddExtraDataSection(sla, unaligned.as_ptr().add(1).cast()),
                TRUE
            );

            // 3. Link_ReadExtraDataSection returns independent LocalAlloc-owned copies.
            let got1 = Link_ReadExtraDataSection(pf, 0xA000_0002);
            assert!(!got1.is_null());
            assert_eq!(LocalSize(got1), blk1.len());
            assert_eq!(std::slice::from_raw_parts(got1.cast::<u8>(), blk1.len()), blk1.as_slice());
            assert!(LocalFree(got1).is_null());

            let got2 = Link_ReadExtraDataSection(dl, 0xA000_000B);
            assert!(!got2.is_null());
            assert_eq!(LocalSize(got2), blk2.len());
            assert_eq!(std::slice::from_raw_parts(got2.cast::<u8>(), blk2.len()), blk2.as_slice());
            assert!(LocalFree(got2).is_null());

            // Missing signature returns NULL.
            assert!(Link_ReadExtraDataSection(slw, 0xA000_0099).is_null());

            // 4. IShellLinkDataList::GetFlags / SetFlags contract (S_OK changed, S_FALSE same).
            let mut flags_buf = [0xAAu8; 8];
            let p_flags = flags_buf.as_mut_ptr().add(1).cast::<DWORD>();
            assert_eq!(com_call_slot(dl, 6, p_flags as u64, 0, 0), S_OK);
            assert_eq!(p_flags.read_unaligned(), 0);
            assert_eq!(com_call_slot(dl, 7, 0x0000_2000, 0, 0), S_OK);
            assert_eq!(com_call_slot(dl, 7, 0x0000_2000, 0, 0), S_FALSE);
            assert_eq!(com_call_slot(dl, 6, p_flags as u64, 0, 0), S_OK);
            assert_eq!(p_flags.read_unaligned(), 0x0000_2000);
            assert_eq!((flags_buf[0], flags_buf[5]), (0xAA, 0xAA));

            // 5. Persist through IPersistStream and reload into a fresh CLSID_ShellLink.
            let mut stm: *mut c_void = null_mut();
            assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, &mut stm), S_OK);
            assert_eq!(com_call_slot(ps, 6, stm as u64, TRUE as u64, 0), S_OK); // Save(clear_dirty=TRUE)
            assert_eq!(com_call_slot(ps, 4, 0, 0, 0), S_FALSE); // clean after save

            // Seek back to start (IStream::Seek slot 5).
            let mut new_pos = 0u64;
            assert_eq!(
                com_call_slot(stm, 5, 0, 0, (&mut new_pos as *mut u64) as u64),
                S_OK
            );
            let mut sl2: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_IPERSIST_STREAM, null_mut(), &mut sl2),
                Some(S_OK)
            );
            assert_eq!(com_call_slot(sl2, 5, stm as u64, 0, 0), S_OK); // Load
            let reloaded = Link_ReadExtraDataSection(sl2, 0xA000_000B);
            assert!(!reloaded.is_null());
            assert_eq!(
                std::slice::from_raw_parts(reloaded.cast::<u8>(), blk2.len()),
                blk2.as_slice()
            );
            assert!(LocalFree(reloaded).is_null());
            com_call_release(sl2);
            com_call_release(stm);

            // 6. Persist through IPersistFile in an isolated temp directory and reload.
            let _mount = crate::path::tests::temp_mount(r"L:\");
            let dir = r"L:\shlink124_native";
            let dir_w = to_wide_z(&dir);
            assert_eq!(CreateDirectoryW(dir_w.as_ptr(), null_mut()), TRUE);
            let lnk = format!(r"{dir}\saved.lnk");
            let lnk_w = to_wide_z(&lnk);
            assert_eq!(com_call_slot(pf, 6, lnk_w.as_ptr() as u64, TRUE as u64, 0), S_OK);
            let mut sl3: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_IPERSIST_FILE, null_mut(), &mut sl3),
                Some(S_OK)
            );
            assert_eq!(com_call_slot(sl3, 5, lnk_w.as_ptr() as u64, 0, 0), S_OK);
            let file_blk = Link_ReadExtraDataSection(sl3, 0xA000_0002);
            assert!(!file_blk.is_null());
            assert_eq!(
                std::slice::from_raw_parts(file_blk.cast::<u8>(), blk1.len()),
                blk1.as_slice()
            );
            assert!(LocalFree(file_blk).is_null());
            com_call_release(sl3);
            assert_eq!(DeleteFileW(lnk_w.as_ptr()), TRUE);
            assert_eq!(RemoveDirectoryW(dir_w.as_ptr()), TRUE);

            // 7. Link_RemoveExtraDataSection removes matching block and reports FALSE when absent.
            assert_eq!(Link_RemoveExtraDataSection(slw, 0xA000_0002), TRUE);
            assert!(Link_ReadExtraDataSection(slw, 0xA000_0002).is_null());
            assert_eq!(Link_RemoveExtraDataSection(slw, 0xA000_0002), FALSE);
            assert_eq!(com_call_slot(ps, 4, 0, 0, 0), S_OK); // dirty after removal

            // 8. 0x4000-stride guard pages & invalid-header checks.
            let gp = GuardPair::new();
            let blk3 = make_block(0xA000_0007, b"EdgeExact!");
            let exact = gp.boundary().sub(blk3.len());
            ptr::copy_nonoverlapping(blk3.as_ptr(), exact, blk3.len());
            assert_eq!(Link_AddExtraDataSection(slw, exact.cast()), TRUE);
            let got3 = Link_ReadExtraDataSection(slw, 0xA000_0007);
            assert!(!got3.is_null());
            assert_eq!(
                std::slice::from_raw_parts(got3.cast::<u8>(), blk3.len()),
                blk3.as_slice()
            );
            assert!(LocalFree(got3).is_null());

            // 1-byte straddle across guard boundary must fail cleanly.
            let straddle = gp.boundary().sub(blk3.len() - 1);
            ptr::copy_nonoverlapping(blk3.as_ptr(), straddle, blk3.len() - 1);
            assert_eq!(Link_AddExtraDataSection(slw, straddle.cast()), FALSE);

            // Header-straddle, cbSize < 8, CONTAINER_SIG, null inputs.
            assert_eq!(Link_AddExtraDataSection(slw, gp.boundary().sub(4).cast()), FALSE);
            let too_small = [7u32.to_le_bytes(), 0xA000_0001u32.to_le_bytes()].concat();
            assert_eq!(Link_AddExtraDataSection(slw, too_small.as_ptr().cast()), FALSE);
            let bad_sig = make_block(CONTAINER_SIG, b"nope");
            assert_eq!(Link_AddExtraDataSection(slw, bad_sig.as_ptr().cast()), FALSE);
            assert_eq!(Link_AddExtraDataSection(null_mut(), blk1.as_ptr().cast()), FALSE);
            assert_eq!(Link_AddExtraDataSection(slw, ptr::null()), FALSE);
            assert!(Link_ReadExtraDataSection(null_mut(), 0xA000_0002).is_null());
            assert_eq!(Link_RemoveExtraDataSection(null_mut(), 0xA000_0002), FALSE);

            // CopyDataBlock into a read-only output pointer fails with E_POINTER without leaking.
            let ro = RoPage::new();
            assert_eq!(
                com_call_slot(dl, 4, 0xA000_000B, ro.base as u64, 0),
                E_POINTER
            );

            // Release all interfaces cleanly.
            com_call_release(pf);
            com_call_release(ps);
            com_call_release(dl);
            com_call_release(sla);
            assert_eq!(com_call_release(slw), 0);
        }
    }

    #[test]
    fn reentrant_custom_datalist_com_object_never_deadlocks_and_balances_refs() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());

        #[repr(C)]
        struct ReentrantMock {
            vtbl: *const usize,
            refs: AtomicU32,
            add_calls: AtomicUsize,
            copy_calls: AtomicUsize,
            remove_calls: AtomicUsize,
            reentered: AtomicUsize,
        }

        unsafe extern "win64" fn m_qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let Some(iid) = read_guid_from_bytes(riid.cast::<u8>()) else {
                return E_POINTER;
            };
            if iid == IID_IUnknown || iid == IID_ISHELL_LINK_DATA_LIST {
                let obj = &*this.cast::<ReentrantMock>();
                obj.refs.fetch_add(1, Ordering::Relaxed);
                ppv.write_unaligned(this);
                S_OK
            } else {
                ppv.write_unaligned(null_mut());
                E_NOINTERFACE
            }
        }

        unsafe extern "win64" fn m_add_ref(this: *mut c_void) -> ULONG {
            (*this.cast::<ReentrantMock>())
                .refs
                .fetch_add(1, Ordering::Relaxed)
                + 1
        }

        unsafe extern "win64" fn m_release(this: *mut c_void) -> ULONG {
            (*this.cast::<ReentrantMock>())
                .refs
                .fetch_sub(1, Ordering::AcqRel)
                - 1
        }

        unsafe extern "win64" fn m_add(this: *mut c_void, _blk: *const c_void) -> HRESULT {
            let obj = &*this.cast::<ReentrantMock>();
            let n = obj.add_calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // Reenter Link_ReadExtraDataSection while inside AddDataBlock!
                let p = Link_ReadExtraDataSection(this, 0xA000_0055);
                assert!(!p.is_null());
                assert!(LocalFree(p).is_null());
                obj.reentered.fetch_add(1, Ordering::SeqCst);
            }
            S_OK
        }

        unsafe extern "win64" fn m_copy(
            this: *mut c_void,
            sig: DWORD,
            out: *mut *mut c_void,
        ) -> HRESULT {
            let obj = &*this.cast::<ReentrantMock>();
            obj.copy_calls.fetch_add(1, Ordering::SeqCst);
            if sig == 0xA000_0055 {
                let p = LocalAlloc(LMEM_ZEROINIT, 12);
                assert!(!p.is_null());
                p.cast::<u32>().write_unaligned(12);
                p.cast::<u32>().add(1).write_unaligned(sig);
                p.cast::<u32>().add(2).write_unaligned(0x1234_5678);
                out.write_unaligned(p);
                S_OK
            } else {
                // Intentionally write non-null garbage on failure to prove
                // Link_ReadExtraDataSection discards out on FAILED(hr).
                out.write_unaligned(0xDEADusize as *mut c_void);
                E_FAIL
            }
        }

        unsafe extern "win64" fn m_remove(this: *mut c_void, sig: DWORD) -> HRESULT {
            let obj = &*this.cast::<ReentrantMock>();
            obj.remove_calls.fetch_add(1, Ordering::SeqCst);
            if sig == 0xA000_0055 {
                S_OK
            } else {
                S_FALSE
            }
        }

        unsafe extern "win64" fn m_get_flags(_this: *mut c_void, pdw: *mut DWORD) -> HRESULT {
            pdw.write_unaligned(0);
            S_OK
        }

        unsafe extern "win64" fn m_set_flags(_this: *mut c_void, _dw: DWORD) -> HRESULT {
            S_OK
        }

        static MOCK_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
        unsafe {
            let vtbl = register_vtable_once(&MOCK_VTBL, || {
                [
                    m_qi as *const () as usize,
                    m_add_ref as *const () as usize,
                    m_release as *const () as usize,
                    m_add as *const () as usize,
                    m_copy as *const () as usize,
                    m_remove as *const () as usize,
                    m_get_flags as *const () as usize,
                    m_set_flags as *const () as usize,
                ]
            });
            let mut mock = ReentrantMock {
                vtbl,
                refs: AtomicU32::new(1),
                add_calls: AtomicUsize::new(0),
                copy_calls: AtomicUsize::new(0),
                remove_calls: AtomicUsize::new(0),
                reentered: AtomicUsize::new(0),
            };
            let ptr = (&raw mut mock).cast::<c_void>();
            let blk = make_block(0xA000_0055, b"reent");

            assert_eq!(Link_AddExtraDataSection(ptr, blk.as_ptr().cast()), TRUE);
            assert_eq!(mock.add_calls.load(Ordering::SeqCst), 1);
            assert_eq!(mock.copy_calls.load(Ordering::SeqCst), 1);
            assert_eq!(mock.reentered.load(Ordering::SeqCst), 1);
            assert_eq!(mock.refs.load(Ordering::SeqCst), 1);

            // Failed CopyDataBlock must return NULL despite non-null garbage in out.
            assert!(Link_ReadExtraDataSection(ptr, 0xA000_0099).is_null());
            assert_eq!(mock.refs.load(Ordering::SeqCst), 1);

            // RemoveDataBlock S_OK -> TRUE, S_FALSE -> FALSE.
            assert_eq!(Link_RemoveExtraDataSection(ptr, 0xA000_0055), TRUE);
            assert_eq!(Link_RemoveExtraDataSection(ptr, 0xA000_0099), FALSE);
            assert_eq!(mock.remove_calls.load(Ordering::SeqCst), 2);
            assert_eq!(mock.refs.load(Ordering::SeqCst), 1);

            // Verify com_call_add_ref/release balance sanity.
            assert_eq!(com_call_add_ref(ptr), 2);
            assert_eq!(com_call_release(ptr), 1);
        }
    }

    #[test]
    fn il_get_pseudo_name_w_formats_csidl_prefix_fallback_and_guard_pages() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Resolve CSIDL_DESKTOP (0) and CSIDL_WINDOWS (36 = 0x24).
            let mut desktop_buf = [0u16; MAX_PATH_CHARS];
            assert_eq!(SHGetSpecialFolderPathW(NULL, desktop_buf.as_mut_ptr(), 0, FALSE), TRUE);
            let desktop = from_wide(desktop_buf.as_ptr());
            assert!(!desktop.is_empty());

            // 1. Child under CSIDL_DESKTOP -> "%csidl0%\\Sub\\report.txt"
            let child_path = format!(r"{desktop}\Sub\report.txt");
            let child_pidl = build_pidl_bytes_for_path(&child_path, false, 12, 0x20).unwrap();
            let mut out = [0u16; MAX_PATH_CHARS];
            assert_eq!(ILGetPseudoNameW(child_pidl.as_ptr(), 0, out.as_mut_ptr(), 0), TRUE);
            assert_eq!(from_wide(out.as_ptr()), r"%csidl0%\Sub\report.txt");

            // 2. Exact match with CSIDL_DESKTOP -> "%csidl0%"
            let exact_pidl = build_pidl_bytes_for_path(&desktop, true, 0, 0x10).unwrap();
            assert_eq!(ILGetPseudoNameW(exact_pidl.as_ptr(), 0, out.as_mut_ptr(), 0), TRUE);
            assert_eq!(from_wide(out.as_ptr()), "%csidl0%");

            // 3. Component-boundary mismatch ("C:\\WindowsExtra\\doc.txt" vs CSIDL_WINDOWS=36)
            //    must NOT falsely abbreviate — returns full parsing path.
            let win_extra = r"C:\WindowsExtra\doc.txt";
            let extra_pidl = build_pidl_bytes_for_path(win_extra, false, 4, 0x20).unwrap();
            assert_eq!(ILGetPseudoNameW(extra_pidl.as_ptr(), 36, out.as_mut_ptr(), 0), TRUE);
            assert_eq!(from_wide(out.as_ptr()), win_extra);

            // 4. Case-insensitive match under CSIDL_WINDOWS (36) -> "%csidl36%\\system32\\calc.exe"
            let win_child = r"c:\windows\system32\calc.exe";
            let win_pidl = build_pidl_bytes_for_path(win_child, false, 8, 0x20).unwrap();
            assert_eq!(ILGetPseudoNameW(win_pidl.as_ptr(), 36, out.as_mut_ptr(), 99), TRUE);
            assert_eq!(from_wide(out.as_ptr()), r"%csidl36%\system32\calc.exe");

            // 5. Invalid CSIDL (0x7FFF) -> full parsing name verbatim, returns TRUE.
            assert_eq!(ILGetPseudoNameW(child_pidl.as_ptr(), 0x7FFF, out.as_mut_ptr(), 0), TRUE);
            assert_eq!(from_wide(out.as_ptr()), child_path);

            // 6. Unaligned input PIDL & unaligned output buffer.
            let mut odd_pidl = vec![0xEEu8; child_pidl.len() + 3];
            odd_pidl[1..1 + child_pidl.len()].copy_from_slice(&child_pidl);
            let mut odd_out = [0xAAu8; 512];
            assert_eq!(
                ILGetPseudoNameW(
                    odd_pidl.as_ptr().add(1),
                    0,
                    odd_out.as_mut_ptr().add(1).cast(),
                    0
                ),
                TRUE
            );
            let mut decoded = Vec::new();
            let p = odd_out.as_ptr().add(1).cast::<u16>();
            for i in 0..128 {
                let u = p.add(i).read_unaligned();
                if u == 0 {
                    break;
                }
                decoded.push(u);
            }
            assert_eq!(String::from_utf16(&decoded).unwrap(), r"%csidl0%\Sub\report.txt");
            assert_eq!(odd_out[0], 0xAA);

            // 7. 0x4000-stride guard pages: exact abutment succeeds, straddle & RO fail cleanly.
            let gp = GuardPair::new();
            let exact_in = gp.boundary().sub(child_pidl.len());
            ptr::copy_nonoverlapping(child_pidl.as_ptr(), exact_in, child_pidl.len());
            assert_eq!(ILGetPseudoNameW(exact_in, 0, out.as_mut_ptr(), 0), TRUE);
            assert_eq!(from_wide(out.as_ptr()), r"%csidl0%\Sub\report.txt");

            // Truncated PIDL straddling into PAGE_NOACCESS fails cleanly.
            let straddle_in = gp.boundary().sub(child_pidl.len() - 1);
            ptr::copy_nonoverlapping(child_pidl.as_ptr(), straddle_in, child_pidl.len() - 1);
            assert_eq!(ILGetPseudoNameW(straddle_in, 0, out.as_mut_ptr(), 0), FALSE);

            // Exact output abutment vs 2-byte straddle.
            let expected_units = to_wide_z(r"%csidl0%\Sub\report.txt");
            let exact_out = gp.boundary().sub(expected_units.len() * 2).cast::<u16>();
            assert_eq!(ILGetPseudoNameW(child_pidl.as_ptr(), 0, exact_out, 0), TRUE);
            let straddle_out = gp.boundary().sub(expected_units.len() * 2 - 2).cast::<u16>();
            assert_eq!(ILGetPseudoNameW(child_pidl.as_ptr(), 0, straddle_out, 0), FALSE);

            // Read-only output & null inputs fail cleanly.
            let ro = RoPage::new();
            assert_eq!(ILGetPseudoNameW(child_pidl.as_ptr(), 0, ro.base.cast(), 0), FALSE);
            assert_eq!(ILGetPseudoNameW(ptr::null(), 0, out.as_mut_ptr(), 0), FALSE);
            assert_eq!(ILGetPseudoNameW(child_pidl.as_ptr(), 0, null_mut(), 0), FALSE);
        }
    }

    #[test]
    fn private_registry_rejects_forged_corrupted_and_released_shell_links() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            std::mem::size_of::<ShellLinkStub>(),
            5 * std::mem::size_of::<usize>()
        );
        unsafe {
            let mut slw: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_ISHELL_LINK_W, null_mut(), &mut slw),
                Some(S_OK)
            );
            let base = slw as usize;
            assert!(LIVE_SHELL_LINKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&base));

            // Forged stack copy of the vtable stub is never in LIVE_SHELL_LINKS.
            let mut forged = ptr::read_unaligned(slw.cast::<ShellLinkStub>());
            let mut buf = [0u16; 32];
            let mut clsid = Guid::default();
            assert_eq!(
                slw_get_description((&raw mut forged).cast(), buf.as_mut_ptr(), 32),
                E_INVALIDARG
            );
            assert_eq!(
                slps_is_dirty((&raw mut forged.vtbl_persist_stream).cast()),
                E_INVALIDARG
            );
            assert_eq!(
                slps_get_class_id((&raw mut forged.vtbl_persist_stream).cast(), &mut clsid),
                E_INVALIDARG
            );
            assert_eq!(
                slpf_get_class_id((&raw mut forged.vtbl_persist_file).cast(), &mut clsid),
                E_INVALIDARG
            );
            assert_eq!(slw_resolve((&raw mut forged).cast(), NULL, 0), E_INVALIDARG);
            assert_eq!(slw_add_ref((&raw mut forged).cast()), 0);
            assert_eq!(slw_release((&raw mut forged).cast()), 0);

            // Tampering with a live stub's vtable slot rejects dispatch cleanly.
            let orig_vtbl = slw.cast::<*const usize>().read_unaligned();
            slw.cast::<*const usize>()
                .write_unaligned(0x1000usize as *const usize);
            assert_eq!(
                slw_get_description(slw, buf.as_mut_ptr(), 32),
                E_INVALIDARG
            );
            assert_eq!(slw_release(slw), 0);
            slw.cast::<*const usize>().write_unaligned(orig_vtbl);

            // Clean final release removes the private registry entry.
            assert_eq!(com_call_release(slw), 0);
            assert!(!LIVE_SHELL_LINKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&base));
        }
    }

    #[test]
    fn operation_pins_and_revision_validation_survive_reentrant_stream_callbacks() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());

        const MODE_RELEASE_ON_READ: u32 = 1;
        const MODE_MUTATE_ON_READ: u32 = 2;
        const MODE_MUTATE_ON_WRITE: u32 = 3;
        const MODE_RELEASE_ON_WRITE: u32 = 4;

        #[repr(C)]
        struct CallbackStream {
            vtbl: *const usize,
            refs: AtomicU32,
            data: Vec<u8>,
            pos: usize,
            written: Vec<u8>,
            max_chunk: usize,
            target_ps: *mut c_void,
            target_slw: *mut c_void,
            target_base: usize,
            mode: u32,
            fired: bool,
            observed_ops: usize,
        }

        unsafe extern "win64" fn cs_qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let Some(iid) = read_guid_from_bytes(riid.cast::<u8>()) else {
                return E_POINTER;
            };
            if iid == IID_IUnknown {
                (*this.cast::<CallbackStream>())
                    .refs
                    .fetch_add(1, Ordering::Relaxed);
                ppv.write_unaligned(this);
                S_OK
            } else {
                ppv.write_unaligned(null_mut());
                E_NOINTERFACE
            }
        }

        unsafe extern "win64" fn cs_add_ref(this: *mut c_void) -> ULONG {
            (*this.cast::<CallbackStream>())
                .refs
                .fetch_add(1, Ordering::Relaxed)
                + 1
        }

        unsafe extern "win64" fn cs_release(this: *mut c_void) -> ULONG {
            (*this.cast::<CallbackStream>())
                .refs
                .fetch_sub(1, Ordering::AcqRel)
                - 1
        }

        unsafe extern "win64" fn cs_read(
            this: *mut c_void,
            pv: *mut c_void,
            cb: u32,
            pcb_read: *mut u32,
        ) -> HRESULT {
            let stm = &mut *this.cast::<CallbackStream>();
            if !stm.fired {
                stm.fired = true;
                if stm.mode == MODE_RELEASE_ON_READ {
                    let ops = LIVE_SHELL_LINKS
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&stm.target_base)
                        .map(|e| e.inner.active_ops.load(Ordering::Acquire))
                        .unwrap_or(0);
                    stm.observed_ops = ops;
                    assert_eq!(com_call_release(stm.target_ps), 0);
                    assert!(!LIVE_SHELL_LINKS
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains_key(&stm.target_base));
                } else if stm.mode == MODE_MUTATE_ON_READ {
                    let winner = to_wide_z("reentrant_winner");
                    assert_eq!(
                        com_call_slot(stm.target_slw, 7, winner.as_ptr() as u64, 0, 0),
                        S_OK
                    );
                }
            }
            let avail = stm.data.len().saturating_sub(stm.pos);
            let n = avail.min(cb as usize).min(stm.max_chunk);
            if n > 0 {
                ptr::copy_nonoverlapping(stm.data.as_ptr().add(stm.pos), pv.cast::<u8>(), n);
                stm.pos += n;
            }
            if !pcb_read.is_null() {
                pcb_read.write_unaligned(n as u32);
            }
            if n == cb as usize {
                S_OK
            } else {
                S_FALSE
            }
        }

        unsafe extern "win64" fn cs_write(
            this: *mut c_void,
            pv: *const c_void,
            cb: u32,
            pcb_written: *mut u32,
        ) -> HRESULT {
            let stm = &mut *this.cast::<CallbackStream>();
            if !stm.fired {
                stm.fired = true;
                if stm.mode == MODE_MUTATE_ON_WRITE {
                    let mutated = to_wide_z("mutated_mid_save");
                    assert_eq!(
                        com_call_slot(stm.target_slw, 7, mutated.as_ptr() as u64, 0, 0),
                        S_OK
                    );
                } else if stm.mode == MODE_RELEASE_ON_WRITE {
                    let ops = LIVE_SHELL_LINKS
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&stm.target_base)
                        .map(|e| e.inner.active_ops.load(Ordering::Acquire))
                        .unwrap_or(0);
                    stm.observed_ops = ops;
                    assert_eq!(com_call_release(stm.target_ps), 0);
                    assert!(!LIVE_SHELL_LINKS
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains_key(&stm.target_base));
                }
            }
            let n = (cb as usize).min(stm.max_chunk);
            if n > 0 {
                stm.written
                    .extend_from_slice(std::slice::from_raw_parts(pv.cast::<u8>(), n));
            }
            if !pcb_written.is_null() {
                pcb_written.write_unaligned(n as u32);
            }
            S_OK
        }

        static CS_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = register_vtable_once(&CS_VTBL, || {
            [
                cs_qi as *const () as usize,
                cs_add_ref as *const () as usize,
                cs_release as *const () as usize,
                cs_read as *const () as usize,
                cs_write as *const () as usize,
            ]
        });

        let sample = ShellLinkState {
            description: Some("stale_stream".into()),
            ..ShellLinkState::default()
        };
        let encoded_sample = encode_ms_shllink(&sample).unwrap();

        unsafe {
            // (a) Reentrant final Release() inside IPersistStream::Load:
            //     operation pin prevents UAF and Load returns E_UNEXPECTED.
            let mut ps: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_IPERSIST_STREAM, null_mut(), &mut ps),
                Some(S_OK)
            );
            let base = (ps as usize) - Face::PersistStream.offset();
            let mut stm = CallbackStream {
                vtbl,
                refs: AtomicU32::new(1),
                data: encoded_sample.clone(),
                pos: 0,
                written: Vec::new(),
                max_chunk: 64,
                target_ps: ps,
                target_slw: null_mut(),
                target_base: base,
                mode: MODE_RELEASE_ON_READ,
                fired: false,
                observed_ops: 0,
            };
            assert_eq!(
                com_call_slot(ps, 5, (&raw mut stm as usize) as u64, 0, 0),
                E_UNEXPECTED
            );
            assert!(stm.observed_ops >= 1);
            assert_eq!(stm.refs.load(Ordering::SeqCst), 1);

            // (b) Reentrant SetDescription inside IPersistStream::Load:
            //     revision mismatch rejects stale commit and keeps "reentrant_winner".
            let mut slw: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_ISHELL_LINK_W, null_mut(), &mut slw),
                Some(S_OK)
            );
            let mut ps2: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi_bytes(slw, IID_IPERSIST_STREAM.to_bytes().as_ptr(), &mut ps2),
                S_OK
            );
            let mut stm2 = CallbackStream {
                vtbl,
                refs: AtomicU32::new(1),
                data: encoded_sample,
                pos: 0,
                written: Vec::new(),
                max_chunk: 64,
                target_ps: ps2,
                target_slw: slw,
                target_base: slw as usize,
                mode: MODE_MUTATE_ON_READ,
                fired: false,
                observed_ops: 0,
            };
            assert_eq!(
                com_call_slot(ps2, 5, (&raw mut stm2 as usize) as u64, 0, 0),
                E_UNEXPECTED
            );
            let mut desc = [0u16; 64];
            assert_eq!(
                com_call_slot(slw, 6, desc.as_mut_ptr() as u64, 64, 0),
                S_OK
            );
            assert_eq!(from_wide(desc.as_ptr()), "reentrant_winner");
            assert_eq!(stm2.refs.load(Ordering::SeqCst), 1);

            // (c) Reentrant SetDescription inside IPersistStream::Save(stm, TRUE):
            //     Save succeeds with pre-mutation bytes, and IsDirty stays S_OK!
            let mut stm3 = CallbackStream {
                vtbl,
                refs: AtomicU32::new(1),
                data: Vec::new(),
                pos: 0,
                written: Vec::new(),
                max_chunk: 32,
                target_ps: ps2,
                target_slw: slw,
                target_base: slw as usize,
                mode: MODE_MUTATE_ON_WRITE,
                fired: false,
                observed_ops: 0,
            };
            assert_eq!(
                com_call_slot(ps2, 6, (&raw mut stm3 as usize) as u64, TRUE as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(ps2, 4, 0, 0, 0), S_OK); // still dirty!
            let saved = read_ms_shllink(&mut SliceReader {
                data: &stm3.written,
            })
            .unwrap();
            assert_eq!(saved.description.as_deref(), Some("reentrant_winner"));
            assert_eq!(stm3.refs.load(Ordering::SeqCst), 1);
            com_call_release(ps2);
            assert_eq!(com_call_release(slw), 0);

            // (d) Reentrant final Release() inside IPersistStream::Save(stm, TRUE):
            //     operation pin keeps ShellLink alive through Save without UAF.
            let mut ps3: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_IPERSIST_STREAM, null_mut(), &mut ps3),
                Some(S_OK)
            );
            let base3 = (ps3 as usize) - Face::PersistStream.offset();
            let mut stm4 = CallbackStream {
                vtbl,
                refs: AtomicU32::new(1),
                data: Vec::new(),
                pos: 0,
                written: Vec::new(),
                max_chunk: 32,
                target_ps: ps3,
                target_slw: null_mut(),
                target_base: base3,
                mode: MODE_RELEASE_ON_WRITE,
                fired: false,
                observed_ops: 0,
            };
            assert_eq!(
                com_call_slot(ps3, 6, (&raw mut stm4 as usize) as u64, TRUE as u64, 0),
                S_OK
            );
            assert!(stm4.observed_ops >= 1);
            assert!(read_ms_shllink(&mut SliceReader {
                data: &stm4.written,
            })
            .is_ok());
            assert_eq!(stm4.refs.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn bounded_stream_persistence_stops_at_terminal_block_and_handles_short_and_malformed_reads() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());

        #[repr(C)]
        struct ChunkStream {
            vtbl: *const usize,
            refs: AtomicU32,
            data: Vec<u8>,
            pos: usize,
            step: usize,
            lie_count: bool,
        }

        unsafe extern "win64" fn qs_qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let Some(iid) = read_guid_from_bytes(riid.cast::<u8>()) else {
                return E_POINTER;
            };
            if iid == IID_IUnknown {
                (*this.cast::<ChunkStream>())
                    .refs
                    .fetch_add(1, Ordering::Relaxed);
                ppv.write_unaligned(this);
                S_OK
            } else {
                ppv.write_unaligned(null_mut());
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn qs_add_ref(this: *mut c_void) -> ULONG {
            (*this.cast::<ChunkStream>())
                .refs
                .fetch_add(1, Ordering::Relaxed)
                + 1
        }
        unsafe extern "win64" fn qs_release(this: *mut c_void) -> ULONG {
            (*this.cast::<ChunkStream>())
                .refs
                .fetch_sub(1, Ordering::AcqRel)
                - 1
        }
        unsafe extern "win64" fn qs_read(
            this: *mut c_void,
            pv: *mut c_void,
            cb: u32,
            pcb_read: *mut u32,
        ) -> HRESULT {
            let stm = &mut *this.cast::<ChunkStream>();
            if stm.lie_count {
                if !pcb_read.is_null() {
                    pcb_read.write_unaligned(cb.saturating_add(16));
                }
                return S_OK;
            }
            let avail = stm.data.len().saturating_sub(stm.pos);
            let n = avail.min(cb as usize).min(stm.step);
            if n > 0 {
                ptr::copy_nonoverlapping(stm.data.as_ptr().add(stm.pos), pv.cast::<u8>(), n);
                stm.pos += n;
            }
            if !pcb_read.is_null() {
                pcb_read.write_unaligned(n as u32);
            }
            S_OK
        }

        static QS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let vtbl = register_vtable_once(&QS_VTBL, || {
            [
                qs_qi as *const () as usize,
                qs_add_ref as *const () as usize,
                qs_release as *const () as usize,
                qs_read as *const () as usize,
            ]
        });

        unsafe {
            // 1. Two ShellLinks back-to-back in one IStream + trailing 4-byte sentinel.
            let mut a_w: *mut c_void = null_mut();
            let mut b_w: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_ISHELL_LINK_W, null_mut(), &mut a_w),
                Some(S_OK)
            );
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_ISHELL_LINK_W, null_mut(), &mut b_w),
                Some(S_OK)
            );
            let da = to_wide_z("LinkAlpha");
            let db = to_wide_z("LinkBeta");
            assert_eq!(com_call_slot(a_w, 7, da.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(b_w, 7, db.as_ptr() as u64, 0, 0), S_OK);
            let blk_a = make_block(0xA000_0011, b"AlphaBlk");
            let blk_b = make_block(0xA000_0022, b"BetaBlk!");
            assert_eq!(Link_AddExtraDataSection(a_w, blk_a.as_ptr().cast()), TRUE);
            assert_eq!(Link_AddExtraDataSection(b_w, blk_b.as_ptr().cast()), TRUE);

            let mut a_ps: *mut c_void = null_mut();
            let mut b_ps: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi_bytes(a_w, IID_IPERSIST_STREAM.to_bytes().as_ptr(), &mut a_ps),
                S_OK
            );
            assert_eq!(
                com_call_qi_bytes(b_w, IID_IPERSIST_STREAM.to_bytes().as_ptr(), &mut b_ps),
                S_OK
            );

            let mut stm: *mut c_void = null_mut();
            assert_eq!(CreateStreamOnHGlobal(null_mut(), TRUE, &mut stm), S_OK);
            assert_eq!(com_call_slot(a_ps, 6, stm as u64, TRUE as u64, 0), S_OK);
            assert_eq!(com_call_slot(b_ps, 6, stm as u64, TRUE as u64, 0), S_OK);
            let sentinel = 0xCAFE_BABEu32.to_le_bytes();
            let mut wrote = 0u32;
            assert_eq!(
                com_call_slot(
                    stm,
                    4,
                    sentinel.as_ptr() as u64,
                    4,
                    (&mut wrote as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(wrote, 4);

            // Rewind and load A then B without seeking in between.
            let mut new_pos = 0u64;
            assert_eq!(
                com_call_slot(stm, 5, 0, 0, (&mut new_pos as *mut u64) as u64),
                S_OK
            );
            let mut out_a: *mut c_void = null_mut();
            let mut out_b: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_IPERSIST_STREAM, null_mut(), &mut out_a),
                Some(S_OK)
            );
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_IPERSIST_STREAM, null_mut(), &mut out_b),
                Some(S_OK)
            );
            assert_eq!(com_call_slot(out_a, 5, stm as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(out_b, 5, stm as u64, 0, 0), S_OK);

            // Stream must sit directly on the trailing sentinel.
            let mut tail = [0u8; 4];
            let mut got = 0u32;
            assert_eq!(
                com_call_slot(
                    stm,
                    3,
                    tail.as_mut_ptr() as u64,
                    4,
                    (&mut got as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(got, 4);
            assert_eq!(tail, sentinel);

            let mut out_a_w: *mut c_void = null_mut();
            let mut out_b_w: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi_bytes(out_a, IID_ISHELL_LINK_W.to_bytes().as_ptr(), &mut out_a_w),
                S_OK
            );
            assert_eq!(
                com_call_qi_bytes(out_b, IID_ISHELL_LINK_W.to_bytes().as_ptr(), &mut out_b_w),
                S_OK
            );
            let mut text = [0u16; 64];
            assert_eq!(com_call_slot(out_a_w, 6, text.as_mut_ptr() as u64, 64, 0), S_OK);
            assert_eq!(from_wide(text.as_ptr()), "LinkAlpha");
            assert_eq!(com_call_slot(out_b_w, 6, text.as_mut_ptr() as u64, 64, 0), S_OK);
            assert_eq!(from_wide(text.as_ptr()), "LinkBeta");
            let rb = Link_ReadExtraDataSection(out_b, 0xA000_0022);
            assert!(!rb.is_null() && LocalFree(rb).is_null());

            // 2. Short-read stream (3 bytes per Read returning S_OK) loads completely.
            let raw = encode_ms_shllink(&ShellLinkState {
                description: Some("ShortReadOK".into()),
                ..ShellLinkState::default()
            })
            .unwrap();
            let mut short_stm = ChunkStream {
                vtbl,
                refs: AtomicU32::new(1),
                data: raw.clone(),
                pos: 0,
                step: 3,
                lie_count: false,
            };
            assert_eq!(
                com_call_slot(out_a, 5, (&raw mut short_stm as usize) as u64, 0, 0),
                S_OK
            );
            assert_eq!(com_call_slot(out_a_w, 6, text.as_mut_ptr() as u64, 64, 0), S_OK);
            assert_eq!(from_wide(text.as_ptr()), "ShortReadOK");
            assert_eq!(short_stm.refs.load(Ordering::SeqCst), 1);

            // 3. Lying Read count (> requested) fails with STG_E_READFAULT and preserves state.
            let mut lying_stm = ChunkStream {
                vtbl,
                refs: AtomicU32::new(1),
                data: raw,
                pos: 0,
                step: 4,
                lie_count: true,
            };
            assert_eq!(
                com_call_slot(out_a, 5, (&raw mut lying_stm as usize) as u64, 0, 0),
                STG_E_READFAULT
            );
            assert_eq!(com_call_slot(out_a_w, 6, text.as_mut_ptr() as u64, 64, 0), S_OK);
            assert_eq!(from_wide(text.as_ptr()), "ShortReadOK");

            // 4. Crafted oversized ExtraData block size fails cleanly with STG_E_READFAULT.
            let mut huge = encode_ms_shllink(&ShellLinkState::default()).unwrap();
            let term_off = huge.len() - 4;
            huge[term_off..].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
            let mut huge_stm = ChunkStream {
                vtbl,
                refs: AtomicU32::new(1),
                data: huge,
                pos: 0,
                step: 64,
                lie_count: false,
            };
            assert_eq!(
                com_call_slot(out_a, 5, (&raw mut huge_stm as usize) as u64, 0, 0),
                STG_E_READFAULT
            );
            assert_eq!(com_call_slot(out_a_w, 6, text.as_mut_ptr() as u64, 64, 0), S_OK);
            assert_eq!(from_wide(text.as_ptr()), "ShortReadOK");

            com_call_release(out_a_w);
            com_call_release(out_b_w);
            assert_eq!(com_call_release(out_a), 0);
            assert_eq!(com_call_release(out_b), 0);
            com_call_release(stm);
            com_call_release(a_ps);
            com_call_release(b_ps);
            assert_eq!(com_call_release(a_w), 0);
            assert_eq!(com_call_release(b_w), 0);
        }
    }

    #[test]
    fn staged_sharing_aware_file_persistence_preserves_existing_file_on_lock_and_honors_stgm() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _mount = crate::path::tests::temp_mount(r"L:\");
            let dir = r"L:\shlink124_stage";
            let dir_w = to_wide_z(&dir);
            assert_eq!(CreateDirectoryW(dir_w.as_ptr(), null_mut()), TRUE);
            let lnk = format!(r"{dir}\primary.lnk");
            let copy_lnk = format!(r"{dir}\copy.lnk");
            let lnk_w = to_wide_z(&lnk);
            let copy_w = to_wide_z(&copy_lnk);

            let mut slw: *mut c_void = null_mut();
            let mut pf: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_ISHELL_LINK_W, null_mut(), &mut slw),
                Some(S_OK)
            );
            assert_eq!(
                com_call_qi_bytes(slw, IID_IPERSIST_FILE.to_bytes().as_ptr(), &mut pf),
                S_OK
            );

            // Save v1 cleanly via staged sibling commit.
            let v1_desc = to_wide_z("Version1");
            assert_eq!(com_call_slot(slw, 7, v1_desc.as_ptr() as u64, 0, 0), S_OK);
            let blk1 = make_block(0xA000_0031, b"V1Data");
            assert_eq!(Link_AddExtraDataSection(slw, blk1.as_ptr().cast()), TRUE);
            assert_eq!(
                com_call_slot(pf, 6, lnk_w.as_ptr() as u64, TRUE as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(pf, 4, 0, 0, 0), S_FALSE);

            // Hold primary.lnk open with FILE_SHARE_READ only (denies DELETE).
            let lock_h = CreateFileW(
                lnk_w.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                NULL,
            );
            assert_ne!(lock_h, INVALID_HANDLE_VALUE);
            let lock_guard = HandleGuard(lock_h);

            // Mutate to v2 and attempt overwrite -> must fail with SHARING_VIOLATION
            // WITHOUT truncating or corrupting v1 on disk!
            let v2_desc = to_wide_z("Version2");
            assert_eq!(com_call_slot(slw, 7, v2_desc.as_ptr() as u64, 0, 0), S_OK);
            let blk2 = make_block(0xA000_0032, b"V2Data!!");
            assert_eq!(Link_AddExtraDataSection(slw, blk2.as_ptr().cast()), TRUE);
            assert_eq!(
                com_call_slot(pf, 6, lnk_w.as_ptr() as u64, TRUE as u64, 0),
                hresult_from_win32(err::ERROR_SHARING_VIOLATION)
            );
            assert_eq!(com_call_slot(pf, 4, 0, 0, 0), S_OK); // still dirty!

            // Confirm v1 is completely intact on disk and STGM sharing modes work.
            let mut check_pf: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_IPERSIST_FILE, null_mut(), &mut check_pf),
                Some(S_OK)
            );
            // STGM_SHARE_EXCLUSIVE fails while lock_h is open for read.
            assert_eq!(
                com_call_slot(
                    check_pf,
                    5,
                    lnk_w.as_ptr() as u64,
                    STGM_SHARE_EXCLUSIVE as u64,
                    0,
                ),
                hresult_from_win32(err::ERROR_SHARING_VIOLATION)
            );
            // Invalid STGM share bits fail with STG_E_INVALIDFLAG.
            assert_eq!(
                com_call_slot(check_pf, 5, lnk_w.as_ptr() as u64, 0x70, 0),
                STG_E_INVALIDFLAG
            );
            // Shared read (dwMode=0) succeeds and still sees intact v1.
            assert_eq!(
                com_call_slot(check_pf, 5, lnk_w.as_ptr() as u64, 0, 0),
                S_OK
            );
            let mut check_w: *mut c_void = null_mut();
            assert_eq!(
                com_call_qi_bytes(check_pf, IID_ISHELL_LINK_W.to_bytes().as_ptr(), &mut check_w),
                S_OK
            );
            let mut desc_buf = [0u16; 64];
            assert_eq!(
                com_call_slot(check_w, 6, desc_buf.as_mut_ptr() as u64, 64, 0),
                S_OK
            );
            assert_eq!(from_wide(desc_buf.as_ptr()), "Version1");
            let b1 = Link_ReadExtraDataSection(check_pf, 0xA000_0031);
            assert!(!b1.is_null() && LocalFree(b1).is_null());
            assert!(Link_ReadExtraDataSection(check_pf, 0xA000_0032).is_null());

            // Release the reader lock; staged replace now succeeds atomically.
            drop(lock_guard);
            assert_eq!(
                com_call_slot(pf, 6, lnk_w.as_ptr() as u64, TRUE as u64, 0),
                S_OK
            );
            assert_eq!(com_call_slot(pf, 4, 0, 0, 0), S_FALSE);
            assert_eq!(
                com_call_slot(check_pf, 5, lnk_w.as_ptr() as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(check_w, 6, desc_buf.as_mut_ptr() as u64, 64, 0),
                S_OK
            );
            assert_eq!(from_wide(desc_buf.as_ptr()), "Version2");
            let b2 = Link_ReadExtraDataSection(check_pf, 0xA000_0032);
            assert!(!b2.is_null() && LocalFree(b2).is_null());

            // Save-a-copy (fRemember = FALSE) writes copy_lnk without changing GetCurFile.
            assert_eq!(
                com_call_slot(pf, 6, copy_w.as_ptr() as u64, FALSE as u64, 0),
                S_OK
            );
            let mut cur_file: LPWSTR = null_mut();
            assert_eq!(
                com_call_slot(pf, 8, (&mut cur_file as *mut LPWSTR) as u64, 0, 0),
                S_OK
            );
            assert!(!cur_file.is_null());
            assert_eq!(from_wide(cur_file), lnk);
            CoTaskMemFree(cur_file.cast());

            com_call_release(check_w);
            assert_eq!(com_call_release(check_pf), 0);
            com_call_release(pf);
            assert_eq!(com_call_release(slw), 0);

            assert_eq!(DeleteFileW(lnk_w.as_ptr()), TRUE);
            assert_eq!(DeleteFileW(copy_w.as_ptr()), TRUE);
            // Succeeds only if zero leftover staging temp files remain.
            assert_eq!(RemoveDirectoryW(dir_w.as_ptr()), TRUE);
        }
    }

    #[test]
    fn checked_com_dispatch_rejects_non_executable_targets_and_safe_unaligned_pidl() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());

        #[repr(C)]
        struct BadSlotCom {
            vtbl: *const usize,
            refs: AtomicU32,
        }

        unsafe extern "win64" fn bs_qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let Some(iid) = read_guid_from_bytes(riid.cast::<u8>()) else {
                return E_POINTER;
            };
            if iid == IID_IUnknown || iid == IID_ISHELL_LINK_DATA_LIST {
                (*this.cast::<BadSlotCom>())
                    .refs
                    .fetch_add(1, Ordering::Relaxed);
                ppv.write_unaligned(this);
                S_OK
            } else {
                ppv.write_unaligned(null_mut());
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn bs_add_ref(this: *mut c_void) -> ULONG {
            (*this.cast::<BadSlotCom>())
                .refs
                .fetch_add(1, Ordering::Relaxed)
                + 1
        }
        unsafe extern "win64" fn bs_release(this: *mut c_void) -> ULONG {
            (*this.cast::<BadSlotCom>())
                .refs
                .fetch_sub(1, Ordering::AcqRel)
                - 1
        }

        unsafe {
            // 1. Non-executable RW page as COM method target is rejected without jump.
            let rw = VirtualAlloc(null_mut(), GUARD_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE)
                .cast::<u8>();
            assert!(!rw.is_null());
            rw.write_bytes(0xC3, 32);
            let bad_addr = rw as usize;

            let bad_vtbl = [bad_addr; 8];
            let mut bad_obj = BadSlotCom {
                vtbl: bad_vtbl.as_ptr(),
                refs: AtomicU32::new(1),
            };
            let blk = make_block(0xA000_0044, b"Safe");
            assert_eq!(
                Link_AddExtraDataSection((&raw mut bad_obj).cast(), blk.as_ptr().cast()),
                FALSE
            );
            assert!(Link_ReadExtraDataSection((&raw mut bad_obj).cast(), 0xA000_0044).is_null());
            assert_eq!(
                Link_RemoveExtraDataSection((&raw mut bad_obj).cast(), 0xA000_0044),
                FALSE
            );

            // Real QI/AddRef/Release, but non-executable slots 3..=5: must reject AND balance refs.
            static GOOD_IUNK: OnceLock<[usize; 3]> = OnceLock::new();
            let _ = register_vtable_once(&GOOD_IUNK, || {
                [
                    bs_qi as *const () as usize,
                    bs_add_ref as *const () as usize,
                    bs_release as *const () as usize,
                ]
            });
            let partial_vtbl = [
                bs_qi as *const () as usize,
                bs_add_ref as *const () as usize,
                bs_release as *const () as usize,
                bad_addr,
                bad_addr,
                bad_addr,
                bad_addr,
                bad_addr,
            ];
            let mut partial = BadSlotCom {
                vtbl: partial_vtbl.as_ptr(),
                refs: AtomicU32::new(1),
            };
            assert_eq!(
                Link_AddExtraDataSection((&raw mut partial).cast(), blk.as_ptr().cast()),
                FALSE
            );
            assert!(Link_ReadExtraDataSection((&raw mut partial).cast(), 0xA000_0044).is_null());
            assert_eq!(
                Link_RemoveExtraDataSection((&raw mut partial).cast(), 0xA000_0044),
                FALSE
            );
            assert_eq!(partial.refs.load(Ordering::SeqCst), 1);

            // IPersistStream::Load / Save reject non-executable stream vtable slots.
            let mut slw: *mut c_void = null_mut();
            let mut ps: *mut c_void = null_mut();
            assert_eq!(
                create_instance(&CLSID_SHELL_LINK, &IID_ISHELL_LINK_W, null_mut(), &mut slw),
                Some(S_OK)
            );
            assert_eq!(
                com_call_qi_bytes(slw, IID_IPERSIST_STREAM.to_bytes().as_ptr(), &mut ps),
                S_OK
            );
            assert_eq!(
                com_call_slot(ps, 5, (&raw mut bad_obj as usize) as u64, 0, 0),
                E_POINTER
            );
            assert_eq!(
                com_call_slot(ps, 6, (&raw mut bad_obj as usize) as u64, FALSE as u64, 0),
                E_POINTER
            );
            assert_eq!(
                com_call_slot(ps, 5, (&raw mut partial as usize) as u64, 0, 0),
                E_POINTER
            );
            assert_eq!(
                com_call_slot(ps, 6, (&raw mut partial as usize) as u64, FALSE as u64, 0),
                E_POINTER
            );
            assert_eq!(partial.refs.load(Ordering::SeqCst), 1);

            // 2. Safe unaligned PIDL handling in SetIDList / GetIDList / GetPath / Resolve.
            let sample_path = r"C:\Windows\System32\kernel32.dll";
            let pidl = build_pidl_bytes_for_path(sample_path, false, 16, 0x20).unwrap();
            let mut odd = vec![0xEEu8; pidl.len() + 3];
            odd[1..1 + pidl.len()].copy_from_slice(&pidl);
            assert_eq!(
                com_call_slot(slw, 5, odd.as_ptr().add(1) as u64, 0, 0),
                S_OK
            );
            let mut got_pidl: *mut u8 = null_mut();
            assert_eq!(
                com_call_slot(slw, 4, (&mut got_pidl as *mut *mut u8) as u64, 0, 0),
                S_OK
            );
            assert!(!got_pidl.is_null());
            assert_eq!(
                std::slice::from_raw_parts(got_pidl, pidl.len()),
                pidl.as_slice()
            );
            ILFree(got_pidl);

            let mut path_buf = [0u16; MAX_PATH_CHARS];
            assert_eq!(
                com_call_slot(slw, 3, path_buf.as_mut_ptr() as u64, MAX_PATH_CHARS as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(path_buf.as_ptr()), sample_path);

            // Guard-page straddling PIDL fails SetIDList without corrupting existing IDList.
            let gp = GuardPair::new();
            let straddle = gp.boundary().sub(pidl.len() - 1);
            ptr::copy_nonoverlapping(pidl.as_ptr(), straddle, pidl.len() - 1);
            assert_eq!(com_call_slot(slw, 5, straddle as u64, 0, 0), E_INVALIDARG);
            assert_eq!(
                com_call_slot(slw, 3, path_buf.as_mut_ptr() as u64, MAX_PATH_CHARS as u64, 0),
                S_OK
            );
            assert_eq!(from_wide(path_buf.as_ptr()), sample_path);

            // SetIDList(NULL) clears BOTH IDList and cached path; Resolve on empty -> S_FALSE.
            assert_eq!(com_call_slot(slw, 5, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(slw, 4, (&mut got_pidl as *mut *mut u8) as u64, 0, 0),
                S_FALSE
            );
            assert_eq!(
                com_call_slot(slw, 3, path_buf.as_mut_ptr() as u64, MAX_PATH_CHARS as u64, 0),
                S_FALSE
            );
            assert_eq!(com_call_slot(slw, 19, 0, 0, 0), S_FALSE);

            // Resolve on nonexistent target fails honestly (never fakes success).
            let missing = to_wide_z(r"C:\nonexistent_shlink124_target_9999.bin");
            assert_eq!(com_call_slot(slw, 20, missing.as_ptr() as u64, 0, 0), S_OK);
            assert!(com_call_slot(slw, 19, 0, 0, 0) < 0);

            com_call_release(ps);
            assert_eq!(com_call_release(slw), 0);
            assert_eq!(VirtualFree(rw.cast(), 0, MEM_RELEASE), TRUE);
        }
    }
}
