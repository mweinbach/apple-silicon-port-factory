//! Historical Windows 95/98/NT/2000/XP/2003 `shell32.dll` icon-extraction exports
//! replacing Wine 12 stub rows in `db/wine12_exports.tsv`:
//! `ExtractIconResInfoA`, `ExtractIconResInfoW`, `InternalExtractIconListA`,
//! `InternalExtractIconListW`, and `SHGetFileIcon` (`#199`).
//!
//! # Corroborated static ABI & behavior evidence
//! - Microsoft Windows Server 2003 SP2 x86 `shell32.dll` (`6.0.3790.3959`,
//!   `sha256: 67ac468670ece5d1376642c37aeb47b96da681ac227a14444770274dafdfaba6`) and
//!   matching public `shell32.pdb`
//!   (`sha256: b63c0903929de20f5976f53c67974de975a69c4289356a991a2a52821bc20a2b`):
//!   - `ExtractIconResInfoW` (`#222`, RVA `0xd37a4`, `_ExtractIconResInfoW@20`):
//!     `WORD WINAPI ExtractIconResInfoW(HANDLE hInst, LPCWSTR lpszFileName, WORD wIconIndex, LPWORD lpSize, LPHANDLE lpIconRes)`.
//!     Resolves `lpszFileName` via `SearchPathW`, opens the disk file, and inspects the
//!     first 2 bytes:
//!     - `0x0000` (`.ICO`): requires `wIconIndex == 0` and `idType == 1`, builds a
//!       `GRPICONDIR` (`NEWHEADER` + 14-byte `RESDIR` entries with 1-based IDs), selects
//!       the best image via `LookupIconIdFromDirectory(dir, TRUE)`, reads its resource
//!       bytes into a movable zeroed `HGLOBAL` (`GHND = 0x42`), writes `*lpIconRes` and
//!       `*lpSize = (WORD)dwBytesInRes`, and returns `3`.
//!     - `0x5A4D` (`"MZ"`): follows `e_lfanew` (`+0x3C`) to an `IMAGE_OS2_HEADER`
//!       (`"NE"` = `0x454E`), validates `ne_exetyp` in `{0, 2, 4}` and `ne_restab > ne_rsrctab`,
//!       reads the NE resource table, checks `bWin30 = (ne_expver >= 0x0300)`:
//!       - When `bWin30`: loads `RT_GROUP_ICON` (`14`) at 0-based `wIconIndex`, selects
//!         the `RT_ICON` integer ID via `LookupIconIdFromDirectory`, locates that `RT_ICON`
//!         (`3`) entry, copies its bytes into a movable zeroed `HGLOBAL` (`GHND`), writes
//!         `*lpIconRes` and `*lpSize = (WORD)GlobalSize(hRes)`, and returns `3`.
//!       - When `!bWin30` (Win 2.x): loads `RT_ICON` (`3`) directly at 0-based
//!         `wIconIndex` into `HGLOBAL` (`GHND`), writes `*lpIconRes` and `*lpSize`, and
//!         returns `2`.
//!     - PE32/PE32+ (`"PE\0\0"`) and invalid/missing inputs return `0`.
//!     - Ownership: on non-zero return (`2` or `3`), caller owns `*lpIconRes` (`HGLOBAL`)
//!       and frees it via `GlobalFree`.
//!   - `ExtractIconResInfoA` (`#221`, RVA `0xd3cad`, `_ExtractIconResInfoA@20`):
//!     converts `lpszFileName` (`CP_ACP`) to UTF-16 and delegates to `ExtractIconResInfoW`.
//!   - `InternalExtractIconListW` (`#238`, RVA `0xd40f6`, `_InternalExtractIconListW@12`):
//!     `HGLOBAL WINAPI InternalExtractIconListW(HANDLE hInst, LPWSTR lpszExeFileName, LPINT lpnIcons)`.
//!     Queries total icon count (`ExtractIconW(hInst, file, -1)`), extracts all icons at
//!     `(GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON))` via
//!     `PrivateExtractIconsW`, packs `(HICON, UINT iIconId)` entries (`IconListEntry`:
//!     8 bytes on x86, 16 bytes on Win64 with natural alignment) into a movable zeroed
//!     `HGLOBAL` (`GHND = 0x42`), and returns it without dereferencing `lpnIcons`.
//!     Also extracts from 16-bit NE icon libraries via `CreateIconFromResourceEx` when
//!     `PrivateExtractIconsW` reports 0 for an existing on-disk NE file.
//!     Ownership: caller owns the returned `HGLOBAL` (`GlobalFree`) and every `HICON`
//!     entry inside it (`DestroyIcon`).
//!   - `InternalExtractIconListA` (`#229`, `_InternalExtractIconListA@12`):
//!     positive historical ANSI counterpart converting `lpszExeFileName` (`CP_ACP`) to
//!     UTF-16 and delegating to `InternalExtractIconListW` (matching `ExtractIconResInfoA`).
//!   - `SHGetFileIcon` (internal `_SHGetFileIcon@16`, RVA `0x11fff4`, also invoked by
//!     `ExtractAssociatedIconW` at RVA `0xd4056`; Windows 4.0 `shell32.dll` ordinal `#199`
//!     per Geoff Chappell `shell32/history/ords400.htm` and Wine 12 `db/wine12_exports.tsv`):
//!     `HICON WINAPI SHGetFileIcon(DWORD dwReserved, LPCWSTR pszPath, DWORD dwFileAttributes, UINT uFlags)`.
//!     Calls `SHGetFileInfoW(pszPath, dwFileAttributes, &sfi, sizeof(SHFILEINFOW), uFlags | SHGFI_ICON)`
//!     and returns `sfi.hIcon` (`0` on failure). Caller owns the returned `HICON` and frees
//!     it via `DestroyIcon`.
//! - Cross-corroborated against Microsoft Windows XP SP3 x86 `shell32.dll` (`6.0.2900.5512`,
//!   `sha256: 7c201e812138e2b9cbc2aa94e41d5573775d893b8104833a997acc79486d9a3a`):
//!   `ExtractIconResInfoA` (`#220`, RVA `0xb3077`), `ExtractIconResInfoW` (`#221`, RVA
//!   `0xb2b6e`), `InternalExtractIconListW` (`#229`, RVA `0xb3463`).

use super::{SHGetFileInfoW, MAX_PATH_CHARS, SHGFI_ICON, SHGFI_SYSICONINDEX};
use crate::kernel32::file::{create_file, get_file, FileKind, FileObj, SearchPathW, FILE_ATTRIBUTE_NORMAL};
use crate::kernel32::memory::{
    inaccessible, read_terminated_bytes, GlobalAlloc, GlobalFree, GlobalLock, GlobalSize,
    GlobalUnlock,
};
use crate::kernel32::string::mb_to_wide;
use crate::kernel32::threads::CloseHandle;
use crate::types::*;
use crate::user32::cursor::{
    CreateIconFromResourceEx, DestroyIcon, LookupIconIdFromDirectory, PrivateExtractIconsW,
};
use crate::user32::misc::GetSystemMetrics;
use std::os::unix::fs::FileExt;
use std::ptr::{null, null_mut};
use std::sync::Arc;

const GHND: u32 = 0x0042; // GMEM_MOVEABLE | GMEM_ZEROINIT
const GENERIC_READ: u32 = 0x8000_0000;
const OPEN_EXISTING: u32 = 3;

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D; // "MZ"
const IMAGE_OS2_SIGNATURE: u16 = 0x454E; // "NE"
const NE_EXETYP_UNKNOWN: u8 = 0;
const NE_EXETYP_WINDOWS: u8 = 2;
const NE_EXETYP_DEV386: u8 = 4;

const RT_ICON_TYPE: u16 = 3;
const RT_GROUP_ICON_TYPE: u16 = 14;
const ICON_RES_WIN2X: WORD = 2;
const ICON_RES_WIN30: WORD = 3;

