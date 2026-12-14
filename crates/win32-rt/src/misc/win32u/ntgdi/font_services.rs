//! Additional verified `NtGdi*` font, EUDC, embedded-UFI, string-bitmap,
//! monitor-ID, and per-thread UMPD syscalls (`ntgdi.h`, `gre.h`, `phnt`):
//! - `NtGdiGetStringBitmapW`
//! - `NtGdiSetFontEnumeration`
//! - `NtGdiGetPublicFontTableChangeCookie`
//! - `NtGdiAddInitialFonts`
//! - `NtGdiEnableEudc`
//! - `NtGdiEudcLoadUnloadLink`
//! - `NtGdiGetEudcTimeStampEx`
//! - `NtGdiQueryFontAssocInfo`
//! - `NtGdiGetEmbUFI`
//! - `NtGdiAddEmbFontToDC`
//! - `NtGdiGetEmbedFonts`
//! - `NtGdiChangeGhostFont`
//! - `NtGdiGetMonitorID`
//! - `NtGdiSetPUMPDOBJ`

use crate::macos::display;
use crate::misc::gdi32::{self, guest_buffer, GdiRect, SIZE};
use crate::misc::win32u::{NtGdiAddRemoteFontToDC, NtGdiGetUFI, UniversalFontId};
use crate::types::{err, BOOL, FALSE, LPCWSTR, TRUE};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

const OBJ_DC: u32 = 3;
const OBJ_FONT: u32 = 6;
const OBJ_MEMDC: u32 = 10;
const OBJ_ENHMETADC: u32 = 12;

const FR_PRIVATE: u32 = 0x10;
const ETO_OPAQUE: u32 = 0x0002;
const OPAQUE: i32 = 2;
const DIB_RGB_COLORS: u32 = 0;

const EUDC_LINK_TYPE_MAX: i32 = 2; // 0 = EUDC_LINK, 1 = SYSTEM_LINK, 2 = FACE_LINK
const MAX_STRING_BITMAP_CHARS: u32 = 1024;
const MAX_STRING_BITMAP_DIM: u32 = 4096;
const MAX_EUDC_LINKS: usize = 512;
const MAX_EMBEDDED_FONTS: usize = 512;

// Font association flags returned by NtGdiQueryFontAssocInfo.
const FONTASSOC_ANSI: u32 = 0x0001;
const FONTASSOC_OEM: u32 = 0x0002;
const FONTASSOC_SYMBOL: u32 = 0x0004;
const FONTASSOC_DEFAULT: u32 = 0x0010;

const ANSI_CHARSET: u8 = 0;
const SYMBOL_CHARSET: u8 = 2;
const OEM_CHARSET: u8 = 255;

unsafe fn is_valid_dc(hdc: usize) -> bool {
    matches!(
        gdi32::GetObjectType(hdc),
        OBJ_DC | OBJ_MEMDC | OBJ_ENHMETADC
    )
}

unsafe fn read_counted_wide(ptr: *const u16, cwc: u32) -> Option<String> {
    if cwc == 0 || cwc > 32_768 || !guest_buffer(ptr, cwc as usize, false) {
        return None;
    }
    let mut units = Vec::with_capacity(cwc as usize);
    for i in 0..cwc as usize {
        let ch = ptr.add(i).read_unaligned();
        if ch == 0 {
            break;
        }
        units.push(ch);
    }
    if units.is_empty() {
        return None;
    }
    String::from_utf16(&units).ok()
}

// ---------------------------------------------------------------------------
// NtGdiGetStringBitmapW (`ntgdi.h:348`, `gre.h` `STRINGBITMAP`)
// ---------------------------------------------------------------------------

/// `gre.h` `STRINGBITMAP` header (8 bytes followed by `ajBits[]`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StringBitmapHeader {
    pub ui_width: u32,
    pub ui_height: u32,
}
const _: () = assert!(std::mem::size_of::<StringBitmapHeader>() == 8);

