//! Universal Font ID (`UFI`), linked/remote font, and character width-table
//! `NtGdi*` syscalls:
//! - `NtGdiGetUFI`
//! - `NtGdiQueryFonts`
//! - `NtGdiGetUFIPathname`
//! - `NtGdiUnmapMemFont`
//! - `NtGdiSetLinkedUFIs`
//! - `NtGdiGetLinkedUFIs`
//! - `NtGdiForceUFIMapping`
//! - `NtGdiAnyLinkedFonts`
//! - `NtGdiAddRemoteFontToDC`
//! - `NtGdiAddRemoteMMInstanceToDC`
//! - `NtGdiRemoveMergeFont`
//! - `NtGdiGetWidthTable`
//!
//! Win64 signatures and struct layouts follow mingw-w64 `ntgdi.h`/`winddi.h`,
//! Microsoft MS-EMFSPOOL (`UNIVERSAL_FONT_ID`), and ReactOS `ntgdityp.h`
//! (`WIDTHDATA`). All font records are backed by real `gdi32::font_extensions`
//! SFNT/CoreText realizations and registrations.

use crate::misc::gdi32::{self, guest_buffer, RealizedFontInfo, TEXTMETRICW};
use crate::types::{err, BOOL, FALSE, TRUE};
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::ptr::null;
use std::sync::{Mutex, MutexGuard, OnceLock};

const OBJ_DC: u32 = 3;
const OBJ_MEMDC: u32 = 10;
const OBJ_ENHMETADC: u32 = 12;

const FL_UFI_PRIVATEFONT: u32 = 1;
const FL_UFI_DESIGNVECTOR_PFF: u32 = 2;
const FL_UFI_MEMORYFONT: u32 = 4;

const STAMP_DESIGNVECTOR: u32 = 0x0800_7664;
const MM_MAX_NUMAXES: usize = 16;
const MAX_LINKED_UFIS: usize = 64;
const MAX_REMOTE_FONT_BYTES: usize = 64 * 1024 * 1024;
const MAX_WIDTH_TABLE_CHARS: usize = 65_536;

const FM_INFO_TECH_TRUETYPE: u32 = 0x0000_0001;
const FM_INFO_CONSTANT_WIDTH: u32 = 0x0000_1000;
const TMPF_FIXED_PITCH: u8 = 0x01; // Bit 0 == 0 means fixed pitch in Win32 TEXTMETRIC.

/// MS-EMFSPOOL / `ntgdi.h` `_UNIVERSAL_FONT_ID` (8 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UniversalFontId {
    pub check_sum: u32,
    pub index: u32,
}
const _: () = assert!(std::mem::size_of::<UniversalFontId>() == 8);

/// ReactOS `win32ss/include/ntgdityp.h` `_WIDTHDATA` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WidthData {
    pub s_overhang: u16,
    pub s_height: u16,
    pub s_char_inc: u16,
    pub s_break: u16,
    pub j_first: u8,
    pub j_last: u8,
    pub j_break: u8,
    pub j_default: u8,
    pub s_dbcs_inc: u16,
    pub s_default_inc: u16,
}
const _: () = {
    assert!(std::mem::size_of::<WidthData>() == 16);
    assert!(std::mem::offset_of!(WidthData, j_first) == 8);
    assert!(std::mem::offset_of!(WidthData, s_dbcs_inc) == 12);
};

struct UfiRecord {
    path: String,
    bytes: Vec<u8>,
    face_index: u32,
    is_ttc: bool,
    is_memory: bool,
}

struct RemoteFontEntry {
    ufi: UniversalFontId,
    mem_handle: usize,
}

#[derive(Default)]
struct UfiState {
    registry: BTreeMap<UniversalFontId, UfiRecord>,
    linked: HashMap<usize, Vec<UniversalFontId>>,
    forced: HashMap<usize, UniversalFontId>,
    remote: HashMap<usize, Vec<RemoteFontEntry>>,
    mem_views: HashMap<usize, Box<[u8]>>,
    timestamp: i64,
}