const SM_CXICON: i32 = 11;
const SM_CYICON: i32 = 12;

const MAX_GUEST_PATH_UNITS: usize = 32_768;
const MAX_RES_BYTES: usize = 16 * 1024 * 1024;
const MAX_ICO_DIR_ENTRIES: usize = 256;
const MAX_ICON_LIST_COUNT: usize = 4096;
const SHFILEINFOW_SIZE: usize = 696;

/// Historical `shell32` icon-list element packed into the `HGLOBAL` returned by
/// `InternalExtractIconListA/W` (natural Win64 layout: 8-byte `HICON` + 4-byte `UINT`
/// + 4-byte zeroed tail padding).
#[repr(C)]
#[derive(Clone, Copy)]
struct IconListEntry {
    h_icon: usize,
    i_icon_id: u32,
    _pad: u32,
}
const _: () = assert!(std::mem::size_of::<IconListEntry>() == 16);

// ---------------------------------------------------------------------------
// Bounded unaligned guest I/O & RAII ownership helpers
// ---------------------------------------------------------------------------

unsafe fn writable<T>(ptr: *mut T, count: usize) -> bool {
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    ptr as usize > u16::MAX as usize
        && inaccessible(ptr as usize, bytes, true).is_none()
        && crate::heap::size(ptr.cast()).is_none_or(|n| bytes <= n)
}

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

unsafe fn valid_res_info_outputs(lp_size: *mut WORD, lp_icon_res: *mut HANDLE) -> bool {
    writable(lp_size, 1)
        && writable(lp_icon_res, 1)
        && !ranges_overlap(
            lp_size as usize,
            std::mem::size_of::<WORD>(),
            lp_icon_res as usize,
            std::mem::size_of::<HANDLE>(),
        )
}