/// `ntgdi.h:348` `NtGdiGetStringBitmapW(HDC, LPWSTR, UINT, BYTE*, UINT) -> UINT`:
/// measures and rasterizes `pwsz[0..cwc]` with `hdc`'s currently selected font
/// into a `STRINGBITMAP` (`uiWidth`, `uiHeight`, 1bpp MSB-first byte-aligned
/// `ajBits[]`). Passing `lp_sb == NULL` or `cj == 0` queries the required byte
/// size.
pub unsafe extern "win64" fn NtGdiGetStringBitmapW(
    hdc: usize,
    pwsz: *const u16,
    cwc: u32,
    lp_sb: *mut u8,
    cj: u32,
) -> u32 {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    if cwc == 0 || cwc > MAX_STRING_BITMAP_CHARS || !guest_buffer(pwsz, cwc as usize, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut text = Vec::with_capacity(cwc as usize);
    for i in 0..cwc as usize {
        text.push(pwsz.add(i).read_unaligned());
    }

    let mut ext = SIZE { cx: 0, cy: 0 };
    if gdi32::GetTextExtentPoint32W(hdc, text.as_ptr(), cwc as i32, &mut ext) == FALSE {
        return 0;
    }
    let width = (ext.cx.max(1) as u32).min(MAX_STRING_BITMAP_DIM);
    let height = (ext.cy.max(1) as u32).min(MAX_STRING_BITMAP_DIM);
    let stride = (width as usize).div_ceil(8);
    let Some(bits_bytes) = stride.checked_mul(height as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let Some(total_bytes) = std::mem::size_of::<StringBitmapHeader>()
        .checked_add(bits_bytes)
        .and_then(|n| u32::try_from(n).ok())
    else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };

    if lp_sb.is_null() || cj == 0 {
        return total_bytes;
    }
    if cj < total_bytes {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if !guest_buffer(lp_sb, total_bytes as usize, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }

    // Rasterize the string into an offscreen 32-bpp top-down DIB using the DC's
    // selected font, then threshold to a 1-bpp MSB-first byte-aligned bitmap.
    let mem_dc = gdi32::CreateCompatibleDC(hdc);
    if mem_dc == 0 {
        return 0;
    }
    let mut bmi = [0u8; 40];
    bmi[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
    bmi[4..8].copy_from_slice(&(width as i32).to_le_bytes()); // biWidth
    bmi[8..12].copy_from_slice(&(-(height as i32)).to_le_bytes()); // top-down biHeight
    bmi[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    bmi[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount
    let mut bits_ptr: *mut c_void = null_mut();
    let dib = gdi32::CreateDIBSection(
        mem_dc,
        bmi.as_ptr(),
        DIB_RGB_COLORS,
        &mut bits_ptr,
        null_mut(),
        0,
    );
    if dib == 0 || bits_ptr.is_null() {
        if dib != 0 {
            gdi32::DeleteObject(dib);
        }
        gdi32::DeleteDC(mem_dc);
        return 0;
    }

    let old_bm = gdi32::SelectObject(mem_dc, dib);
    let src_font = gdi32::GetCurrentObject(hdc, OBJ_FONT);
    let old_font = if src_font != 0 {
        gdi32::SelectObject(mem_dc, src_font)
    } else {
        0
    };
    gdi32::SetBkMode(mem_dc, OPAQUE);
    gdi32::SetBkColor(mem_dc, 0x0000_0000);
    gdi32::SetTextColor(mem_dc, 0x00FF_FFFF);
    let rect = GdiRect {
        left: 0,
        top: 0,
        right: width as i32,
        bottom: height as i32,
    };
    let drawn = gdi32::ExtTextOutW(
        mem_dc,
        0,
        0,
        ETO_OPAQUE,
        &rect,
        text.as_ptr(),
        cwc,
        null(),
    );

    let mut packed = vec![0u8; bits_bytes];
    if drawn != FALSE {
        let pixels = bits_ptr.cast::<u32>();
        let w = width as usize;
        let h = height as usize;
        for y in 0..h {
            let row_off = y * w;
            let dst_row = y * stride;
            for x in 0..w {
                let px = pixels.add(row_off + x).read_unaligned();
                let r = (px >> 16) & 0xff;
                let g = (px >> 8) & 0xff;
                let b = px & 0xff;
                if r.max(g).max(b) >= 64 {
                    packed[dst_row + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
    }

    if old_font != 0 {
        gdi32::SelectObject(mem_dc, old_font);
    }
    if old_bm != 0 {
        gdi32::SelectObject(mem_dc, old_bm);
    }
    gdi32::DeleteObject(dib);
    gdi32::DeleteDC(mem_dc);

    if drawn == FALSE {
        return 0;
    }
    lp_sb
        .cast::<StringBitmapHeader>()
        .write_unaligned(StringBitmapHeader {
            ui_width: width,
            ui_height: height,
        });
    std::ptr::copy_nonoverlapping(
        packed.as_ptr(),
        lp_sb.add(std::mem::size_of::<StringBitmapHeader>()),
        packed.len(),
    );
    total_bytes
}

// ---------------------------------------------------------------------------
// Font Enumeration Filter, Change Cookie, and Initial Fonts
// ---------------------------------------------------------------------------

/// `ntgdi.h:333` `NtGdiSetFontEnumeration(ULONG ulType) -> ULONG`: updates the
/// process font-enumeration filter (`0` = all, `1` = `FE_FILTER_TRUETYPE`)
/// honored by `gdi32::EnumFontFamilies*`, returning the previous filter or
/// `GDI_ERROR` on unsupported flag bits.
pub unsafe extern "win64" fn NtGdiSetFontEnumeration(ul_type: u32) -> u32 {
    gdi32::set_font_enumeration(ul_type)
}

/// Shadow-SSDT 0-argument `NtGdiGetPublicFontTableChangeCookie() -> ULONG64`:
/// returns the monotonic process font-table generation cookie incremented on
/// every `AddFontResource*` / `RemoveFontResource*` / `AddFontMemResourceEx` /
/// `RemoveFontMemResourceEx` mutation.
pub unsafe extern "win64" fn NtGdiGetPublicFontTableChangeCookie() -> u64 {
    gdi32::public_font_table_change_cookie()
}

/// Shadow-SSDT 0-argument `NtGdiAddInitialFonts() -> BOOL`: initializes the
/// process GDI font catalog and verifies baseline system fonts are available.
pub unsafe extern "win64" fn NtGdiAddInitialFonts() -> BOOL {
    BOOL::from(gdi32::add_initial_fonts())
}

// ---------------------------------------------------------------------------
// EUDC & Font Association (`ntgdi.h:346-350`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct EudcLink {
    base_face_lower: String,
    path: String,
    path_lower: String,
    priority: i32,
    link_type: i32,
}

struct EudcRegistry {
    links: Vec<EudcLink>,
    system_timestamp: u32,
    face_timestamps: HashMap<String, u32>,
}

impl Default for EudcRegistry {
    fn default() -> Self {
        Self {
            links: Vec::new(),
            system_timestamp: 1,
            face_timestamps: HashMap::new(),
        }
    }
}

fn eudc_registry() -> MutexGuard<'static, EudcRegistry> {
    static REG: OnceLock<Mutex<EudcRegistry>> = OnceLock::new();
    REG.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// `ntgdi.h:346` `NtGdiEnableEudc(BOOL) -> BOOL`: toggles process EUDC
/// enablement shared with `gdi32::EnableEUDC` and `NtGdiQueryFontAssocInfo`.
pub unsafe extern "win64" fn NtGdiEnableEudc(enable: BOOL) -> BOOL {
    let _ = gdi32::set_eudc_enabled(enable != FALSE);
    TRUE
}

/// `ntgdi.h:347` `NtGdiEudcLoadUnloadLink(...) -> BOOL`: loads or unloads a
/// real SFNT `.ttf`/`.ttc`/`.tte` EUDC font link backed by
/// `gdi32::{Add,Remove}FontResourceExW(..., FR_PRIVATE)`, advancing the
/// monotonic EUDC system and per-face timestamps.
pub unsafe extern "win64" fn NtGdiEudcLoadUnloadLink(
    p_base_face_name: LPCWSTR,
    cwc_base_face_name: u32,
    p_eudc_font_path: LPCWSTR,
    cwc_eudc_font_path: u32,
    i_priority: i32,
    i_font_link_type: i32,
    b_load_link: BOOL,
) -> BOOL {
    if !(0..=EUDC_LINK_TYPE_MAX).contains(&i_font_link_type) || i_priority < 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(font_path) = read_counted_wide(p_eudc_font_path, cwc_eudc_font_path) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let base_face = if cwc_base_face_name == 0 {
        if i_font_link_type == 2 {
            // FACE_LINK requires a non-empty base face name.
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        String::new()
    } else {
        let Some(name) = read_counted_wide(p_base_face_name, cwc_base_face_name) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        name
    };
    let base_lower = base_face.to_ascii_lowercase();
    let path_lower = font_path.to_ascii_lowercase();
    let mut path_z: Vec<u16> = font_path.encode_utf16().collect();
    path_z.push(0);

    if b_load_link != FALSE {
        {
            let reg = eudc_registry();
            if reg.links.len() >= MAX_EUDC_LINKS {
                crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
                return FALSE;
            }
            if reg.links.iter().any(|l| {
                l.base_face_lower == base_lower
                    && l.path_lower == path_lower
                    && l.link_type == i_font_link_type
            }) {
                // Already linked with identical parameters.
                return TRUE;
            }
        }
        // Perform font loading outside the EUDC registry lock.
        if gdi32::AddFontResourceExW(path_z.as_ptr(), FR_PRIVATE, null()) <= 0 {
            return FALSE;
        }
        let mut reg = eudc_registry();
        if reg.links.len() >= MAX_EUDC_LINKS {
            drop(reg);
            let _ = gdi32::RemoveFontResourceExW(path_z.as_ptr(), FR_PRIVATE, null());
            crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
        reg.links.push(EudcLink {
            base_face_lower: base_lower.clone(),
            path: font_path,
            path_lower,
            priority: i_priority,
            link_type: i_font_link_type,
        });
        reg.links.sort_by_key(|l| l.priority);
        reg.system_timestamp = reg.system_timestamp.wrapping_add(1).max(1);
        let ts = reg.system_timestamp;
        if !base_lower.is_empty() {
            reg.face_timestamps.insert(base_lower, ts);
        }
        TRUE
    } else {
        let removed_path = {
            let mut reg = eudc_registry();
            let pos = reg.links.iter().position(|l| {
                l.base_face_lower == base_lower
                    && l.path_lower == path_lower
                    && l.link_type == i_font_link_type
            });
            let Some(idx) = pos else {
                crate::teb::set_last_error(err::ERROR_FILE_NOT_FOUND);
                return FALSE;
            };
            let removed = reg.links.remove(idx);
            reg.system_timestamp = reg.system_timestamp.wrapping_add(1).max(1);
            let ts = reg.system_timestamp;
            if !base_lower.is_empty() {
                reg.face_timestamps.insert(base_lower, ts);
            }
            removed.path
        };
        let mut rem_z: Vec<u16> = removed_path.encode_utf16().collect();
        rem_z.push(0);
        let _ = gdi32::RemoveFontResourceExW(rem_z.as_ptr(), FR_PRIVATE, null());
        TRUE
    }
}

/// `ntgdi.h:349` `NtGdiGetEudcTimeStampEx(LPWSTR, ULONG, BOOL) -> ULONG`:
/// returns the monotonic system or face-specific EUDC timestamp reflecting
/// `NtGdiEudcLoadUnloadLink` mutations.
pub unsafe extern "win64" fn NtGdiGetEudcTimeStampEx(
    lp_base_face_name: *const u16,
    cwc_base_face_name: u32,
    b_system_time_stamp: BOOL,
) -> u32 {
    if b_system_time_stamp != FALSE {
        return eudc_registry().system_timestamp;
    }
    if cwc_base_face_name == 0 || lp_base_face_name.is_null() {
        return eudc_registry().system_timestamp;
    }
    let Some(face) = read_counted_wide(lp_base_face_name, cwc_base_face_name) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let lower = face.to_ascii_lowercase();
    let reg = eudc_registry();
    reg.face_timestamps
        .get(&lower)
        .copied()
        .unwrap_or(reg.system_timestamp)
}

/// `ntgdi.h:350` `NtGdiQueryFontAssocInfo(HDC) -> ULONG`: returns active font
/// association flags for `hdc`'s selected font when EUDC is enabled, reflecting
/// both charset association bits and registered EUDC font links.
pub unsafe extern "win64" fn NtGdiQueryFontAssocInfo(hdc: usize) -> u32 {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    if !gdi32::eudc_enabled() {
        return 0;
    }
    let Some((face, charset)) = gdi32::selected_font_face_and_charset(hdc) else {
        return 0;
    };
    let lower = face.to_ascii_lowercase();
    let has_link = {
        let reg = eudc_registry();
        reg.links
            .iter()
            .any(|l| l.base_face_lower.is_empty() || l.base_face_lower == lower)
    };
    let mut flags = match charset {
        ANSI_CHARSET => FONTASSOC_ANSI,
        OEM_CHARSET => FONTASSOC_OEM,
        SYMBOL_CHARSET => FONTASSOC_SYMBOL,
        _ => FONTASSOC_DEFAULT,
    };
    if has_link {
        flags |= FONTASSOC_DEFAULT;
    }
    flags
}

// ---------------------------------------------------------------------------
// Embedded UFI & Ghost Font Lifecycle (`ntgdi.h:40-43`)
// ---------------------------------------------------------------------------

struct EmbeddedFontRecord {
    ufi: UniversalFontId,
    bytes: Vec<u8>,
    ghost_refs: u32,
    ghost_mem_handle: usize,
}

#[derive(Default)]
struct EmbeddedFontState {
    records: HashMap<usize, EmbeddedFontRecord>,
    dc_attachments: HashMap<usize, HashSet<usize>>,
}

static NEXT_EMB_FONT_ID: AtomicUsize = AtomicUsize::new(0x00e0_0004);

fn emb_state() -> MutexGuard<'static, EmbeddedFontState> {
    static STATE: OnceLock<Mutex<EmbeddedFontState>> = OnceLock::new();
    STATE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

impl EmbeddedFontState {
    unsafe fn prune_dead_dcs(&mut self) {
        self.dc_attachments.retain(|&hdc, _| is_valid_dc(hdc));
    }
}

/// `ntgdi.h:40` `NtGdiGetEmbUFI(HDC, PUNIVERSAL_FONT_ID, DESIGNVECTOR*, ULONG*,
/// ULONG*, FLONG*, KERNEL_PVOID*) -> BOOL`: retrieves the realized font's
/// `UNIVERSAL_FONT_ID` via `NtGdiGetUFI` and issues a tracked opaque
/// `embFontID` cookie usable with `NtGdiAddEmbFontToDC` and
/// `NtGdiChangeGhostFont`.
pub unsafe extern "win64" fn NtGdiGetEmbUFI(
    hdc: usize,
    pufi: *mut UniversalFontId,
    pdv: *mut u8,
    pcj_dv: *mut u32,
    pul_base_checksum: *mut u32,
    pfl: *mut u32,
    emb_font_id: *mut usize,
) -> BOOL {
    if !emb_font_id.is_null() && !guest_buffer(emb_font_id, 1, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if NtGdiGetUFI(hdc, pufi, pdv, pcj_dv, pul_base_checksum, pfl) == FALSE {
        return FALSE;
    }
    let ufi = pufi.read_unaligned();
    let Some(info) = gdi32::realize_font_info(hdc) else {
        return FALSE;
    };
    let mut st = emb_state();
    st.prune_dead_dcs();
    let existing = st
        .records
        .iter()
        .find(|(_, r)| r.ufi == ufi)
        .map(|(&id, _)| id);
    let id = if let Some(id) = existing {
        id
    } else {
        if st.records.len() >= MAX_EMBEDDED_FONTS {
            crate::teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            return FALSE;
        }
        let id = NEXT_EMB_FONT_ID.fetch_add(4, Ordering::Relaxed);
        st.records.insert(
            id,
            EmbeddedFontRecord {
                ufi,
                bytes: info.bytes,
                ghost_refs: 0,
                ghost_mem_handle: 0,
            },
        );
        id
    };
    drop(st);
    if !emb_font_id.is_null() {
        emb_font_id.write_unaligned(id);
    }
    TRUE
}

/// `ntgdi.h:43` `NtGdiAddEmbFontToDC(HDC, VOID**) -> BOOL`: attaches an
/// embedded font identified by `*p_font_id` (obtained from `NtGdiGetEmbUFI`)
/// to `hdc` via `NtGdiAddRemoteFontToDC` and increments the live embedded-font
/// count queried by `NtGdiGetEmbedFonts`.
pub unsafe extern "win64" fn NtGdiAddEmbFontToDC(hdc: usize, p_font_id: *const usize) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !guest_buffer(p_font_id, 1, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let font_id = p_font_id.read_unaligned();
    if font_id == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let snapshot = {
        let mut st = emb_state();
        st.prune_dead_dcs();
        if st
            .dc_attachments
            .get(&hdc)
            .is_some_and(|set| set.contains(&font_id))
        {
            return TRUE;
        }
        st.records
            .get(&font_id)
            .map(|r| (r.ufi, r.bytes.clone()))
    };
    let Some((ufi, bytes)) = snapshot else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Ok(cj) = u32::try_from(bytes.len()) else {
        return FALSE;
    };
    // Attach outside the embedded-font lock to avoid lock nesting with UFI/GDI.
    if NtGdiAddRemoteFontToDC(hdc, bytes.as_ptr(), cj, &ufi) == FALSE {
        return FALSE;
    }
    emb_state()
        .dc_attachments
        .entry(hdc)
        .or_default()
        .insert(font_id);
    TRUE
}

/// `ntgdi.h:41` `NtGdiGetEmbedFonts() -> ULONG`: returns the count of active
/// embedded fonts attached to live DCs plus currently loaded ghost fonts.
pub unsafe extern "win64" fn NtGdiGetEmbedFonts() -> u32 {
    let mut st = emb_state();
    st.prune_dead_dcs();
    let attached: usize = st.dc_attachments.values().map(HashSet::len).sum();
    let ghosts: usize = st
        .records
        .values()
        .filter(|r| r.ghost_refs > 0)
        .count();
    attached.saturating_add(ghosts).min(u32::MAX as usize) as u32
}

/// `ntgdi.h:42` `NtGdiChangeGhostFont(KERNEL_PVOID*, BOOL) -> BOOL`: loads or
/// unloads a ghost font reference identified by `*p_font_id` (obtained from
/// `NtGdiGetEmbUFI`), registering/removing its in-memory font resource and
/// updating the live count reported by `NtGdiGetEmbedFonts`.
pub unsafe extern "win64" fn NtGdiChangeGhostFont(p_font_id: *const usize, b_load: BOOL) -> BOOL {
    if !guest_buffer(p_font_id, 1, false) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let font_id = p_font_id.read_unaligned();
    if font_id == 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if b_load != FALSE {
        let maybe_bytes = {
            let mut st = emb_state();
            let Some(rec) = st.records.get_mut(&font_id) else {
                crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
                return FALSE;
            };
            if rec.ghost_refs > 0 {
                rec.ghost_refs = rec.ghost_refs.saturating_add(1);
                return TRUE;
            }
            rec.bytes.clone()
        };
        let Ok(cj) = u32::try_from(maybe_bytes.len()) else {
            return FALSE;
        };
        let mut count = 0u32;
        let mem = gdi32::AddFontMemResourceEx(maybe_bytes.as_ptr(), cj, null(), &mut count);
        if mem == 0 || count == 0 {
            return FALSE;
        }
        let mut st = emb_state();
        if let Some(rec) = st.records.get_mut(&font_id) {
            if rec.ghost_refs == 0 {
                rec.ghost_refs = 1;
                rec.ghost_mem_handle = mem;
                return TRUE;
            }
            rec.ghost_refs = rec.ghost_refs.saturating_add(1);
        }
        drop(st);
        let _ = gdi32::RemoveFontMemResourceEx(mem);
        TRUE
    } else {
        let to_remove = {
            let mut st = emb_state();
            let Some(rec) = st.records.get_mut(&font_id) else {
                crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
                return FALSE;
            };
            if rec.ghost_refs == 0 {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            rec.ghost_refs -= 1;
            if rec.ghost_refs == 0 {
                let h = rec.ghost_mem_handle;
                rec.ghost_mem_handle = 0;
                Some(h)
            } else {
                None
            }
        };
        if let Some(mem) = to_remove.filter(|&h| h != 0) {
            let _ = gdi32::RemoveFontMemResourceEx(mem);
        }
        TRUE
    }
}

// ---------------------------------------------------------------------------
// Monitor Hardware ID (`ntgdi.h:28`) & Per-Thread UMPD (`ntgdi.h:431`)
// ---------------------------------------------------------------------------

/// `ntgdi.h:28` `NtGdiGetMonitorID(HDC, DWORD dwSize, LPWSTR pszMonitorID) -> BOOL`:
/// writes a NUL-terminated UTF-16LE PnP-style monitor hardware ID derived from
/// the host display table into `psz_monitor_id` (`dw_size` is in bytes per SAL
/// `_Out_writes_bytes_(dwSize)`).
pub unsafe extern "win64" fn NtGdiGetMonitorID(
    hdc: usize,
    dw_size: u32,
    psz_monitor_id: *mut u16,
) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if dw_size < 2 || !guest_buffer(psz_monitor_id.cast::<u8>(), dw_size as usize, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let monitors = display::monitors();
    let (idx, mon_id) = monitors
        .iter()
        .enumerate()
        .find(|(_, m)| m.primary)
        .or_else(|| monitors.first().map(|m| (0, m)))
        .map(|(i, m)| (i + 1, m.id))
        .unwrap_or((1, 0));
    let id_str = format!("MONITOR\\APPL{:04X}\\DISPLAY{}", mon_id & 0xFFFF, idx);
    let mut wide: Vec<u16> = id_str.encode_utf16().collect();
    wide.push(0);
    let needed_bytes = wide.len() * 2;
    if (dw_size as usize) < needed_bytes {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    for (i, &unit) in wide.iter().enumerate() {
        psz_monitor_id.add(i).write_unaligned(unit);
    }
    TRUE
}

fn thread_umpds() -> MutexGuard<'static, HashMap<u32, usize>> {
    static ALL: OnceLock<Mutex<HashMap<u32, usize>>> = OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// `ntgdi.h:431` `NtGdiSetPUMPDOBJ(HUMPD, BOOL bStoreID, HUMPD*, BOOL*) -> BOOL`:
/// stores/swaps or queries the calling thread's User-Mode Printer Driver object
/// (`HUMPD`) handle and reports `FALSE` in `*pb_wow64` for native Win64 callers.
pub unsafe extern "win64" fn NtGdiSetPUMPDOBJ(
    humpd: usize,
    b_store_id: BOOL,
    phumpd: *mut usize,
    pb_wow64: *mut BOOL,
) -> BOOL {
    if (!phumpd.is_null() && !guest_buffer(phumpd, 1, true))
        || (!pb_wow64.is_null() && !guest_buffer(pb_wow64, 1, true))
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let tid = crate::teb::thread_id();
    let prev = {
        let mut map = thread_umpds();
        if b_store_id != FALSE {
            if humpd == 0 {
                map.remove(&tid).unwrap_or(0)
            } else {
                map.insert(tid, humpd).unwrap_or(0)
            }
        } else {
            map.get(&tid).copied().unwrap_or(0)
        }
    };
    if !phumpd.is_null() {
        phumpd.write_unaligned(prev);
    }
    if !pb_wow64.is_null() {
        pb_wow64.write_unaligned(FALSE);
    }
    TRUE
}