fn state() -> MutexGuard<'static, UfiState> {
    static STATE: OnceLock<Mutex<UfiState>> = OnceLock::new();
    STATE.get_or_init(Default::default).lock().unwrap()
}

unsafe fn is_valid_dc(hdc: usize) -> bool {
    matches!(
        gdi32::GetObjectType(hdc),
        OBJ_DC | OBJ_MEMDC | OBJ_ENHMETADC
    )
}

/// Deterministic 32-bit SFNT checksum (TrueType big-endian u32 word sum,
/// mapped away from 0 so every valid font has a non-zero UFI checksum).
fn sfnt_checksum(bytes: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut chunks = bytes.chunks_exact(4);
    for c in &mut chunks {
        sum = sum.wrapping_add(u32::from_be_bytes([c[0], c[1], c[2], c[3]]));
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(tail));
    }
    if sum == 0 { 1 } else { sum }
}

fn now_filetime_ticks(prev: i64) -> i64 {
    let ticks = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_nanos() / 100) as i64 + 116_444_736_000_000_000)
        .unwrap_or(116_444_736_000_000_000);
    ticks.max(prev.saturating_add(1))
}

impl UfiState {
    fn register_info(&mut self, info: RealizedFontInfo) -> UniversalFontId {
        let ufi = UniversalFontId {
            check_sum: sfnt_checksum(&info.bytes),
            index: info.face_index,
        };
        let is_ttc = info.bytes.starts_with(b"ttcf");
        let is_new = !self.registry.contains_key(&ufi);
        self.registry.entry(ufi).or_insert_with(|| UfiRecord {
            path: info.path,
            bytes: info.bytes,
            face_index: info.face_index,
            is_ttc,
            is_memory: info.is_memory,
        });
        if is_new || self.timestamp == 0 {
            self.timestamp = now_filetime_ticks(self.timestamp);
        }
        ufi
    }

    unsafe fn prune_dead_dcs(&mut self) {
        self.linked.retain(|&hdc, list| !list.is_empty() && is_valid_dc(hdc));
        self.forced.retain(|&hdc, _| is_valid_dc(hdc));
        let dead: Vec<usize> = self
            .remote
            .keys()
            .copied()
            .filter(|&hdc| !is_valid_dc(hdc))
            .collect();
        for hdc in dead {
            if let Some(entries) = self.remote.remove(&hdc) {
                for entry in entries {
                    gdi32::RemoveFontMemResourceEx(entry.mem_handle);
                }
            }
        }
    }
}

/// `ntgdi.h` `NtGdiGetUFI(HDC, PUNIVERSAL_FONT_ID, DESIGNVECTOR*, ULONG*, ULONG*, FLONG*) -> BOOL`:
/// returns the deterministic Universal Font ID, optional `DESIGNVECTOR`, base
/// checksum, and `FL_UFI_*` flags for the real font realized on `hdc`.
pub unsafe extern "win64" fn NtGdiGetUFI(
    hdc: usize,
    pufi: *mut UniversalFontId,
    pdv: *mut u8,
    pcj_dv: *mut u32,
    pul_base_checksum: *mut u32,
    pfl: *mut u32,
) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !guest_buffer(pufi, 1, true)
        || (!pcj_dv.is_null() && !guest_buffer(pcj_dv, 1, true))
        || (!pul_base_checksum.is_null() && !guest_buffer(pul_base_checksum, 1, true))
        || (!pfl.is_null() && !guest_buffer(pfl, 1, true))
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(info) = gdi32::realize_font_info(hdc) else {
        return FALSE;
    };
    let axes = info.design.len().min(MM_MAX_NUMAXES);
    let dv_bytes = if axes > 0 { 8 + axes * 4 } else { 0 };
    if !pdv.is_null() && dv_bytes > 0 && !guest_buffer(pdv, dv_bytes, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut flags = 0u32;
    if info.is_private {
        flags |= FL_UFI_PRIVATEFONT;
    }
    if axes > 0 {
        flags |= FL_UFI_DESIGNVECTOR_PFF;
    }
    if info.is_memory {
        flags |= FL_UFI_MEMORYFONT;
    }
    let design = info.design.clone();
    let ufi = state().register_info(info);

    pufi.write_unaligned(ufi);
    if !pcj_dv.is_null() {
        pcj_dv.write_unaligned(dv_bytes as u32);
    }
    if !pdv.is_null() && axes > 0 {
        pdv.cast::<u32>().write_unaligned(STAMP_DESIGNVECTOR);
        pdv.add(4).cast::<u32>().write_unaligned(axes as u32);
        for (i, &val) in design.iter().take(axes).enumerate() {
            pdv.add(8 + i * 4).cast::<i32>().write_unaligned(val);
        }
    }
    if !pul_base_checksum.is_null() {
        pul_base_checksum.write_unaligned(ufi.check_sum);
    }
    if !pfl.is_null() {
        pfl.write_unaligned(flags);
    }
    TRUE
}