unsafe fn read_guest_wide_z(ptr: LPCWSTR) -> Option<Vec<u16>> {
    if ptr as usize <= u16::MAX as usize {
        return None;
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, MAX_GUEST_PATH_UNITS).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let mut wide = Vec::new();
    wide.try_reserve_exact(bytes.len() / 2 + 1).ok()?;
    for chunk in bytes.chunks_exact(2) {
        wide.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    wide.push(0);
    Some(wide)
}

unsafe fn read_guest_ansi_as_wide_z(ptr: LPCSTR) -> Option<Vec<u16>> {
    if ptr as usize <= u16::MAX as usize {
        return None;
    }
    let bytes = read_terminated_bytes::<1>(ptr as usize, MAX_GUEST_PATH_UNITS).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let mut wide = mb_to_wide(0, 0, &bytes).ok()?;
    if wide.is_empty() {
        return None;
    }
    wide.try_reserve(1).ok()?;
    wide.push(0);
    Some(wide)
}

unsafe fn resolve_disk_file(wide_z: &[u16]) -> Option<Arc<FileObj>> {
    let mut resolved = [0u16; MAX_PATH_CHARS];
    let len = SearchPathW(
        null(),
        wide_z.as_ptr(),
        null(),
        resolved.len() as u32,
        resolved.as_mut_ptr(),
        null_mut(),
    ) as usize;
    if len == 0 || len >= resolved.len() {
        return None;
    }
    let path = String::from_utf16_lossy(&resolved[..len]);
    let handle = create_file(&path, GENERIC_READ, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL).ok()?;
    let obj = get_file(handle);
    CloseHandle(handle);
    obj.filter(|f| f.kind == FileKind::Disk)
}

fn read_exact_checked(file: &std::fs::File, file_len: u64, offset: u64, len: usize) -> Option<Vec<u8>> {
    if len == 0 || len > MAX_RES_BYTES {
        return None;
    }
    let end = offset.checked_add(len as u64)?;
    if end > file_len {
        return None;
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).ok()?;
    buf.resize(len, 0);
    file.read_exact_at(&mut buf, offset).ok()?;
    Some(buf)
}

unsafe fn alloc_global_copy(bytes: &[u8]) -> Option<HANDLE> {
    if bytes.is_empty() {
        return None;
    }
    let hglobal = GlobalAlloc(GHND, bytes.len());
    if hglobal.is_null() {
        return None;
    }
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        GlobalFree(hglobal);
        return None;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
    GlobalUnlock(hglobal);
    Some(hglobal)
}

fn rd_u16(buf: &[u8], off: usize) -> Option<u16> {
    let slice = buf.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn rd_u32(buf: &[u8], off: usize) -> Option<u32> {
    let slice = buf.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Owns extracted `HICON` handles until ownership is transferred into an `HGLOBAL`.
struct OwnedIcons(Vec<usize>);

impl OwnedIcons {
    fn new(handles: Vec<usize>) -> Self {
        Self(handles)
    }

    fn disarm(&mut self) {
        self.0.clear();
    }
}

impl Drop for OwnedIcons {
    fn drop(&mut self) {
        for h in self.0.drain(..) {
            if h != 0 {
                unsafe {
                    DestroyIcon(h);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 16-bit NE resource table & .ICO helpers
// ---------------------------------------------------------------------------

struct NeImage {
    is_win30: bool,
    align_shift: u32,
    res_tab: Vec<u8>,
}

impl NeImage {
    fn parse(file: &std::fs::File, file_len: u64) -> Option<Self> {
        let mut magic_buf = [0u8; 2];
        file.read_exact_at(&mut magic_buf, 0).ok()?;
        if u16::from_le_bytes(magic_buf) != IMAGE_DOS_SIGNATURE {
            return None;
        }
        let mut lfanew_buf = [0u8; 4];
        file.read_exact_at(&mut lfanew_buf, 0x3C).ok()?;
        let ne_off = u32::from_le_bytes(lfanew_buf) as u64;
        if ne_off == 0 || ne_off.checked_add(64)? > file_len {
            return None;
        }
        let mut ne_hdr = [0u8; 64];
        file.read_exact_at(&mut ne_hdr, ne_off).ok()?;
        if rd_u16(&ne_hdr, 0x00)? != IMAGE_OS2_SIGNATURE {
            return None;
        }
        let exetyp = ne_hdr[0x36];
        if !matches!(exetyp, NE_EXETYP_UNKNOWN | NE_EXETYP_WINDOWS | NE_EXETYP_DEV386) {
            return None;
        }
        let rsrctab = rd_u16(&ne_hdr, 0x24)?;
        let restab = rd_u16(&ne_hdr, 0x26)?;
        if restab <= rsrctab {
            return None;
        }
        let res_tab_len = (restab - rsrctab) as usize;
        if res_tab_len < 2 {
            return None;
        }
        let res_tab_off = ne_off.checked_add(rsrctab as u64)?;
        let res_tab = read_exact_checked(file, file_len, res_tab_off, res_tab_len)?;
        let align_shift = rd_u16(&res_tab, 0)? as u32;
        if align_shift >= 32 {
            return None;
        }
        let expver = rd_u16(&ne_hdr, 0x3E)?;
        Some(Self {
            is_win30: expver >= 0x0300,
            align_shift,
            res_tab,
        })
    }

    fn type_entries(&self, want_type: u16) -> Option<&[u8]> {
        let mut pos = 2usize;
        let max_steps = self.res_tab.len() / 2;
        for _ in 0..max_steps {
            let type_id = rd_u16(&self.res_tab, pos)?;
            if type_id == 0 {
                return None;
            }
            let count = rd_u16(&self.res_tab, pos.checked_add(2)?)? as usize;
            let entries_start = pos.checked_add(8)?;
            let entries_bytes = count.checked_mul(12)?;
            let entries_end = entries_start.checked_add(entries_bytes)?;
            let entries = self.res_tab.get(entries_start..entries_end)?;
            if (type_id & 0x8000) != 0 && (type_id & 0x7FFF) == want_type {
                return Some(entries);
            }
            pos = entries_end;
        }
        None
    }

    fn entry_count(&self, want_type: u16) -> usize {
        self.type_entries(want_type).map_or(0, |s| s.len() / 12)
    }

    fn entry_at(&self, want_type: u16, idx: usize) -> Option<(u64, usize, u16)> {
        let entries = self.type_entries(want_type)?;
        let off = idx.checked_mul(12)?;
        let entry = entries.get(off..off.checked_add(12)?)?;
        let rn_offset = rd_u16(entry, 0)? as u64;
        let rn_length = rd_u16(entry, 2)? as u64;
        let rn_id = rd_u16(entry, 6)?;
        let file_off = rn_offset.checked_shl(self.align_shift)?;
        let byte_len_u64 = rn_length.checked_shl(self.align_shift)?;
        let byte_len = usize::try_from(byte_len_u64).ok()?;
        if byte_len == 0 || byte_len > MAX_RES_BYTES {
            return None;
        }
        Some((file_off, byte_len, rn_id))
    }

    fn find_index_by_id(&self, want_type: u16, want_id: u16) -> Option<usize> {
        let entries = self.type_entries(want_type)?;
        for (idx, entry) in entries.chunks_exact(12).enumerate() {
            let rn_id = rd_u16(entry, 6)?;
            if (rn_id & 0x8000) != 0 && (rn_id & 0x7FFF) == want_id {
                return Some(idx);
            }
        }
        None
    }

    fn load_at(
        &self,
        file: &std::fs::File,
        file_len: u64,
        want_type: u16,
        idx: usize,
    ) -> Option<Vec<u8>> {
        let (off, len, _) = self.entry_at(want_type, idx)?;
        read_exact_checked(file, file_len, off, len)
    }
}

unsafe fn extract_ico_res_bytes(
    file: &std::fs::File,
    file_len: u64,
    w_icon_index: WORD,
) -> Option<Vec<u8>> {
    if w_icon_index != 0 {
        return None;
    }
    let hdr = read_exact_checked(file, file_len, 0, 6)?;
    if rd_u16(&hdr, 0)? != 0 || rd_u16(&hdr, 2)? != 1 {
        return None;
    }
    let raw_count = rd_u16(&hdr, 4)? as usize;
    if raw_count == 0 {
        return None;
    }
    if raw_count > MAX_ICO_DIR_ENTRIES {
        return None;
    }
    let count = raw_count;
    let dir_bytes = read_exact_checked(file, file_len, 6, count.checked_mul(16)?)?;

    // Synthesize a NEWHEADER + GRPICONDIRENTRY array with 1-based icon IDs so
    // LookupIconIdFromDirectory selects the optimal entry for the current metrics.
    let mut grp_dir = Vec::new();
    grp_dir.try_reserve_exact(6 + count * 14).ok()?;
    grp_dir.extend_from_slice(&0u16.to_le_bytes());
    grp_dir.extend_from_slice(&1u16.to_le_bytes());
    grp_dir.extend_from_slice(&(count as u16).to_le_bytes());

    let mut spans: Vec<(u32, u32)> = Vec::new();
    spans.try_reserve_exact(count).ok()?;
    for (i, entry) in dir_bytes.chunks_exact(16).enumerate() {
        grp_dir.extend_from_slice(&entry[0..12]);
        grp_dir.extend_from_slice(&((i + 1) as u16).to_le_bytes());
        let cb_res = rd_u32(entry, 8)?;
        let img_off = rd_u32(entry, 12)?;
        spans.push((img_off, cb_res));
    }

    let chosen = LookupIconIdFromDirectory(grp_dir.as_ptr(), TRUE);
    if chosen <= 0 || chosen as usize > count {
        return None;
    }
    let (img_off, cb_res) = spans[(chosen - 1) as usize];
    read_exact_checked(file, file_len, img_off as u64, cb_res as usize)
}

// LookupIconIdFromDirectory has no size parameter. Verify that the whole
// GRPICONDIR fits in this NE resource before passing it to USER32.
unsafe fn select_group_icon(group: &[u8]) -> Option<u16> {
    let count = rd_u16(group, 4)? as usize;
    if rd_u16(group, 0)? != 0 || rd_u16(group, 2)? != 1
        || !(1..=MAX_ICO_DIR_ENTRIES).contains(&count) || group.len() < 6 + 14 * count
    {
        return None;
    }
    let id = u16::try_from(LookupIconIdFromDirectory(group.as_ptr(), TRUE)).ok()?;
    (id != 0).then_some(id)
}

unsafe fn extract_ne_res_bytes(
    file: &std::fs::File,
    file_len: u64,
    w_icon_index: WORD,
) -> Option<(Vec<u8>, WORD)> {
    let ne = NeImage::parse(file, file_len)?;
    let icon_idx = if ne.is_win30 {
        let grp_bytes = ne.load_at(file, file_len, RT_GROUP_ICON_TYPE, w_icon_index as usize)?;
        ne.find_index_by_id(RT_ICON_TYPE, select_group_icon(&grp_bytes)?)?
    } else {
        w_icon_index as usize
    };
    let icon_bytes = ne.load_at(file, file_len, RT_ICON_TYPE, icon_idx)?;
    let version_ret = if ne.is_win30 {
        ICON_RES_WIN30
    } else {
        ICON_RES_WIN2X
    };
    Some((icon_bytes, version_ret))
}

unsafe fn pack_icon_list_hglobal(icons: &mut OwnedIcons, ids: &[u32]) -> HANDLE {
    let count = icons.0.len().min(ids.len());
    if count == 0 {
        return null_mut();
    }
    let Some(total_bytes) = count.checked_mul(std::mem::size_of::<IconListEntry>()) else {
        return null_mut();
    };
    let hglobal = GlobalAlloc(GHND, total_bytes);
    if hglobal.is_null() {
        return null_mut();
    }
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        GlobalFree(hglobal);
        return null_mut();
    }
    let out = ptr.cast::<IconListEntry>();
    for i in 0..count {
        out.add(i).write_unaligned(IconListEntry {
            h_icon: icons.0[i],
            i_icon_id: ids[i],
            _pad: 0,
        });
    }
    GlobalUnlock(hglobal);
    // Transfer ownership of all HICONs and the HGLOBAL to the caller.
    icons.disarm();
    hglobal
}

unsafe fn extract_ne_icon_list(wide_z: &[u16]) -> HANDLE {
    let Some(obj) = resolve_disk_file(wide_z) else {
        return null_mut();
    };
    let Ok(meta) = obj.file().metadata() else {
        return null_mut();
    };
    let file_len = meta.len();
    let Some(ne) = NeImage::parse(obj.file(), file_len) else {
        return null_mut();
    };
    let cx = GetSystemMetrics(SM_CXICON);
    let cy = GetSystemMetrics(SM_CYICON);

    let mut owned = OwnedIcons::new(Vec::new());
    let mut ids = Vec::new();
    if ne.is_win30 {
        let group_count = ne.entry_count(RT_GROUP_ICON_TYPE).min(MAX_ICON_LIST_COUNT);
        for grp_idx in 0..group_count {
            let Some(grp_bytes) = ne.load_at(obj.file(), file_len, RT_GROUP_ICON_TYPE, grp_idx)
            else {
                continue;
            };
            let Some(icon_id) = select_group_icon(&grp_bytes) else {
                continue;
            };
            let Some(icon_idx) = ne.find_index_by_id(RT_ICON_TYPE, icon_id) else {
                continue;
            };
            let Some(icon_bytes) = ne.load_at(obj.file(), file_len, RT_ICON_TYPE, icon_idx) else {
                continue;
            };
            let h_icon = CreateIconFromResourceEx(
                icon_bytes.as_ptr(),
                icon_bytes.len() as u32,
                TRUE,
                0x0003_0000,
                cx,
                cy,
                0,
            );
            if h_icon != 0 {
                owned.0.push(h_icon);
                ids.push(icon_id as u32);
            }
        }
    } else {
        let icon_count = ne.entry_count(RT_ICON_TYPE).min(MAX_ICON_LIST_COUNT);
        for icon_idx in 0..icon_count {
            let Some((_, _, rn_id)) = ne.entry_at(RT_ICON_TYPE, icon_idx) else {
                continue;
            };
            let Some(icon_bytes) = ne.load_at(obj.file(), file_len, RT_ICON_TYPE, icon_idx) else {
                continue;
            };
            let h_icon = CreateIconFromResourceEx(
                icon_bytes.as_ptr(),
                icon_bytes.len() as u32,
                TRUE,
                0x0003_0000,
                cx,
                cy,
                0,
            );
            if h_icon != 0 {
                owned.0.push(h_icon);
                ids.push((rn_id & 0x7FFF) as u32);
            }
        }
    }
    pack_icon_list_hglobal(&mut owned, &ids)
}

// ---------------------------------------------------------------------------
// Exported shell32.dll entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ExtractIconResInfoW(
    _h_inst: HANDLE,
    lpsz_file_name: LPCWSTR,
    w_icon_index: WORD,
    lp_size: *mut WORD,
    lp_icon_res: *mut HANDLE,
) -> WORD {
    if !valid_res_info_outputs(lp_size, lp_icon_res) {
        return 0;
    }
    let Some(wide_z) = read_guest_wide_z(lpsz_file_name) else {
        return 0;
    };
    let Some(obj) = resolve_disk_file(&wide_z) else {
        return 0;
    };
    let Ok(meta) = obj.file().metadata() else {
        return 0;
    };
    let file_len = meta.len();
    if file_len < 2 {
        return 0;
    }
    let mut magic_buf = [0u8; 2];
    if obj.file().read_exact_at(&mut magic_buf, 0).is_err() {
        return 0;
    }
    let (res_bytes, ret_ver) = match u16::from_le_bytes(magic_buf) {
        0x0000 => match extract_ico_res_bytes(obj.file(), file_len, w_icon_index) {
            Some(bytes) => (bytes, ICON_RES_WIN30),
            None => return 0,
        },
        IMAGE_DOS_SIGNATURE => match extract_ne_res_bytes(obj.file(), file_len, w_icon_index) {
            Some(pair) => pair,
            None => return 0,
        },
        _ => return 0,
    };

    let Some(hglobal) = alloc_global_copy(&res_bytes) else {
        return 0;
    };
    if !valid_res_info_outputs(lp_size, lp_icon_res) {
        GlobalFree(hglobal);
        return 0;
    }
    let cb_size = GlobalSize(hglobal) as WORD;
    lp_icon_res.write_unaligned(hglobal);
    lp_size.write_unaligned(cb_size);
    ret_ver
}

pub unsafe extern "win64" fn ExtractIconResInfoA(
    h_inst: HANDLE,
    lpsz_file_name: LPCSTR,
    w_icon_index: WORD,
    lp_size: *mut WORD,
    lp_icon_res: *mut HANDLE,
) -> WORD {
    if !valid_res_info_outputs(lp_size, lp_icon_res) {
        return 0;
    }
    let Some(wide_z) = read_guest_ansi_as_wide_z(lpsz_file_name) else {
        return 0;
    };
    ExtractIconResInfoW(h_inst, wide_z.as_ptr(), w_icon_index, lp_size, lp_icon_res)
}

pub unsafe extern "win64" fn InternalExtractIconListW(
    _h_inst: HANDLE,
    lpsz_exe_file_name: LPCWSTR,
    _lpn_icons: *mut i32,
) -> HANDLE {
    let Some(wide_z) = read_guest_wide_z(lpsz_exe_file_name) else {
        return null_mut();
    };
    let count = PrivateExtractIconsW(wide_z.as_ptr(), 0, 0, 0, null_mut(), null_mut(), 0, 0);
    if count == u32::MAX {
        return null_mut();
    }
    if count == 0 {
        return extract_ne_icon_list(&wide_z);
    }

    let n = (count as usize).min(MAX_ICON_LIST_COUNT);
    let mut owned = OwnedIcons::new(vec![0usize; n]);
    let mut ids = vec![0u32; n];
    let cx = GetSystemMetrics(SM_CXICON);
    let cy = GetSystemMetrics(SM_CYICON);
    let got = PrivateExtractIconsW(
        wide_z.as_ptr(),
        0,
        cx,
        cy,
        owned.0.as_mut_ptr(),
        ids.as_mut_ptr(),
        n as u32,
        0,
    );
    if got == 0 || got == u32::MAX {
        return null_mut();
    }
    let actual = (got as usize).min(n);
    for h in owned.0.drain(actual..) {
        if h != 0 {
            DestroyIcon(h);
        }
    }
    ids.truncate(actual);
    pack_icon_list_hglobal(&mut owned, &ids)
}

pub unsafe extern "win64" fn InternalExtractIconListA(
    h_inst: HANDLE,
    lpsz_exe_file_name: LPCSTR,
    lpn_icons: *mut i32,
) -> HANDLE {
    let Some(wide_z) = read_guest_ansi_as_wide_z(lpsz_exe_file_name) else {
        return null_mut();
    };
    InternalExtractIconListW(h_inst, wide_z.as_ptr(), lpn_icons)
}

pub unsafe extern "win64" fn SHGetFileIcon(
    _dw_reserved: DWORD,
    psz_path: LPCWSTR,
    dw_file_attributes: DWORD,
    u_flags: UINT,
) -> usize {
    if psz_path.is_null() {
        return 0;
    }
    // SHGetFileIcon delegates to SHGetFileInfoW(..., uFlags | SHGFI_ICON) and
    // returns sfi.hIcon. Strip SHGFI_SYSICONINDEX so SHGetFileInfoW does not
    // acquire a separate IImageList COM reference whose return value is dropped.
    let mut sfi = [0u8; SHFILEINFOW_SIZE];
    let query_flags = (u_flags | SHGFI_ICON) & !SHGFI_SYSICONINDEX;
    let ret = SHGetFileInfoW(
        psz_path,
        dw_file_attributes,
        sfi.as_mut_ptr(),
        SHFILEINFOW_SIZE as u32,
        query_flags,
    );
    let h_icon = sfi.as_ptr().cast::<usize>().read_unaligned();
    if ret == 0 {
        if h_icon != 0 {
            DestroyIcon(h_icon);
        }
        return 0;
    }
    h_icon
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{ILCreateFromPathW, ILFree, SHGFI_PIDL, SHGFI_USEFILEATTRIBUTES};
    use crate::misc::gdi32::DeleteObject;
    use crate::strings::to_wide_z;
    use crate::user32::cursor::{icon_dimensions, GetIconInfo, ICONINFO};
    use std::ffi::CString;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    const SHGFI_SMALLICON: u32 = 0x0000_0001;
    const SHGFI_EXETYPE: u32 = 0x0000_2000;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

    static NEXT_TEST_DIR: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_temp_mount() -> (TempDirGuard, crate::path::tests::ScopedMountGuard, String) {
        let seq = NEXT_TEST_DIR.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("ico98-test-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let win_prefix = format!(r"Q:\ico98-test-{seq}");
        let mount = crate::path::tests::scoped_mount_for_test(&win_prefix, &root);
        (TempDirGuard(root), mount, win_prefix)
    }

    fn make_icon_dib(width: u32, height: u32, bgra: [u8; 4]) -> Vec<u8> {
        let mut dib = Vec::new();
        // BITMAPINFOHEADER (40 bytes): biHeight is doubled for XOR + AND masks.
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&(width as i32).to_le_bytes());
        dib.extend_from_slice(&((height * 2) as i32).to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        let xor_bytes = (width * height * 4) as usize;
        let and_stride = (((width as usize + 31) / 32) * 4).max(4);
        let and_bytes = and_stride * height as usize;
        dib.extend_from_slice(&((xor_bytes + and_bytes) as u32).to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]); // pels/meter + clrUsed + clrImportant
        for _ in 0..(width * height) {
            dib.extend_from_slice(&bgra);
        }
        dib.resize(dib.len() + and_bytes, 0);
        dib
    }

    fn make_ico(images: &[(u32, u32, [u8; 4])]) -> Vec<u8> {
        let dibs: Vec<Vec<u8>> = images
            .iter()
            .map(|&(w, h, px)| make_icon_dib(w, h, px))
            .collect();
        let mut out = Vec::new();
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&(images.len() as u16).to_le_bytes());
        let mut offset = 6 + images.len() * 16;
        for (i, &(w, h, _)) in images.iter().enumerate() {
            out.push(if w >= 256 { 0 } else { w as u8 });
            out.push(if h >= 256 { 0 } else { h as u8 });
            out.push(0); // color count
            out.push(0); // reserved
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&32u16.to_le_bytes());
            out.extend_from_slice(&(dibs[i].len() as u32).to_le_bytes());
            out.extend_from_slice(&(offset as u32).to_le_bytes());
            offset += dibs[i].len();
        }
        for dib in dibs {
            out.extend_from_slice(&dib);
        }
        out
    }

    fn make_grp_dir(entries: &[(u32, u32, usize, u16)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for &(w, h, dib_len, icon_id) in entries {
            out.push(if w >= 256 { 0 } else { w as u8 });
            out.push(if h >= 256 { 0 } else { h as u8 });
            out.push(0);
            out.push(0);
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&32u16.to_le_bytes());
            out.extend_from_slice(&(dib_len as u32).to_le_bytes());
            out.extend_from_slice(&icon_id.to_le_bytes());
        }
        out
    }

    fn pad_to(buf: &mut Vec<u8>, align: usize) {
        let rem = buf.len() % align;
        if rem != 0 {
            buf.resize(buf.len() + (align - rem), 0);
        }
    }

    /// Build a minimal valid 16-bit NE icon library (`ne_expver = 0x0300` for Win 3.0+
    /// `RT_GROUP_ICON` -> `RT_ICON`, or `0x0200` for Win 2.x direct `RT_ICON`).
    fn make_ne_icon_file(expver: u16, icons: &[(u16, u32, u32, [u8; 4])]) -> Vec<u8> {
        const ALIGN_SHIFT: u16 = 4; // 16-byte sectors
        const SECTOR: usize = 1 << ALIGN_SHIFT;
        const NE_OFF: usize = 0x40;

        let mut payloads: Vec<(u16, u16, Vec<u8>)> = Vec::new(); // (type, id, data)
        if expver >= 0x0300 {
            for (g_idx, &(icon_id, w, h, px)) in icons.iter().enumerate() {
                let dib = make_icon_dib(w, h, px);
                let grp = make_grp_dir(&[(w, h, dib.len(), icon_id)]);
                payloads.push((RT_GROUP_ICON_TYPE, (g_idx + 1) as u16, grp));
                payloads.push((RT_ICON_TYPE, icon_id, dib));
            }
        } else {
            for &(icon_id, w, h, px) in icons {
                let dib = make_icon_dib(w, h, px);
                payloads.push((RT_ICON_TYPE, icon_id, dib));
            }
        }

        let groups: Vec<_> = payloads
            .iter()
            .filter(|(t, _, _)| *t == RT_GROUP_ICON_TYPE)
            .collect();
        let rt_icons: Vec<_> = payloads
            .iter()
            .filter(|(t, _, _)| *t == RT_ICON_TYPE)
            .collect();

        // Resource table starts right after the 64-byte NE header (offset 0x40 relative to NE_OFF).
        let res_tab_rel = 0x40u16;
        let mut res_tab_size = 2usize; // align_shift
        if !groups.is_empty() {
            res_tab_size += 8 + groups.len() * 12;
        }
        if !rt_icons.is_empty() {
            res_tab_size += 8 + rt_icons.len() * 12;
        }
        res_tab_size += 2; // terminating 0 type_id
        let restab_rel = res_tab_rel + res_tab_size as u16;

        let mut file = vec![0u8; NE_OFF + restab_rel as usize];
        // DOS header
        file[0..2].copy_from_slice(&IMAGE_DOS_SIGNATURE.to_le_bytes());
        file[0x3C..0x40].copy_from_slice(&(NE_OFF as u32).to_le_bytes());
        // NE header
        file[NE_OFF..NE_OFF + 2].copy_from_slice(&IMAGE_OS2_SIGNATURE.to_le_bytes());
        file[NE_OFF + 0x24..NE_OFF + 0x26].copy_from_slice(&res_tab_rel.to_le_bytes());
        file[NE_OFF + 0x26..NE_OFF + 0x28].copy_from_slice(&restab_rel.to_le_bytes());
        file[NE_OFF + 0x36] = NE_EXETYP_WINDOWS;
        file[NE_OFF + 0x3E..NE_OFF + 0x40].copy_from_slice(&expver.to_le_bytes());

        // Append resource data blobs on SECTOR boundaries and record (sector_off, sector_len).
        let mut placed_groups = Vec::new();
        for &(_, id, ref data) in &groups {
            pad_to(&mut file, SECTOR);
            let sec_off = (file.len() / SECTOR) as u16;
            file.extend_from_slice(data);
            pad_to(&mut file, SECTOR);
            let sec_len = ((file.len() / SECTOR) as u16) - sec_off;
            placed_groups.push((sec_off, sec_len, id));
        }
        let mut placed_icons = Vec::new();
        for &(_, id, ref data) in &rt_icons {
            pad_to(&mut file, SECTOR);
            let sec_off = (file.len() / SECTOR) as u16;
            file.extend_from_slice(data);
            pad_to(&mut file, SECTOR);
            let sec_len = ((file.len() / SECTOR) as u16) - sec_off;
            placed_icons.push((sec_off, sec_len, id));
        }

        // Populate resource table.
        let mut pos = NE_OFF + res_tab_rel as usize;
        file[pos..pos + 2].copy_from_slice(&ALIGN_SHIFT.to_le_bytes());
        pos += 2;
        for (rtype, list) in [
            (RT_GROUP_ICON_TYPE, &placed_groups),
            (RT_ICON_TYPE, &placed_icons),
        ] {
            if list.is_empty() {
                continue;
            }
            file[pos..pos + 2].copy_from_slice(&(rtype | 0x8000).to_le_bytes());
            file[pos + 2..pos + 4].copy_from_slice(&(list.len() as u16).to_le_bytes());
            pos += 8;
            for &(sec_off, sec_len, id) in list {
                file[pos..pos + 2].copy_from_slice(&sec_off.to_le_bytes());
                file[pos + 2..pos + 4].copy_from_slice(&sec_len.to_le_bytes());
                file[pos + 4..pos + 6].copy_from_slice(&0x0C30u16.to_le_bytes());
                file[pos + 6..pos + 8].copy_from_slice(&(id | 0x8000).to_le_bytes());
                pos += 12;
            }
        }
        file[pos..pos + 2].copy_from_slice(&0u16.to_le_bytes());
        file
    }

    /// Build a minimal valid PE32+ DLL with `.rsrc` containing 2 `RT_GROUP_ICON` + `RT_ICON` pairs.
    fn make_pe64_icon_dll(icons: &[(u16, u32, u32, [u8; 4])]) -> Vec<u8> {
        const RSRC_RVA: u32 = 0x1000;
        const RSRC_RAW: usize = 0x200;

        let mut rt_icons = Vec::new();
        let mut rt_groups = Vec::new();
        for (i, &(id, w, h, px)) in icons.iter().enumerate() {
            let dib = make_icon_dib(w, h, px);
            let grp = make_grp_dir(&[(w, h, dib.len(), id)]);
            rt_icons.push((id, dib));
            rt_groups.push(((i + 1) as u16, grp));
        }

        // Build .rsrc:
        // Level 1 (types: RT_ICON=3, RT_GROUP_ICON=14): 16 + 2*8 = 32 bytes
        // Level 2 for RT_ICON: 16 + N*8
        // Level 2 for RT_GROUP_ICON: 16 + N*8
        // Level 3 (1 lang=0x0409 each): 2*N * (16 + 8) = 2*N*24
        // Data entries (IMAGE_RESOURCE_DATA_ENTRY, 16 bytes each): 2*N*16
        let n = icons.len();
        let l1_off = 0usize;
        let l2_icon_off = l1_off + 16 + 2 * 8;
        let l2_grp_off = l2_icon_off + 16 + n * 8;
        let l3_base = l2_grp_off + 16 + n * 8;
        let data_entries_base = l3_base + (2 * n) * 24;
        let blobs_base = data_entries_base + (2 * n) * 16;

        let mut rsrc = vec![0u8; blobs_base];
        let write_dir = |buf: &mut [u8], off: usize, entries: &[(u32, u32)]| {
            buf[off + 14..off + 16].copy_from_slice(&(entries.len() as u16).to_le_bytes());
            for (k, &(name, target)) in entries.iter().enumerate() {
                let e = off + 16 + k * 8;
                buf[e..e + 4].copy_from_slice(&name.to_le_bytes());
                buf[e + 4..e + 8].copy_from_slice(&target.to_le_bytes());
            }
        };

        write_dir(
            &mut rsrc,
            l1_off,
            &[
                (RT_ICON_TYPE as u32, 0x8000_0000 | l2_icon_off as u32),
                (RT_GROUP_ICON_TYPE as u32, 0x8000_0000 | l2_grp_off as u32),
            ],
        );

        let mut l2_icons = Vec::new();
        for (i, &(id, _)) in rt_icons.iter().enumerate() {
            l2_icons.push((id as u32, 0x8000_0000 | (l3_base + i * 24) as u32));
        }
        write_dir(&mut rsrc, l2_icon_off, &l2_icons);

        let mut l2_grps = Vec::new();
        for (i, &(id, _)) in rt_groups.iter().enumerate() {
            l2_grps.push((id as u32, 0x8000_0000 | (l3_base + (n + i) * 24) as u32));
        }
        write_dir(&mut rsrc, l2_grp_off, &l2_grps);

        let mut all_blobs: Vec<&[u8]> = Vec::new();
        for (_, b) in &rt_icons {
            all_blobs.push(b);
        }
        for (_, b) in &rt_groups {
            all_blobs.push(b);
        }
        for (idx, blob) in all_blobs.iter().enumerate() {
            let l3_off = l3_base + idx * 24;
            let de_off = data_entries_base + idx * 16;
            write_dir(&mut rsrc, l3_off, &[(0x0409, de_off as u32)]);
            pad_to(&mut rsrc, 4);
            let blob_rva = RSRC_RVA + rsrc.len() as u32;
            rsrc.extend_from_slice(blob);
            rsrc[de_off..de_off + 4].copy_from_slice(&blob_rva.to_le_bytes());
            rsrc[de_off + 4..de_off + 8].copy_from_slice(&(blob.len() as u32).to_le_bytes());
        }

        let rsrc_vsize = rsrc.len() as u32;
        pad_to(&mut rsrc, 0x200);
        let rsrc_raw_size = rsrc.len() as u32;
        let size_of_image = RSRC_RVA + ((rsrc_vsize + 0xFFF) & !0xFFF);

        let mut pe = vec![0u8; RSRC_RAW];
        // DOS header
        pe[0..2].copy_from_slice(&IMAGE_DOS_SIGNATURE.to_le_bytes());
        pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        // PE32+ header at 0x80
        let p = 0x80usize;
        pe[p..p + 4].copy_from_slice(b"PE\0\0");
        pe[p + 4..p + 6].copy_from_slice(&0x8664u16.to_le_bytes()); // AMD64
        pe[p + 6..p + 8].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections
        pe[p + 20..p + 22].copy_from_slice(&0xF0u16.to_le_bytes()); // SizeOfOptionalHeader
        pe[p + 22..p + 24].copy_from_slice(&0x2022u16.to_le_bytes()); // Characteristics
        let opt = p + 24;
        pe[opt..opt + 2].copy_from_slice(&0x020Bu16.to_le_bytes()); // PE32+
        pe[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes()); // SectionAlignment
        pe[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes()); // FileAlignment
        pe[opt + 56..opt + 60].copy_from_slice(&size_of_image.to_le_bytes());
        pe[opt + 60..opt + 64].copy_from_slice(&(RSRC_RAW as u32).to_le_bytes());
        pe[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes
        // DataDirectory[2] = Resource table (opt + 112 + 16)
        pe[opt + 128..opt + 132].copy_from_slice(&RSRC_RVA.to_le_bytes());
        pe[opt + 132..opt + 136].copy_from_slice(&rsrc_vsize.to_le_bytes());
        // Section header ".rsrc" at opt + 0xF0
        let sec = opt + 0xF0;
        pe[sec..sec + 5].copy_from_slice(b".rsrc");
        pe[sec + 8..sec + 12].copy_from_slice(&rsrc_vsize.to_le_bytes());
        pe[sec + 12..sec + 16].copy_from_slice(&RSRC_RVA.to_le_bytes());
        pe[sec + 16..sec + 20].copy_from_slice(&rsrc_raw_size.to_le_bytes());
        pe[sec + 20..sec + 24].copy_from_slice(&(RSRC_RAW as u32).to_le_bytes());
        pe[sec + 36..sec + 40].copy_from_slice(&0x4000_0040u32.to_le_bytes());
        pe.extend_from_slice(&rsrc);
        pe
    }

    unsafe fn verify_and_destroy_icon(h_icon: usize, expected_dim: Option<(u32, u32)>) {
        assert_ne!(h_icon, 0);
        if let Some(dim) = expected_dim {
            assert_eq!(icon_dimensions(h_icon), Some(dim));
        }
        let mut info = ICONINFO {
            f_icon: 0,
            x_hotspot: 0,
            y_hotspot: 0,
            hbm_mask: 0,
            hbm_color: 0,
        };
        assert_eq!(GetIconInfo(h_icon, &mut info), TRUE);
        assert_eq!(info.f_icon, TRUE);
        assert_ne!(info.hbm_mask, 0);
        DeleteObject(info.hbm_mask);
        if info.hbm_color != 0 {
            DeleteObject(info.hbm_color);
        }
        assert_eq!(DestroyIcon(h_icon), TRUE);
    }

    #[test]
    fn extract_icon_res_info_ico_and_ne_positive_and_negative() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (dir, _mount, prefix) = make_temp_mount();

        let dib32 = make_icon_dib(32, 32, [0x11, 0x44, 0xCC, 0xFF]);
        let ico_bytes = make_ico(&[
            (16, 16, [0x22, 0x88, 0x33, 0xFF]),
            (32, 32, [0x11, 0x44, 0xCC, 0xFF]),
        ]);
        let ne30_bytes = make_ne_icon_file(
            0x0300,
            &[
                (10, 32, 32, [0x10, 0x20, 0xE0, 0xFF]),
                (20, 32, 32, [0xE0, 0x20, 0x10, 0xFF]),
            ],
        );
        let ne2x_bytes = make_ne_icon_file(0x0200, &[(1, 16, 16, [0x33, 0xCC, 0x55, 0xFF])]);
        let pe64_bytes = make_pe64_icon_dll(&[(10, 32, 32, [0xAA, 0x55, 0x22, 0xFF])]);

        fs::write(dir.0.join("sample.ico"), &ico_bytes).unwrap();
        fs::write(dir.0.join("win30.icl"), &ne30_bytes).unwrap();
        fs::write(dir.0.join("win2x.exe"), &ne2x_bytes).unwrap();
        fs::write(dir.0.join("sample64.dll"), &pe64_bytes).unwrap();
        fs::write(dir.0.join("junk.bin"), b"not an icon or ne").unwrap();

        unsafe {
            // 1. .ICO via unaligned UTF-16 path and unaligned output slots -> returns 3.
            let ico_w = to_wide_z(&format!(r"{prefix}\sample.ico"));
            let mut unaligned_path = vec![0xAAu8; ico_w.len() * 2 + 1];
            for (i, &u) in ico_w.iter().enumerate() {
                unaligned_path[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            let mut raw_out = [0x55u8; 24];
            let p_size = raw_out.as_mut_ptr().add(1).cast::<WORD>();
            let p_res = raw_out.as_mut_ptr().add(5).cast::<HANDLE>();

            assert_eq!(
                ExtractIconResInfoW(
                    null_mut(),
                    unaligned_path.as_ptr().add(1).cast::<u16>(),
                    0,
                    p_size,
                    p_res,
                ),
                ICON_RES_WIN30
            );
            let h_ico = p_res.read_unaligned();
            assert!(!h_ico.is_null());
            assert_eq!(p_size.read_unaligned() as usize, dib32.len());
            assert_eq!(GlobalSize(h_ico), dib32.len());
            let locked = GlobalLock(h_ico).cast::<u8>();
            assert!(!locked.is_null());
            let slice = std::slice::from_raw_parts(locked, dib32.len());
            assert_eq!(slice, dib32.as_slice());
            let decoded = CreateIconFromResourceEx(locked, dib32.len() as u32, TRUE, 0x0003_0000, 32, 32, 0);
            verify_and_destroy_icon(decoded, Some((32, 32)));
            GlobalUnlock(h_ico);
            assert!(GlobalFree(h_ico).is_null());

            // .ICO index 1 is out of range -> returns 0 and leaves outputs unchanged.
            p_size.write_unaligned(0xBEEF);
            p_res.write_unaligned(0x1234usize as HANDLE);
            assert_eq!(
                ExtractIconResInfoW(null_mut(), ico_w.as_ptr(), 1, p_size, p_res),
                0
            );
            assert_eq!(p_size.read_unaligned(), 0xBEEF);
            assert_eq!(p_res.read_unaligned(), 0x1234usize as HANDLE);

            // 2. .ICO via ANSI ExtractIconResInfoA -> returns 3.
            let ico_a = CString::new(format!(r"{prefix}\sample.ico")).unwrap();
            let mut sz_a: WORD = 0;
            let mut h_a: HANDLE = null_mut();
            assert_eq!(
                ExtractIconResInfoA(null_mut(), ico_a.as_ptr().cast(), 0, &mut sz_a, &mut h_a),
                ICON_RES_WIN30
            );
            assert!(!h_a.is_null());
            assert_eq!(sz_a as usize, dib32.len());
            assert!(GlobalFree(h_a).is_null());

            // 3. Win 3.0+ NE library with 2 icon groups -> returns 3 for indices 0 and 1, 0 for 2.
            let ne30_w = to_wide_z(&format!(r"{prefix}\win30.icl"));
            let mut sz0: WORD = 0;
            let mut h0: HANDLE = null_mut();
            let mut sz1: WORD = 0;
            let mut h1: HANDLE = null_mut();
            assert_eq!(
                ExtractIconResInfoW(null_mut(), ne30_w.as_ptr(), 0, &mut sz0, &mut h0),
                ICON_RES_WIN30
            );
            assert_eq!(
                ExtractIconResInfoW(null_mut(), ne30_w.as_ptr(), 1, &mut sz1, &mut h1),
                ICON_RES_WIN30
            );
            assert!(!h0.is_null() && !h1.is_null());
            assert_ne!(h0, h1);
            let p0 = GlobalLock(h0).cast::<u8>();
            let p1 = GlobalLock(h1).cast::<u8>();
            assert_eq!(std::slice::from_raw_parts(p0.add(40), 4), &[0x10, 0x20, 0xE0, 0xFF]);
            assert_eq!(std::slice::from_raw_parts(p1.add(40), 4), &[0xE0, 0x20, 0x10, 0xFF]);
            GlobalUnlock(h0);
            GlobalUnlock(h1);
            assert!(GlobalFree(h0).is_null());
            assert!(GlobalFree(h1).is_null());
            assert_eq!(
                ExtractIconResInfoW(null_mut(), ne30_w.as_ptr(), 2, &mut sz0, &mut h0),
                0
            );

            // 4. Win 2.x NE executable -> returns 2 for index 0, 0 for index 1.
            let ne2x_w = to_wide_z(&format!(r"{prefix}\win2x.exe"));
            let mut sz2: WORD = 0;
            let mut h2: HANDLE = null_mut();
            assert_eq!(
                ExtractIconResInfoW(null_mut(), ne2x_w.as_ptr(), 0, &mut sz2, &mut h2),
                ICON_RES_WIN2X
            );
            assert!(!h2.is_null());
            assert!(sz2 as usize >= 40);
            assert!(GlobalFree(h2).is_null());
            assert_eq!(
                ExtractIconResInfoW(null_mut(), ne2x_w.as_ptr(), 1, &mut sz2, &mut h2),
                0
            );

            // 5. Negative cases: PE32+ returns 0; junk, missing, null, overlapping outputs return 0.
            let pe64_w = to_wide_z(&format!(r"{prefix}\sample64.dll"));
            let junk_w = to_wide_z(&format!(r"{prefix}\junk.bin"));
            let miss_w = to_wide_z(&format!(r"{prefix}\missing.ico"));
            assert_eq!(ExtractIconResInfoW(null_mut(), pe64_w.as_ptr(), 0, &mut sz0, &mut h0), 0);
            assert_eq!(ExtractIconResInfoW(null_mut(), junk_w.as_ptr(), 0, &mut sz0, &mut h0), 0);
            assert_eq!(ExtractIconResInfoW(null_mut(), miss_w.as_ptr(), 0, &mut sz0, &mut h0), 0);
            assert_eq!(ExtractIconResInfoW(null_mut(), null(), 0, &mut sz0, &mut h0), 0);
            assert_eq!(ExtractIconResInfoA(null_mut(), null(), 0, &mut sz0, &mut h0), 0);
            assert_eq!(ExtractIconResInfoW(null_mut(), ico_w.as_ptr(), 0, null_mut(), &mut h0), 0);
            assert_eq!(ExtractIconResInfoW(null_mut(), ico_w.as_ptr(), 0, &mut sz0, null_mut()), 0);
            let overlap_sz = raw_out.as_mut_ptr().add(6).cast::<WORD>();
            assert_eq!(ExtractIconResInfoW(null_mut(), ico_w.as_ptr(), 0, overlap_sz, p_res), 0);
        }
    }

    #[test]
    fn internal_extract_icon_list_pe_ico_ne_and_builtin_shell() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (dir, _mount, prefix) = make_temp_mount();

        let pe64_bytes = make_pe64_icon_dll(&[
            (10, 32, 32, [0x11, 0x22, 0xEE, 0xFF]),
            (20, 32, 32, [0xEE, 0x22, 0x11, 0xFF]),
        ]);
        let ico_bytes = make_ico(&[(32, 32, [0x33, 0xAA, 0x44, 0xFF])]);
        let ne30_bytes = make_ne_icon_file(
            0x0300,
            &[
                (101, 32, 32, [0x00, 0xFF, 0x80, 0xFF]),
                (102, 32, 32, [0x80, 0xFF, 0x00, 0xFF]),
            ],
        );
        fs::write(dir.0.join("icons64.dll"), &pe64_bytes).unwrap();
        fs::write(dir.0.join("one.ico"), &ico_bytes).unwrap();
        fs::write(dir.0.join("legacy.icl"), &ne30_bytes).unwrap();
        fs::write(dir.0.join("empty.bin"), b"not icons").unwrap();

        unsafe {
            // 1. PE32+ DLL via InternalExtractIconListW (2 entries, IDs 10 and 20).
            let pe_w = to_wide_z(&format!(r"{prefix}\icons64.dll"));
            let mut untouched_n = 0x1357_2468i32;
            let h_pe = InternalExtractIconListW(null_mut(), pe_w.as_ptr(), &mut untouched_n);
            assert!(!h_pe.is_null());
            assert_eq!(untouched_n, 0x1357_2468i32);
            assert_eq!(GlobalSize(h_pe), 2 * std::mem::size_of::<IconListEntry>());
            let p_pe = GlobalLock(h_pe).cast::<IconListEntry>();
            assert!(!p_pe.is_null());
            let e0 = p_pe.add(0).read_unaligned();
            let e1 = p_pe.add(1).read_unaligned();
            assert_ne!(e0.h_icon, 0);
            assert_ne!(e1.h_icon, 0);
            assert_ne!(e0.h_icon, e1.h_icon);
            assert_eq!((e0.i_icon_id, e1.i_icon_id), (10, 20));
            verify_and_destroy_icon(e0.h_icon, Some((32, 32)));
            verify_and_destroy_icon(e1.h_icon, Some((32, 32)));
            GlobalUnlock(h_pe);
            assert!(GlobalFree(h_pe).is_null());

            // 2. PE32+ DLL via ANSI InternalExtractIconListA.
            let pe_a = CString::new(format!(r"{prefix}\icons64.dll")).unwrap();
            let h_pe_a = InternalExtractIconListA(null_mut(), pe_a.as_ptr().cast(), null_mut());
            assert!(!h_pe_a.is_null());
            assert_eq!(GlobalSize(h_pe_a), 2 * std::mem::size_of::<IconListEntry>());
            let p_pe_a = GlobalLock(h_pe_a).cast::<IconListEntry>();
            for i in 0..2 {
                verify_and_destroy_icon(p_pe_a.add(i).read_unaligned().h_icon, Some((32, 32)));
            }
            GlobalUnlock(h_pe_a);
            assert!(GlobalFree(h_pe_a).is_null());

            // 3. .ICO file -> 1 entry.
            let ico_w = to_wide_z(&format!(r"{prefix}\one.ico"));
            let h_ico = InternalExtractIconListW(null_mut(), ico_w.as_ptr(), null_mut());
            assert!(!h_ico.is_null());
            assert_eq!(GlobalSize(h_ico), std::mem::size_of::<IconListEntry>());
            let p_ico = GlobalLock(h_ico).cast::<IconListEntry>();
            verify_and_destroy_icon(p_ico.read_unaligned().h_icon, Some((32, 32)));
            GlobalUnlock(h_ico);
            assert!(GlobalFree(h_ico).is_null());

            // 4. 16-bit Win 3.0+ NE library -> 2 entries with IDs 101 and 102.
            let ne_w = to_wide_z(&format!(r"{prefix}\legacy.icl"));
            let h_ne = InternalExtractIconListW(null_mut(), ne_w.as_ptr(), null_mut());
            assert!(!h_ne.is_null());
            assert_eq!(GlobalSize(h_ne), 2 * std::mem::size_of::<IconListEntry>());
            let p_ne = GlobalLock(h_ne).cast::<IconListEntry>();
            let ne0 = p_ne.add(0).read_unaligned();
            let ne1 = p_ne.add(1).read_unaligned();
            assert_eq!((ne0.i_icon_id, ne1.i_icon_id), (101, 102));
            verify_and_destroy_icon(ne0.h_icon, Some((32, 32)));
            verify_and_destroy_icon(ne1.h_icon, Some((32, 32)));
            GlobalUnlock(h_ne);
            assert!(GlobalFree(h_ne).is_null());

            // 5. Built-in shell32.dll via unaligned UTF-16 path -> non-empty list of valid icons.
            let sh_w = to_wide_z("shell32.dll");
            let mut sh_unaligned = vec![0xBBu8; sh_w.len() * 2 + 1];
            for (i, &u) in sh_w.iter().enumerate() {
                sh_unaligned[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            let h_sh = InternalExtractIconListW(
                null_mut(),
                sh_unaligned.as_ptr().add(1).cast::<u16>(),
                null_mut(),
            );
            assert!(!h_sh.is_null());
            let count = GlobalSize(h_sh) / std::mem::size_of::<IconListEntry>();
            assert!(count >= 4);
            let p_sh = GlobalLock(h_sh).cast::<IconListEntry>();
            for i in 0..count {
                let entry = p_sh.add(i).read_unaligned();
                assert_ne!(entry.h_icon, 0);
                assert_eq!(DestroyIcon(entry.h_icon), TRUE);
            }
            GlobalUnlock(h_sh);
            assert!(GlobalFree(h_sh).is_null());

            // 6. Negative cases return NULL.
            let empty_w = to_wide_z(&format!(r"{prefix}\empty.bin"));
            let miss_w = to_wide_z(&format!(r"{prefix}\missing.dll"));
            assert!(InternalExtractIconListW(null_mut(), empty_w.as_ptr(), null_mut()).is_null());
            assert!(InternalExtractIconListW(null_mut(), miss_w.as_ptr(), null_mut()).is_null());
            assert!(InternalExtractIconListW(null_mut(), null(), null_mut()).is_null());
            assert!(InternalExtractIconListA(null_mut(), null(), null_mut()).is_null());
        }
    }

    #[test]
    fn sh_get_file_icon_paths_attributes_pidl_and_errors() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (dir, _mount, prefix) = make_temp_mount();
        fs::write(dir.0.join("notes.txt"), b"hello").unwrap();

        unsafe {
            let txt_w = to_wide_z(&format!(r"{prefix}\notes.txt"));
            let large = SHGetFileIcon(0, txt_w.as_ptr(), 0, 0);
            verify_and_destroy_icon(large, Some((32, 32)));

            let small = SHGetFileIcon(0, txt_w.as_ptr(), 0, SHGFI_SMALLICON);
            verify_and_destroy_icon(small, Some((16, 16)));

            // Virtual path with SHGFI_USEFILEATTRIBUTES + unaligned UTF-16 string.
            let virt_w = to_wide_z("virtual_item.txt");
            let mut virt_unaligned = vec![0xCCu8; virt_w.len() * 2 + 1];
            for (i, &u) in virt_w.iter().enumerate() {
                virt_unaligned[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            let virt_icon = SHGetFileIcon(
                0,
                virt_unaligned.as_ptr().add(1).cast::<u16>(),
                FILE_ATTRIBUTE_NORMAL,
                SHGFI_USEFILEATTRIBUTES,
            );
            verify_and_destroy_icon(virt_icon, Some((32, 32)));

            // Synthetic folder + SHGFI_SYSICONINDEX (must still return owned HICON cleanly).
            let dir_w = to_wide_z("virtual_folder");
            let folder_icon = SHGetFileIcon(
                0,
                dir_w.as_ptr(),
                FILE_ATTRIBUTE_DIRECTORY,
                SHGFI_USEFILEATTRIBUTES | SHGFI_SMALLICON | SHGFI_SYSICONINDEX,
            );
            verify_and_destroy_icon(folder_icon, Some((16, 16)));

            // PIDL mode via SHGFI_PIDL.
            let pidl = ILCreateFromPathW(txt_w.as_ptr());
            assert!(!pidl.is_null());
            let pidl_icon = SHGetFileIcon(0, pidl.cast(), 0, SHGFI_PIDL);
            verify_and_destroy_icon(pidl_icon, Some((32, 32)));
            ILFree(pidl);

            // Negative cases: NULL, missing file without SHGFI_USEFILEATTRIBUTES, SHGFI_EXETYPE.
            assert_eq!(SHGetFileIcon(0, null(), 0, 0), 0);
            let missing_w = to_wide_z(&format!(r"{prefix}\no_such_file.bin"));
            assert_eq!(SHGetFileIcon(0, missing_w.as_ptr(), 0, 0), 0);
            assert_eq!(
                SHGetFileIcon(
                    0,
                    virt_w.as_ptr(),
                    FILE_ATTRIBUTE_NORMAL,
                    SHGFI_USEFILEATTRIBUTES | SHGFI_EXETYPE,
                ),
                0
            );
        }
    }
}