/// `ntgdi.h` `NtGdiQueryFonts(PUNIVERSAL_FONT_ID, ULONG, PLARGE_INTEGER) -> INT`:
/// enumerates known in-process realized and registered `UNIVERSAL_FONT_ID`
/// entries and writes the font-table timestamp when `pTimeStamp` is non-null.
pub unsafe extern "win64" fn NtGdiQueryFonts(
    pufi_font_list: *mut UniversalFontId,
    n_buffer_size: u32,
    p_time_stamp: *mut i64,
) -> i32 {
    if !p_time_stamp.is_null() && !guest_buffer(p_time_stamp, 1, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    if !pufi_font_list.is_null()
        && n_buffer_size > 0
        && !guest_buffer(pufi_font_list, n_buffer_size as usize, true)
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }

    // Pull in any registered in-process font resources outside the UFI lock.
    let registered = gdi32::registered_font_infos();
    let mut st = state();
    for info in registered {
        st.register_info(info);
    }
    if st.timestamp == 0 {
        st.timestamp = now_filetime_ticks(0);
    }
    if !p_time_stamp.is_null() {
        p_time_stamp.write_unaligned(st.timestamp);
    }
    let total = st.registry.len();
    if pufi_font_list.is_null() || n_buffer_size == 0 {
        return total.min(i32::MAX as usize) as i32;
    }
    let count = total.min(n_buffer_size as usize);
    for (i, &ufi) in st.registry.keys().take(count).enumerate() {
        pufi_font_list.add(i).write_unaligned(ufi);
    }
    count as i32
}

/// `ntgdi.h` `NtGdiGetUFIPathname(10 args) -> BOOL`: resolves a registered
/// `UNIVERSAL_FONT_ID` to its UTF-16 path, file count, memory-font/TTC flags,
/// and optional memory view (released via `NtGdiUnmapMemFont`).
pub unsafe extern "win64" fn NtGdiGetUFIPathname(
    pufi: *const UniversalFontId,
    pcwc: *mut u32,
    pwsz_pathname: *mut u16,
    pc_num_files: *mut u32,
    _fl: u32,
    pb_mem_font: *mut BOOL,
    pcj_view: *mut u32,
    pv_view: *mut c_void,
    pb_ttc: *mut BOOL,
    pi_ttc: *mut u32,
) -> BOOL {
    if !guest_buffer(pufi, 1, false)
        || (!pcwc.is_null() && !guest_buffer(pcwc, 1, true))
        || (!pc_num_files.is_null() && !guest_buffer(pc_num_files, 1, true))
        || (!pb_mem_font.is_null() && !guest_buffer(pb_mem_font, 1, true))
        || (!pcj_view.is_null() && !guest_buffer(pcj_view, 1, true))
        || (!pv_view.is_null() && !guest_buffer(pv_view.cast::<usize>(), 1, true))
        || (!pb_ttc.is_null() && !guest_buffer(pb_ttc, 1, true))
        || (!pi_ttc.is_null() && !guest_buffer(pi_ttc, 1, true))
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let key = pufi.read_unaligned();
    let mut st = state();
    let Some(rec) = st.registry.get(&key) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut wide: Vec<u16> = rec.path.encode_utf16().collect();
    wide.push(0);
    let required_cwc = wide.len() as u32;
    if !pwsz_pathname.is_null() {
        let cap = if !pcwc.is_null() {
            let v = pcwc.read_unaligned();
            if v == 0 { 260 } else { v }
        } else {
            260
        };
        if cap < required_cwc {
            if !pcwc.is_null() {
                pcwc.write_unaligned(required_cwc);
            }
            crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
            return FALSE;
        }
        if !guest_buffer(pwsz_pathname, required_cwc as usize, true) {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        for (i, &ch) in wide.iter().enumerate() {
            pwsz_pathname.add(i).write_unaligned(ch);
        }
    }
    if !pcwc.is_null() {
        pcwc.write_unaligned(required_cwc);
    }
    if !pc_num_files.is_null() {
        pc_num_files.write_unaligned(1);
    }
    if !pb_mem_font.is_null() {
        pb_mem_font.write_unaligned(BOOL::from(rec.is_memory));
    }
    if !pb_ttc.is_null() {
        pb_ttc.write_unaligned(BOOL::from(rec.is_ttc));
    }
    if !pi_ttc.is_null() {
        pi_ttc.write_unaligned(rec.face_index);
    }
    let view_len = rec.bytes.len() as u32;
    let is_memory = rec.is_memory;
    let view_bytes = if !pv_view.is_null() && is_memory {
        Some(rec.bytes.clone().into_boxed_slice())
    } else {
        None
    };
    if !pcj_view.is_null() {
        pcj_view.write_unaligned(if is_memory { view_len } else { 0 });
    }
    if !pv_view.is_null() {
        if let Some(buf) = view_bytes {
            let ptr = buf.as_ptr() as usize;
            st.mem_views.insert(ptr, buf);
            pv_view.cast::<usize>().write_unaligned(ptr);
        } else {
            pv_view.cast::<usize>().write_unaligned(0);
        }
    }
    TRUE
}

/// `ntgdi.h` `NtGdiUnmapMemFont(PVOID pvView) -> BOOL`: releases a memory font
/// view previously returned through `NtGdiGetUFIPathname`.
pub unsafe extern "win64" fn NtGdiUnmapMemFont(pv_view: *mut c_void) -> BOOL {
    if pv_view.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if state().mem_views.remove(&(pv_view as usize)).is_some() {
        TRUE
    } else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        FALSE
    }
}

/// `ntgdi.h` `NtGdiSetLinkedUFIs(HDC, PUNIVERSAL_FONT_ID, ULONG) -> BOOL`:
/// associates an array of linked `UNIVERSAL_FONT_ID` entries with `hdc` (or
/// clears the list when `u_num_ufis == 0`).
pub unsafe extern "win64" fn NtGdiSetLinkedUFIs(
    hdc: usize,
    pufi_links: *const UniversalFontId,
    u_num_ufis: u32,
) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let count = u_num_ufis as usize;
    if count > MAX_LINKED_UFIS {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if count > 0 && !guest_buffer(pufi_links, count, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        entries.push(pufi_links.add(i).read_unaligned());
    }
    let mut st = state();
    st.prune_dead_dcs();
    if entries.is_empty() {
        st.linked.remove(&hdc);
    } else {
        st.linked.insert(hdc, entries);
    }
    TRUE
}

/// `ntgdi.h` `NtGdiGetLinkedUFIs(HDC, PUNIVERSAL_FONT_ID, INT) -> INT`:
/// queries the count of linked UFIs on `hdc` (when `pufi_linked_ufis` is NULL
/// or `buffer_size == 0`) or copies up to `buffer_size` entries. Returns `-1`
/// on invalid DC, negative buffer size, or unwritable output buffer.
pub unsafe extern "win64" fn NtGdiGetLinkedUFIs(
    hdc: usize,
    pufi_linked_ufis: *mut UniversalFontId,
    buffer_size: i32,
) -> i32 {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return -1;
    }
    if buffer_size < 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    let st = state();
    let list = st.linked.get(&hdc).map(Vec::as_slice).unwrap_or(&[]);
    if pufi_linked_ufis.is_null() || buffer_size == 0 {
        return list.len() as i32;
    }
    let count = list.len().min(buffer_size as usize);
    if count > 0 && !guest_buffer(pufi_linked_ufis, count, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    for (i, &ufi) in list.iter().take(count).enumerate() {
        pufi_linked_ufis.add(i).write_unaligned(ufi);
    }
    count as i32
}

/// `ntgdi.h` `NtGdiForceUFIMapping(HDC, PUNIVERSAL_FONT_ID) -> BOOL`:
/// binds a known registered UFI as the forced mapping for `hdc` (or clears the
/// forced mapping when `pufi` is NULL).
pub unsafe extern "win64" fn NtGdiForceUFIMapping(
    hdc: usize,
    pufi: *const UniversalFontId,
) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if pufi.is_null() {
        state().forced.remove(&hdc);
        return TRUE;
    }
    if !guest_buffer(pufi, 1, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let target = pufi.read_unaligned();
    let mut st = state();
    if !st.registry.contains_key(&target) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    st.forced.insert(hdc, target);
    TRUE
}

/// `ntgdi.h` `NtGdiAnyLinkedFonts() -> BOOL`: returns `TRUE` iff any live DC
/// currently has linked UFIs configured via `NtGdiSetLinkedUFIs`.
pub unsafe extern "win64" fn NtGdiAnyLinkedFonts() -> BOOL {
    let mut st = state();
    st.prune_dead_dcs();
    BOOL::from(!st.linked.is_empty())
}

/// `ntgdi.h` `NtGdiAddRemoteFontToDC(HDC, PVOID, ULONG, PUNIVERSAL_FONT_ID) -> BOOL`:
/// validates and registers a real SFNT/TTC memory font via
/// `gdi32::AddFontMemResourceEx`, tracks it in the UFI registry, and associates
/// it with `hdc` for later cleanup via `NtGdiRemoveMergeFont`.
pub unsafe extern "win64" fn NtGdiAddRemoteFontToDC(
    hdc: usize,
    pv_buffer: *const u8,
    cj_buffer: u32,
    pufi: *const UniversalFontId,
) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let len = cj_buffer as usize;
    if len == 0 || len > MAX_REMOTE_FONT_BYTES || !guest_buffer(pv_buffer, len, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let caller_ufi = if !pufi.is_null() {
        if !guest_buffer(pufi, 1, false) {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        let u = pufi.read_unaligned();
        (u.check_sum != 0).then_some(u)
    } else {
        None
    };

    let bytes = std::slice::from_raw_parts(pv_buffer, len).to_vec();
    let mut num_fonts = 0u32;
    let mem_handle = gdi32::AddFontMemResourceEx(bytes.as_ptr(), cj_buffer, null(), &mut num_fonts);
    if mem_handle == 0 || num_fonts == 0 {
        return FALSE;
    }

    let ufi = caller_ufi.unwrap_or(UniversalFontId {
        check_sum: sfnt_checksum(&bytes),
        index: 0,
    });
    let is_ttc = bytes.starts_with(b"ttcf");
    let mut st = state();
    st.prune_dead_dcs();
    st.registry.entry(ufi).or_insert_with(|| UfiRecord {
        path: String::new(),
        bytes,
        face_index: ufi.index,
        is_ttc,
        is_memory: true,
    });
    st.timestamp = now_filetime_ticks(st.timestamp);
    st.remote
        .entry(hdc)
        .or_default()
        .push(RemoteFontEntry { ufi, mem_handle });
    TRUE
}

/// `ntgdi.h:357-362` `NtGdiAddRemoteMMInstanceToDC(HDC, DOWNLOADDESIGNVECTOR*, ULONG) -> BOOL`:
/// validates a `DOWNLOADDESIGNVECTOR` (`UNIVERSAL_FONT_ID ufiBase` +
/// `DESIGNVECTOR dv`) against a previously registered/realized base font UFI,
/// registers the Multiple-Master instance via `gdi32::AddFontMemResourceEx`,
/// and attaches it to `hdc` in the UFI registry.
pub unsafe extern "win64" fn NtGdiAddRemoteMMInstanceToDC(
    hdc: usize,
    pddv: *const u8,
    cj_ddv: u32,
) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    const MIN_DDV_BYTES: usize = 16; // 8-byte UNIVERSAL_FONT_ID + 8-byte DESIGNVECTOR header
    const MAX_DDV_BYTES: usize = 16 + MM_MAX_NUMAXES * 4;
    let len = cj_ddv as usize;
    if len < MIN_DDV_BYTES || len > MAX_DDV_BYTES || !guest_buffer(pddv, len, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ufi_base = pddv.cast::<UniversalFontId>().read_unaligned();
    let dv_reserved = pddv.add(8).cast::<u32>().read_unaligned();
    let dv_num_axes = pddv.add(12).cast::<u32>().read_unaligned() as usize;
    if dv_reserved != STAMP_DESIGNVECTOR
        || dv_num_axes > MM_MAX_NUMAXES
        || len < MIN_DDV_BYTES + dv_num_axes * 4
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut axes = Vec::with_capacity(dv_num_axes);
    for i in 0..dv_num_axes {
        axes.push(pddv.add(16 + i * 4).cast::<i32>().read_unaligned());
    }

    let base_record = {
        let st = state();
        st.registry
            .get(&ufi_base)
            .map(|r| (r.bytes.clone(), r.face_index, r.is_ttc))
    };
    let Some((bytes, face_index, is_ttc)) = base_record else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Ok(cj_bytes) = u32::try_from(bytes.len()) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let mut num_fonts = 0u32;
    let mem_handle = gdi32::AddFontMemResourceEx(bytes.as_ptr(), cj_bytes, null(), &mut num_fonts);
    if mem_handle == 0 || num_fonts == 0 {
        return FALSE;
    }

    let mut inst_cs = ufi_base
        .check_sum
        .wrapping_mul(0x0100_0193)
        ^ (0x4d4d_0001u32.wrapping_add(dv_num_axes as u32));
    for &axis in &axes {
        inst_cs = inst_cs.wrapping_mul(0x0100_0193) ^ (axis as u32);
    }
    if inst_cs == 0 || inst_cs == ufi_base.check_sum {
        inst_cs = inst_cs.wrapping_add(1).max(1);
    }
    let inst_ufi = UniversalFontId {
        check_sum: inst_cs,
        index: face_index,
    };

    let mut st = state();
    st.prune_dead_dcs();
    st.registry.entry(inst_ufi).or_insert_with(|| UfiRecord {
        path: String::new(),
        bytes,
        face_index,
        is_ttc,
        is_memory: true,
    });
    st.timestamp = now_filetime_ticks(st.timestamp);
    st.remote.entry(hdc).or_default().push(RemoteFontEntry {
        ufi: inst_ufi,
        mem_handle,
    });
    TRUE
}

/// `ntgdi.h` `NtGdiRemoveMergeFont(HDC, UNIVERSAL_FONT_ID*) -> BOOL`:
/// removes a remote font previously added to `hdc` by `NtGdiAddRemoteFontToDC`
/// and releases its `AddFontMemResourceEx` registration.
pub unsafe extern "win64" fn NtGdiRemoveMergeFont(
    hdc: usize,
    pufi: *const UniversalFontId,
) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !guest_buffer(pufi, 1, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let target = pufi.read_unaligned();
    let removed_handle = {
        let mut st = state();
        st.prune_dead_dcs();
        let Some(list) = st.remote.get_mut(&hdc) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let Some(pos) = list.iter().position(|e| e.ufi == target) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        let entry = list.remove(pos);
        if list.is_empty() {
            st.remote.remove(&hdc);
        }
        let still_referenced = st
            .remote
            .values()
            .any(|entries| entries.iter().any(|e| e.ufi == target));
        if !still_referenced && st.registry.get(&target).is_some_and(|r| r.is_memory) {
            st.registry.remove(&target);
            st.timestamp = now_filetime_ticks(st.timestamp);
        }
        entry.mem_handle
    };
    gdi32::RemoveFontMemResourceEx(removed_handle);
    TRUE
}

/// `ntgdi.h` `NtGdiGetWidthTable(HDC, ULONG, WCHAR*, ULONG, USHORT*, WIDTHDATA*, FLONG*) -> BOOL`:
/// fills per-character advance widths for `pwc[0..cwc]` via
/// `gdi32::GetCharWidth32W`, populates optional `WIDTHDATA` from the DC's real
/// `TEXTMETRICW`, and reports TrueType/fixed-pitch flags in `pflInfo`.
pub unsafe extern "win64" fn NtGdiGetWidthTable(
    hdc: usize,
    _c_special: u32,
    pwc: *const u16,
    cwc: u32,
    ps_width: *mut u16,
    pwd: *mut WidthData,
    pfl_info: *mut u32,
) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let count = cwc as usize;
    if count > MAX_WIDTH_TABLE_CHARS
        || (count > 0 && (!guest_buffer(pwc, count, false) || !guest_buffer(ps_width, count, true)))
        || (!pwd.is_null() && !guest_buffer(pwd, 1, true))
        || (!pfl_info.is_null() && !guest_buffer(pfl_info, 1, true))
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut tm = TEXTMETRICW::default();
    if gdi32::GetTextMetricsW(hdc, &mut tm) == FALSE {
        return FALSE;
    }
    let mut widths = Vec::with_capacity(count);
    for i in 0..count {
        let ch = u32::from(pwc.add(i).read_unaligned());
        let mut advance = 0i32;
        if gdi32::GetCharWidth32W(hdc, ch, ch, &mut advance) == FALSE {
            return FALSE;
        }
        widths.push(advance.clamp(0, i32::from(u16::MAX)) as u16);
    }
    for (i, w) in widths.into_iter().enumerate() {
        ps_width.add(i).write_unaligned(w);
    }
    if !pwd.is_null() {
        let mut break_w = tm.tmAveCharWidth;
        let mut default_w = tm.tmAveCharWidth;
        let _ = gdi32::GetCharWidth32W(
            hdc,
            u32::from(tm.tmBreakChar),
            u32::from(tm.tmBreakChar),
            &mut break_w,
        );
        let _ = gdi32::GetCharWidth32W(
            hdc,
            u32::from(tm.tmDefaultChar),
            u32::from(tm.tmDefaultChar),
            &mut default_w,
        );
        let fixed = (tm.tmPitchAndFamily & TMPF_FIXED_PITCH) == 0;
        let char_inc = if fixed {
            tm.tmAveCharWidth.clamp(0, i32::from(u16::MAX)) as u16
        } else {
            0
        };
        pwd.write_unaligned(WidthData {
            s_overhang: tm.tmOverhang.clamp(0, i32::from(u16::MAX)) as u16,
            s_height: tm.tmHeight.clamp(0, i32::from(u16::MAX)) as u16,
            s_char_inc: char_inc,
            s_break: break_w.clamp(0, i32::from(u16::MAX)) as u16,
            j_first: tm.tmFirstChar.min(0xff) as u8,
            j_last: tm.tmLastChar.min(0xff) as u8,
            j_break: tm.tmBreakChar.min(0xff) as u8,
            j_default: tm.tmDefaultChar.min(0xff) as u8,
            s_dbcs_inc: 0,
            s_default_inc: default_w.clamp(0, i32::from(u16::MAX)) as u16,
        });
    }
    if !pfl_info.is_null() {
        let mut flags = FM_INFO_TECH_TRUETYPE;
        if (tm.tmPitchAndFamily & TMPF_FIXED_PITCH) == 0 {
            flags |= FM_INFO_CONSTANT_WIDTH;
        }
        pfl_info.write_unaligned(flags);
    }
    TRUE
}
