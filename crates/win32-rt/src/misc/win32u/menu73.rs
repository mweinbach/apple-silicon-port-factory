//! Verified guest-local Win64 cursor/icon data syscall for `win32u.dll`
//! (`win32u::menu73`).
//!
//! # Implemented export (1 `win32u.dll` syscall)
//! - `win32u!NtUserSetCursorIconDataEx(hcur: usize, module: *const UnicodeString, res_name: *const UnicodeString, cur_data: *const u8, dpi: u32) -> BOOL`:
//!   validates an empty reserved guest `HCURSOR`/`HICON` (`CURSORF_RESERVED`
//!   via `icons::icon_step(hcur, 0).is_none()`), probes and decodes Win64
//!   `UNICODE_STRING` module/resource identifiers and the 136-byte (`0x88`)
//!   `CURSORDATA` structure with unaligned guest I/O, enforces the Win11
//!   `CURSORF_flags` mask (`0xffff_efb0` -> `ERROR_INVALID_FLAGS`), bitmap
//!   dimension invariants, and `CURSORF_ACON` animated-cursor packed array
//!   layout (`[HCURSOR; cpcur]`, `[u32; cicur]` jiffy rates, `[u32; cicur]`
//!   step indices, and `CURSORF_ACONFRAME` frame validation), and commits the
//!   resulting static or animated cursor/icon into live `win32u::icons` and
//!   `user32::cursor` state.
//!
//! # Primary factual ABI evidence (static read-only binary inspection)
//! - Windows 11 26100.863 x64 `win32kfull.sys` (`qnt2bcs5`, ImageBase
//!   `0x1c0000000`):
//!   - `NtUserSetCursorIconDataEx` (`0x2a5600..0x2a5939`, helper
//!     `_SetCursorIconDataEx` `0x062060..0x062858`, bitmap lock helper
//!     `0x0611b0..0x061209`, cursor link helper `0x0628a0..0x06290b`, SEH
//!     filter `0x336170..0x336183`):
//!     - Signature: `(HCURSOR, PUNICODE_STRING, PUNICODE_STRING, PCURSORDATA, DWORD) -> BOOL`.
//!     - `HMValidateHandle(hcur, TYPE_CURSOR=3)` (`0x2a5652`): invalid handle
//!       sets `ERROR_INVALID_CURSOR_HANDLE (0x57a)` and returns `FALSE`.
//!     - `pcur->CURSORF_flags & 0x800` (`CURSORF_RESERVED`, `0x2a566a`):
//!       already-initialized handle sets `LastError = 0` (`0x2a5673`) and
//!       returns `FALSE`.
//!     - `pstrModName`, `pstrResName`, `pcurData` (`0x88` bytes) probed inside
//!       SEH scope `0x2a567f..0x2a5894`; filter `0x336170` returns `1` without
//!       setting `LastError` -> returns `FALSE` preserving `LastError`.
//!       `pstrModName.Buffer` requires 2-byte alignment, `Length <= MaxLen`,
//!       even `Length`, and `< 0x100` WCHARs (`0x62185`); `pstrResName.Buffer`
//!       with `(buf & !0xffff) == 0` is an integer resource ID (`0x2a571a`).
//!     - `CURSORDATA` (`0x88` bytes): `+0x10` `u16 rt` (`1 = RT_CURSOR`,
//!       `3 = RT_ICON`), `+0x18` `u32 CURSORF_flags` (forbidden bits
//!       `0xffff_efb0` -> `ERROR_INVALID_FLAGS (0x3ec)` at `0x2a57e8`),
//!       `+0x1c` `u16 xHotspot`, `+0x1e` `u16 yHotspot`, `+0x20` `HBITMAP
//!       hbmMask`, `+0x28` `HBITMAP hbmColor`, `+0x54` `u32 cx`, `+0x58`
//!       `u32 cy`, `+0x60` `i32 cpcur`, `+0x64` `i32 cicur`, `+0x68`
//!       `HCURSOR* aspcur`, `+0x70` `u64 aicur_off`, `+0x78` `u64 ajifRate_off`.
//!     - Static path (`(flags & 8) == 0`): `cx == 0 || cy == 0 || hbmMask == 0`
//!       -> `ERROR_INVALID_PARAMETER (0x57)`; when `hbmColor != 0`, requires
//!       `(bmColor.bmHeight == bmMask.bmHeight / 2 || bmColor.bmHeight == bmMask.bmHeight)`
//!       and `bmColor.bmWidth >= bmMask.bmWidth` (`0x623c3..0x623e9`, `0x6255a`).
//!     - Animated path (`(flags & 8) != 0`): requires `0 <= cpcur < 0x10000`,
//!       `0 <= cicur < 0x10000`, `ajifRate_off == cpcur * 8`,
//!       `aicur_off == cpcur * 8 + cicur * 4`, 4-byte aligned `aspcur` of size
//!       `(cpcur + cicur) * 8` (`0x2a5808..0x2a588e`); `aicur[i]` in
//!       `0..cpcur`, not all `ajifRate[i].wrapping_mul(100) < 6`
//!       (`ERROR_INVALID_PARAMETER`), and every `aspcur[i]` valid with
//!       `(flags & 0x48) == 0x40` (`CURSORF_ACONFRAME && !CURSORF_ACON`,
//!       `ERROR_INVALID_CURSOR_HANDLE` at `0x62675..0x626f2`).
//! - Windows 11 26100.863 x64 `user32.dll` (`ke1f8san`, ImageBase
//!   `0x180000000`):
//!   - `SetCursorIconData` (`0x2dc58..0x2dd41`), `CreateIconIndirect`
//!     (`0x2ec10..0x2f0a5`), `ConvertDIBIcon` (`0x2d628..0x2daf1`), animated
//!     cursor builder (`0x2c5fc..0x2c7ea`), and `0x60560..0x60826`: corroborate
//!     every `CURSORDATA` field offset, `rt = 3` (`RT_ICON`) vs `rt = 1`
//!     (`RT_CURSOR`), double-height `hbmMask` convention, and packed animated
//!     array layout.
//! - Wine 12 `db/wine12_exports.tsv`: confirms `NtUserSetCursorIconDataEx` is
//!   an unresolved `win32u.dll` `-syscall` row.
//!
//! # Audited menu / icon / system-menu syscalls intentionally left unresolved
//! - **Win32k shared desktop-heap offset/pointer syscalls (no mapped desktop
//!   heap in `win32-rt`):**
//!   - `NtUserGetSysMenuOffset` (`win32kfull.sys` `0x2a0290`, helper
//!     `0x032a50`; `user32.dll` `0x71ee1..0x71f0c`): returns `*(u64*)(tagMENU + 0x30)`
//!     desktop-heap `pSelf` offset so `user32.dll` computes `pmenu = ret - pwnd->pSelf + pwnd`.
//!   - `NtUserDWP_GetEnabledPopupOffset` (`win32kfull.sys` `0x20c240`, helper
//!     `0x20c2d4`; `user32.dll` `0x8374..0x8390`): returns `*(u64*)(tagWND + 0x30)`
//!     desktop-heap `pSelf` offset of the enabled owned popup.
//!   - `NtUserMapDesktopObject` (`win32kfull.sys` `0x1ef700`) and
//!     `NtUserGetWOWClass` (`win32kfull.sys` `0x2a0650`): return raw desktop-heap
//!     object / `PCLS` pointers.
//! - **Requires unexposed `MNS_DRAGDROP` menu-state drag session:**
//!   - `NtUserMNDragOver` (`win32kfull.sys` `0x2a27a0`, `xxxMNDragOver`
//!     `0x2d5cd4`; `user32.dll` `0x8aad0..0x8ac1c`): `(LPPOINT, LPMNDRAGOVERINFO) -> BOOL`
//!     (`0x20`-byte struct with zeroed padding at `+0x04` and `+0x14`), requires
//!     `pMenuState->fDragAndDrop` (bit 10 at `[pMenuState + 8]`); `user32::misc::menu::tracking`
//!     neither tracks `MNS_DRAGDROP` drag state nor exposes its private `Active`
//!     session geometry outside `user32::misc::menu`.
//! - **CSRSS / DWM privilege-gated or no-op in normal guest processes:**
//!   - `NtUserLoadCursorsAndIcons` (`win32kfull.sys` `0x2608d0`, helper
//!     `0x293b70`): checks `PsGetCurrentProcess() == gpepCSRSS` and returns
//!     constant `1` as a no-op for non-CSRSS processes.
//!   - `NtUserGetDwmCursorShape` (`0x29f5e0`) and
//!     `NtUserEnableSoftwareCursorForScreenCapture` (`0x25e580`): require
//!     `IsProcessDwm` (`ERROR_ACCESS_DENIED`).
//!
//! # Documented limits
//! - `win32u::icons::NtUserSetCursorIconData` caches per-frame delay by unique
//!   frame index when an animated sequence repeats a frame (`icons.rs:267`).
//! - On failure, caller-supplied `hbmMask` and `hbmColor` handles remain
//!   caller-owned (matching `win32u::icons`); on success, ownership transfers
//!   to the cursor/icon object and is released on `DestroyCursor`/`DestroyIcon`.

use super::{icons, UnicodeString};
use crate::kernel32::memory;
use crate::misc::gdi32;
use crate::teb;
use crate::types::{err, BOOL, FALSE, TRUE};
use crate::user32::{
    cursor::{self, ICONINFO},
    e, guest, set_error,
};
use std::ptr::null;

const CURSORDATA_SIZE: usize = 0x88;
const RT_ICON: u16 = 3;

const CURSORF_LRSHARED: u32 = 0x0004;
const CURSORF_ACON: u32 = 0x0008;
const CURSORF_ACONFRAME: u32 = 0x0040;
const CURSORF_FORBIDDEN_MASK: u32 = 0xffff_efb0;

const LR_SHARED: u32 = 0x8000;
const OBJ_BITMAP: u32 = 7;
const MAX_MOD_WCHARS: usize = 0x100;
const MAX_DIM: i32 = 4096;
const MAX_MASK_HEIGHT: i32 = 8192;

#[repr(C)]
#[derive(Clone, Copy)]
struct IconsFrame {
    width: u32,
    height: u32,
    color: usize,
    alpha: usize,
    mask: usize,
    hotspot: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct IconsDescription {
    flags: u32,
    steps: u32,
    frames: u32,
    delay: u32,
    data: *const IconsFrame,
    sequence: *const u32,
    rates: *const u32,
    resource: usize,
}

const _: () = {
    assert!(std::mem::size_of::<IconsFrame>() == 40);
    assert!(std::mem::size_of::<IconsDescription>() == 48);
};

unsafe fn read_guest_bytes(ptr: *const u8, dst: &mut [u8]) -> bool {
    if dst.is_empty() {
        return true;
    }
    let addr = ptr as usize;
    guest::valid(addr, dst.len(), false)
        && memory::guest_io_accessible(addr, dst.len(), false)
        && memory::read_guest_io_bytes(ptr, dst).is_ok()
}

fn rd_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(buf[off..off + 2].try_into().unwrap())
}

fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

fn rd_i32(buf: &[u8], off: usize) -> i32 {
    i32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}

fn rd_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

fn rd_usize(buf: &[u8], off: usize) -> usize {
    rd_u64(buf, off) as usize
}

enum CapturedResName {
    Int(u16),
    Str(Vec<u16>, String),
}

/// Captures `pstrModName` per Win11 26100.863 `win32kfull.sys`
/// `0x2a567f..0x2a5718` and `_SetCursorIconDataEx` `0x62107..0x62236`.
/// Returns `Err(())` on SEH/validation failure (caller returns `FALSE` without
/// altering `LastError`).
unsafe fn capture_mod_name(ptr: *const UnicodeString) -> Result<Option<(Vec<u16>, String)>, ()> {
    let mut raw = [0u8; 16];
    if !read_guest_bytes(ptr.cast(), &mut raw) {
        return Err(());
    }
    let length = rd_u16(&raw, 0);
    let max_length = rd_u16(&raw, 2);
    let buffer = rd_usize(&raw, 8);
    if (buffer & 1) != 0 {
        return Err(());
    }
    if buffer.checked_add(usize::from(length) + 2).is_none() {
        return Err(());
    }
    if length > max_length || (length & 1) != 0 {
        return Err(());
    }
    if buffer == 0 {
        return if length == 0 { Ok(None) } else { Err(()) };
    }
    let units = if length > 0 {
        let mut bytes = vec![0u8; usize::from(length)];
        if !read_guest_bytes(buffer as *const u8, &mut bytes) {
            return Err(());
        }
        let mut units = Vec::with_capacity(bytes.len() / 2);
        for chunk in bytes.chunks_exact(2) {
            let u = u16::from_le_bytes([chunk[0], chunk[1]]);
            if u == 0 {
                break;
            }
            units.push(u);
        }
        units
    } else {
        // Non-null Buffer with Length == 0: `_SetCursorIconDataEx` copies up to
        // 0x100 WCHARs until NUL before calling `UserAddAtomEx`.
        let mut units = Vec::new();
        for i in 0..MAX_MOD_WCHARS {
            let mut ch = [0u8; 2];
            if !read_guest_bytes((buffer + i * 2) as *const u8, &mut ch) {
                return Err(());
            }
            let u = u16::from_le_bytes(ch);
            if u == 0 {
                break;
            }
            units.push(u);
        }
        units
    };
    if units.is_empty() || units.len() >= MAX_MOD_WCHARS {
        return Err(());
    }
    let text = String::from_utf16(&units).map_err(|_| ())?;
    Ok(Some((units, text)))
}

/// Captures `pstrResName` per Win11 26100.863 `win32kfull.sys`
/// `0x2a56a5..0x2a578f`.
unsafe fn capture_res_name(ptr: *const UnicodeString) -> Result<CapturedResName, ()> {
    let mut raw = [0u8; 16];
    if !read_guest_bytes(ptr.cast(), &mut raw) {
        return Err(());
    }
    let length = rd_u16(&raw, 0);
    let max_length = rd_u16(&raw, 2);
    let buffer = rd_usize(&raw, 8);
    if (buffer & !0xffffusize) == 0 {
        return Ok(CapturedResName::Int(buffer as u16));
    }
    if (buffer & 1) != 0 {
        return Err(());
    }
    if buffer.checked_add(usize::from(length) + 2).is_none() {
        return Err(());
    }
    if length > max_length || (length & 1) != 0 {
        return Err(());
    }
    if length == 0 {
        return Ok(CapturedResName::Int(0));
    }
    let mut bytes = vec![0u8; usize::from(length)];
    if !read_guest_bytes(buffer as *const u8, &mut bytes) {
        return Err(());
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16(&units).map_err(|_| ())?;
    Ok(CapturedResName::Str(units, text))
}

unsafe fn bitmap_info(hbm: usize) -> Option<(i32, i32, u16)> {
    let saved = teb::last_error();
    let res = if gdi32::GetObjectType(hbm) != OBJ_BITMAP {
        None
    } else {
        let mut bm = [0u8; 32];
        if gdi32::GetObjectW(hbm, 32, bm.as_mut_ptr()) != 32 {
            None
        } else {
            let w = i32::from_le_bytes(bm[4..8].try_into().unwrap());
            let h = i32::from_le_bytes(bm[8..12].try_into().unwrap());
            let bpp = u16::from_le_bytes(bm[18..20].try_into().unwrap());
            Some((w, h, bpp))
        }
    };
    set_error(saved);
    res
}

/// Extracts a `(dst_w, dst_h)` 1bpp top-portion mask from `src_mask` when the
/// caller supplied a Win32k double-height mask (`mh == 2 * ch`, as produced by
/// `user32!CreateIconIndirect`) or a color bitmap wider than `src_mask`.
unsafe fn build_single_height_mask(
    src_mask: usize,
    src_w: i32,
    src_h: i32,
    dst_w: i32,
    dst_h: i32,
) -> Option<usize> {
    let src_stride = (src_w as usize).div_ceil(16) * 2;
    let src_len = src_stride.checked_mul(src_h as usize)?;
    let mut src_bits = vec![0u8; src_len];
    let saved = teb::last_error();
    let got = gdi32::GetBitmapBits(src_mask, src_len as i32, src_bits.as_mut_ptr());
    set_error(saved);
    if got != src_len as i32 {
        return None;
    }
    let dst_stride = (dst_w as usize).div_ceil(16) * 2;
    let dst_len = dst_stride.checked_mul(dst_h as usize)?;
    let mut dst_bits = vec![0u8; dst_len];
    let copy_row = src_stride.min(dst_stride);
    for y in 0..(dst_h as usize) {
        let s_off = y * src_stride;
        let d_off = y * dst_stride;
        dst_bits[d_off..d_off + copy_row].copy_from_slice(&src_bits[s_off..s_off + copy_row]);
    }
    let hbm = gdi32::CreateBitmap(dst_w, dst_h, 1, 1, dst_bits.as_ptr());
    set_error(saved);
    (hbm != 0).then_some(hbm)
}

fn resource_cache_key(res: &CapturedResName) -> usize {
    match res {
        CapturedResName::Int(id) => usize::from(*id),
        CapturedResName::Str(_, text) => {
            // Deterministic 64-bit FNV-1a key with high bit set so string keys
            // never collide with 16-bit integer resource IDs.
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in text.as_bytes() {
                h ^= u64::from(*b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
            (h as usize) | (1usize << 63)
        }
    }
}

fn make_unicode_pair(
    mod_name: &Option<(Vec<u16>, String)>,
    res_name: &CapturedResName,
) -> (Option<UnicodeString>, UnicodeString) {
    let mod_us = mod_name.as_ref().map(|(units, _)| UnicodeString {
        length: (units.len() * 2) as u16,
        maximum_length: (units.len() * 2) as u16,
        _pad: 0,
        buffer: units.as_ptr() as *mut u16,
    });
    let res_us = match res_name {
        CapturedResName::Int(id) => UnicodeString {
            length: 0,
            maximum_length: 0,
            _pad: 0,
            buffer: usize::from(*id) as *mut u16,
        },
        CapturedResName::Str(units, _) => UnicodeString {
            length: (units.len() * 2) as u16,
            maximum_length: (units.len() * 2) as u16,
            _pad: 0,
            buffer: units.as_ptr() as *mut u16,
        },
    };
    (mod_us, res_us)
}

unsafe fn commit_static(
    hcur: usize,
    mod_name: &Option<(Vec<u16>, String)>,
    res_name: &CapturedResName,
    raw_cd: &[u8; CURSORDATA_SIZE],
    saved_err: u32,
) -> BOOL {
    let rt = rd_u16(raw_cd, 0x10);
    let flags = rd_u32(raw_cd, 0x18);
    let x_hotspot = rd_u16(raw_cd, 0x1c);
    let y_hotspot = rd_u16(raw_cd, 0x1e);
    let hbm_mask = rd_usize(raw_cd, 0x20);
    let hbm_color = rd_usize(raw_cd, 0x28);
    let cx = rd_u32(raw_cd, 0x54);
    let cy = rd_u32(raw_cd, 0x58);

    // Validate GDI bitmap handles first, mirroring `_SetCursorIconDataEx`
    // (`0x62323..0x62358`, `HmgShareLockCheck` -> returns FALSE on bad handle).
    let bm_mask = if hbm_mask != 0 {
        match bitmap_info(hbm_mask) {
            Some(info) => Some(info),
            None => return FALSE,
        }
    } else {
        None
    };
    let bm_color = if hbm_color != 0 {
        match bitmap_info(hbm_color) {
            Some(info) => Some(info),
            None => return FALSE,
        }
    } else {
        None
    };

    if cx == 0 || cy == 0 {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some((mw, mh, m_bpp)) = bm_mask else {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if m_bpp != 1 || !(1..=MAX_DIM).contains(&mw) || !(1..=MAX_MASK_HEIGHT).contains(&mh) {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let (frame_w, frame_h, effective_mask, temp_mask) = if let Some((cw, ch, _)) = bm_color {
        // Exact `win32kfull.sys` `0x623c3..0x623e9` & `0x6255a` checks:
        // `(bmColor.bmHeight == bmMask.bmHeight / 2 || bmColor.bmHeight == bmMask.bmHeight)`
        // and `bmColor.bmWidth >= bmMask.bmWidth`.
        let valid_height = (mh % 2 == 0 && ch == mh / 2) || ch == mh;
        if !(1..=MAX_DIM).contains(&cw)
            || !(1..=MAX_DIM).contains(&ch)
            || !valid_height
            || cw < mw
        {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        if cw == mw && ch == mh {
            (cw as u32, ch as u32, hbm_mask, None)
        } else {
            let Some(sliced) = build_single_height_mask(hbm_mask, mw, mh, cw, ch) else {
                set_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            };
            (cw as u32, ch as u32, sliced, Some(sliced))
        }
    } else {
        if mh < 2 || mh % 2 != 0 {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        (mw as u32, (mh / 2) as u32, hbm_mask, None)
    };

    let is_icon = rt == RT_ICON;
    let frame = IconsFrame {
        width: frame_w,
        height: frame_h,
        color: hbm_color,
        alpha: 0,
        mask: effective_mask,
        hotspot: [u32::from(x_hotspot), u32::from(y_hotspot)],
    };
    let shared = (flags & CURSORF_LRSHARED) != 0;
    let desc = IconsDescription {
        flags: if shared { LR_SHARED } else { 0 },
        steps: 0,
        frames: 1,
        delay: 0,
        data: &frame,
        sequence: null(),
        rates: null(),
        resource: resource_cache_key(res_name),
    };
    let (mod_us, res_us) = make_unicode_pair(mod_name, res_name);
    let mod_ptr = mod_us.as_ref().map_or(null(), |u| u as *const UnicodeString);
    let res_ptr = if mod_us.is_some() {
        &res_us as *const UnicodeString
    } else {
        null()
    };

    if let Err(error) = icons::install(
        hcur, mod_ptr, res_ptr, (&desc as *const IconsDescription).cast(),
        Some(is_icon), flags & CURSORF_ACONFRAME != 0,
    ) {
        set_error(error);
        if let Some(m) = temp_mask {
            let err_now = teb::last_error();
            gdi32::DeleteObject(m);
            set_error(err_now);
        }
        return FALSE;
    }

    // Ownership of `hbm_mask` transferred to the cursor object; release the
    // original double-height mask now that `icons` owns `temp_mask`.
    if temp_mask.is_some() {
        gdi32::DeleteObject(hbm_mask);
    }

    set_error(saved_err);
    TRUE
}

unsafe fn commit_animated(
    hcur: usize,
    mod_name: &Option<(Vec<u16>, String)>,
    res_name: &CapturedResName,
    raw_cd: &[u8; CURSORDATA_SIZE],
    saved_err: u32,
) -> BOOL {
    let flags = rd_u32(raw_cd, 0x18);
    let cpcur = rd_i32(raw_cd, 0x60);
    let cicur = rd_i32(raw_cd, 0x64);
    let aspcur = rd_usize(raw_cd, 0x68);
    let aicur_off = rd_u64(raw_cd, 0x70);
    let ajif_rate_off = rd_u64(raw_cd, 0x78);

    // `win32kfull.sys` `0x2a5812..0x2a586e`: bounds + packed offset invariants.
    // Failure returns `FALSE` without changing `LastError`.
    if cpcur <= 0 || cpcur >= 0x10000 || cicur <= 0 || cicur >= 0x10000 {
        return FALSE;
    }
    let expected_rates_off = (cpcur as u64) * 8;
    let expected_seq_off = expected_rates_off + (cicur as u64) * 4;
    if ajif_rate_off != expected_rates_off || aicur_off != expected_seq_off {
        return FALSE;
    }
    let cb_acon = ((cpcur as usize) + (cicur as usize)) * 8;
    // `ProbeForRead(aspcur, cb_acon, 4)` at `0x2a5877..0x2a588e`.
    if (aspcur & 3) != 0 {
        return FALSE;
    }
    let mut packed = vec![0u8; cb_acon];
    if !read_guest_bytes(aspcur as *const u8, &mut packed) {
        return FALSE;
    }

    let n_frames = cpcur as usize;
    let n_steps = cicur as usize;
    let mut frame_handles = Vec::with_capacity(n_frames);
    for i in 0..n_frames {
        frame_handles.push(rd_usize(&packed, i * 8));
    }
    let mut rates = Vec::with_capacity(n_steps);
    for i in 0..n_steps {
        rates.push(rd_u32(&packed, expected_rates_off as usize + i * 4));
    }
    let mut seq = Vec::with_capacity(n_steps);
    for i in 0..n_steps {
        seq.push(rd_u32(&packed, expected_seq_off as usize + i * 4));
    }

    // `win32kfull.sys` `0x62537..0x62558`: every step index must be in `0..cpcur`.
    if seq.iter().any(|&idx| (idx as i32) < 0 || (idx as i32) >= cpcur) {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // `win32kfull.sys` `0x62628..0x62648`: reject if every step has `rate * 100 < 6`.
    let zero_rate_steps = rates.iter().filter(|&&r| r.wrapping_mul(100) < 6).count();
    if zero_rate_steps == n_steps {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    // `win32kfull.sys` `0x62654..0x626f2`: every frame handle must be a valid
    // cursor with `(CURSORF_flags & 0x48) == 0x40` (`CURSORF_ACONFRAME && !CURSORF_ACON`).
    for &fh in &frame_handles {
        if !icons::is_animation_frame(fh) {
            set_error(e::INVALID_CURSOR_HANDLE);
            return FALSE;
        }
    }

    // Extract fresh owned frame bitmaps from each validated frame handle.
    if n_frames > 4096 {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut remaining_pixels = 4096 * 4096u64;
    let mut frames = Vec::with_capacity(n_frames);
    let mut owned_bitmaps = Vec::with_capacity(n_frames * 2);
    for &fh in &frame_handles {
        let Some((w, h)) = cursor::icon_dimensions(fh) else {
            for hbm in owned_bitmaps {
                gdi32::DeleteObject(hbm);
            }
            set_error(e::INVALID_CURSOR_HANDLE);
            return FALSE;
        };
        let Some(left) = remaining_pixels.checked_sub(u64::from(w) * u64::from(h)) else {
            for hbm in owned_bitmaps {
                gdi32::DeleteObject(hbm);
            }
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        remaining_pixels = left;
        let mut ii = ICONINFO {
            f_icon: FALSE,
            x_hotspot: 0,
            y_hotspot: 0,
            hbm_mask: 0,
            hbm_color: 0,
        };
        if cursor::GetIconInfo(fh, &mut ii) == FALSE {
            for hbm in owned_bitmaps {
                gdi32::DeleteObject(hbm);
            }
            set_error(e::INVALID_CURSOR_HANDLE);
            return FALSE;
        }
        if ii.hbm_mask != 0 {
            owned_bitmaps.push(ii.hbm_mask);
        }
        if ii.hbm_color != 0 {
            owned_bitmaps.push(ii.hbm_color);
        }
        frames.push(IconsFrame {
            width: w,
            height: h,
            color: ii.hbm_color,
            alpha: 0,
            mask: ii.hbm_mask,
            hotspot: [ii.x_hotspot, ii.y_hotspot],
        });
    }

    let shared = (flags & CURSORF_LRSHARED) != 0;
    let desc = IconsDescription {
        flags: if shared { LR_SHARED } else { 0 },
        steps: n_steps as u32,
        frames: n_frames as u32,
        delay: rates[0],
        data: frames.as_ptr(),
        sequence: seq.as_ptr(),
        rates: rates.as_ptr(),
        resource: resource_cache_key(res_name),
    };
    let (mod_us, res_us) = make_unicode_pair(mod_name, res_name);
    let mod_ptr = mod_us.as_ref().map_or(null(), |u| u as *const UnicodeString);
    let res_ptr = if mod_us.is_some() {
        &res_us as *const UnicodeString
    } else {
        null()
    };

    if let Err(error) = icons::install(
        hcur, mod_ptr, res_ptr, (&desc as *const IconsDescription).cast(),
        Some(rd_u16(raw_cd, 0x10) == RT_ICON), false,
    ) {
        set_error(error);
        let err_now = teb::last_error();
        for hbm in owned_bitmaps {
            gdi32::DeleteObject(hbm);
        }
        set_error(err_now);
        return FALSE;
    }

    set_error(saved_err);
    TRUE
}

/// Initializes a reserved empty cursor/icon handle from a Win64 `CURSORDATA`
/// payload (static monochrome/color icon/cursor or `CURSORF_ACON` animated
/// cursor sequence).
pub unsafe extern "win64" fn NtUserSetCursorIconDataEx(
    hcur: usize,
    module: *const UnicodeString,
    res_name: *const UnicodeString,
    cur_data: *const u8,
    dpi: u32,
) -> BOOL {
    let saved_err = teb::last_error();

    // 1. Validate handle (`win32kfull.sys` `0x2a5652..0x2a567a`).
    if hcur == 0 {
        set_error(e::INVALID_CURSOR_HANDLE);
        return FALSE;
    }
    if icons::icon_step(hcur, 0).is_some() {
        if cursor::is_valid_cursor_or_icon(hcur) {
            // Valid handle, but `CURSORF_RESERVED` (`0x800`) is already clear.
            set_error(0);
        } else {
            set_error(e::INVALID_CURSOR_HANDLE);
        }
        return FALSE;
    }

    // 2. Probe and capture `pstrModName`, `pstrResName`, and `pcurData`
    // (`0x88` bytes). SEH filter `0x336170` returns `FALSE` without modifying
    // `LastError`.
    let Ok(mod_name) = capture_mod_name(module) else {
        set_error(saved_err);
        return FALSE;
    };
    let Ok(res_name) = capture_res_name(res_name) else {
        set_error(saved_err);
        return FALSE;
    };
    let mut raw_cd = [0u8; CURSORDATA_SIZE];
    if !read_guest_bytes(cur_data, &mut raw_cd) {
        set_error(saved_err);
        return FALSE;
    }

    // 3. Validate `CURSORF_flags` (`win32kfull.sys` `0x2a57e8..0x2a5803`).
    let flags = rd_u32(&raw_cd, 0x18);
    if (flags & CURSORF_FORBIDDEN_MASK) != 0 {
        set_error(err::ERROR_INVALID_FLAGS);
        return FALSE;
    }

    if !matches!(dpi, 0 | 96) {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if (flags & CURSORF_ACON) != 0 {
        commit_animated(hcur, &mod_name, &res_name, &raw_cd, saved_err)
    } else {
        commit_static(hcur, &mod_name, &res_name, &raw_cd, saved_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    fn wr_u16(buf: &mut [u8], off: usize, v: u16) {
        buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn wr_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn wr_u64(buf: &mut [u8], off: usize, v: u64) {
        buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    fn empty_us() -> UnicodeString {
        UnicodeString {
            length: 0,
            maximum_length: 0,
            _pad: 0,
            buffer: null_mut(),
        }
    }

    fn str_us(units: &[u16]) -> UnicodeString {
        UnicodeString {
            length: (units.len() * 2) as u16,
            maximum_length: (units.len() * 2) as u16,
            _pad: 0,
            buffer: units.as_ptr() as *mut u16,
        }
    }

    fn int_res_us(id: u16) -> UnicodeString {
        UnicodeString {
            length: 0,
            maximum_length: 0,
            _pad: 0,
            buffer: usize::from(id) as *mut u16,
        }
    }

    unsafe fn make_color_bitmaps(w: i32, h: i32, double_height_mask: bool) -> (usize, usize) {
        let mask_h = if double_height_mask { h * 2 } else { h };
        let mask_stride = (w as usize).div_ceil(16) * 2;
        let mask_bits = vec![0u8; mask_stride * mask_h as usize];
        let color_bits = vec![0xffu8; (w as usize) * (h as usize) * 4];
        let hbm_mask = gdi32::CreateBitmap(w, mask_h, 1, 1, mask_bits.as_ptr());
        let hbm_color = gdi32::CreateBitmap(w, h, 1, 32, color_bits.as_ptr());
        assert!(hbm_mask != 0 && hbm_color != 0);
        (hbm_mask, hbm_color)
    }

    unsafe fn make_mono_mask(w: i32, h: i32) -> usize {
        let stride = (w as usize).div_ceil(16) * 2;
        let bits = vec![0x55u8; stride * (h as usize) * 2];
        let hbm = gdi32::CreateBitmap(w, h * 2, 1, 1, bits.as_ptr());
        assert!(hbm != 0);
        hbm
    }

    #[test]
    fn static_color_icon_double_height_mask_shared_and_reinit_rejected() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hcur = super::super::NtUserCreateEmptyCursorObject(0);
            assert!(hcur != 0);
            let (hbm_mask, hbm_color) = make_color_bitmaps(16, 16, true);

            let mod_units: Vec<u16> = "menu73_unit.dll".encode_utf16().collect();
            let mod_us = str_us(&mod_units);
            let res_us = int_res_us(42);

            // Unaligned (+1) CURSORDATA buffer.
            let mut raw = [0u8; CURSORDATA_SIZE + 2];
            let cd = &mut raw[1..1 + CURSORDATA_SIZE];
            wr_u16(cd, 0x10, RT_ICON);
            wr_u32(cd, 0x18, 0x0001 | CURSORF_LRSHARED);
            wr_u16(cd, 0x1c, 8);
            wr_u16(cd, 0x1e, 7);
            wr_u64(cd, 0x20, hbm_mask as u64);
            wr_u64(cd, 0x28, hbm_color as u64);
            wr_u32(cd, 0x54, 16);
            wr_u32(cd, 0x58, 32);

            set_error(0x1357);
            assert_eq!(
                NtUserSetCursorIconDataEx(hcur, &mod_us, &res_us, raw.as_ptr().add(1), 96),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x1357);

            // Inspect committed state via NtUserGetIconInfo, NtUserGetIconSize,
            // and NtUserFindExistingCursorIcon.
            let mut ii = ICONINFO {
                f_icon: FALSE,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask: 0,
                hbm_color: 0,
            };
            let mut mod_buf = [0u16; 32];
            let mut mod_out = UnicodeString {
                length: 0,
                maximum_length: (mod_buf.len() * 2) as u16,
                _pad: 0,
                buffer: mod_buf.as_mut_ptr(),
            };
            let mut res_out = empty_us();
            assert_eq!(
                super::super::NtUserGetIconInfo(
                    hcur,
                    &mut ii,
                    &mut mod_out,
                    &mut res_out,
                    null_mut(),
                    0
                ),
                TRUE
            );
            assert_eq!(ii.f_icon, TRUE);
            assert_eq!(ii.x_hotspot, 8);
            assert_eq!(ii.y_hotspot, 7);
            assert!(ii.hbm_mask != 0 && ii.hbm_color != 0);
            gdi32::DeleteObject(ii.hbm_mask);
            gdi32::DeleteObject(ii.hbm_color);
            assert_eq!(mod_out.length as usize, mod_units.len());
            assert_eq!(&mod_buf[..mod_units.len()], mod_units.as_slice());
            assert_eq!(res_out.length, 0);
            assert_eq!(res_out.buffer as usize, 42);

            let (mut cx, mut cy) = (0i32, 0i32);
            assert_eq!(super::super::NtUserGetIconSize(hcur, 0, &mut cx, &mut cy), TRUE);
            assert_eq!((cx, cy), (16, 32));
            assert_eq!(
                super::super::NtUserFindExistingCursorIcon(&mod_us, &res_us, 42),
                hcur
            );

            // Second call on already-initialized handle fails with LastError = 0.
            set_error(0x9999);
            assert_eq!(
                NtUserSetCursorIconDataEx(hcur, &mod_us, &res_us, raw.as_ptr().add(1), 96),
                FALSE
            );
            assert_eq!(teb::last_error(), 0);
        }
    }

    #[test]
    fn static_monochrome_cursor_string_res_and_destroy() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hcur = super::super::NtUserCreateEmptyCursorObject(0);
            assert!(hcur != 0);
            let hbm_mask = make_mono_mask(16, 16);

            let mod_units: Vec<u16> = "menu73_cur.dll".encode_utf16().collect();
            let res_units: Vec<u16> = "CUR_MONO".encode_utf16().collect();
            let mod_us = str_us(&mod_units);
            let res_us = str_us(&res_units);

            let mut cd = [0u8; CURSORDATA_SIZE];
            wr_u16(&mut cd, 0x10, 1); // RT_CURSOR
            wr_u32(&mut cd, 0x18, 0);
            wr_u16(&mut cd, 0x1c, 3);
            wr_u16(&mut cd, 0x1e, 5);
            wr_u64(&mut cd, 0x20, hbm_mask as u64);
            wr_u32(&mut cd, 0x54, 16);
            wr_u32(&mut cd, 0x58, 32);

            set_error(0x2468);
            assert_eq!(NtUserSetCursorIconDataEx(hcur, &mod_us, &res_us, cd.as_ptr(), 0), TRUE);
            assert_eq!(teb::last_error(), 0x2468);

            let mut ii = ICONINFO {
                f_icon: TRUE,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask: 0,
                hbm_color: 0,
            };
            let mut res_buf = [0u16; 32];
            let mut res_out = UnicodeString {
                length: 0,
                maximum_length: (res_buf.len() * 2) as u16,
                _pad: 0,
                buffer: res_buf.as_mut_ptr(),
            };
            assert_eq!(
                super::super::NtUserGetIconInfo(hcur, &mut ii, null_mut(), &mut res_out, null_mut(), 0),
                TRUE
            );
            assert_eq!(ii.f_icon, FALSE);
            assert_eq!((ii.x_hotspot, ii.y_hotspot), (3, 5));
            assert!(ii.hbm_mask != 0 && ii.hbm_color == 0);
            gdi32::DeleteObject(ii.hbm_mask);
            assert_eq!(res_out.length as usize, res_units.len());
            assert_eq!(&res_buf[..res_units.len()], res_units.as_slice());

            assert_eq!(super::super::NtUserDestroyCursor(hcur, 0), TRUE);
            assert_eq!(super::super::NtUserDestroyCursor(hcur, 0), FALSE);
        }
    }

    #[test]
    fn animated_cursor_frames_sequence_and_validation() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let empty_mod = empty_us();
            let empty_res = int_res_us(0);

            // Create two CURSORF_ACONFRAME frames with distinct dimensions.
            let f0 = super::super::NtUserCreateEmptyCursorObject(0);
            let f1 = super::super::NtUserCreateEmptyCursorObject(0);
            let normal = super::super::NtUserCreateEmptyCursorObject(0);
            assert!(f0 != 0 && f1 != 0 && normal != 0);

            for &(h, dim, flags) in &[
                (f0, 8i32, CURSORF_ACONFRAME),
                (f1, 12i32, CURSORF_ACONFRAME),
                (normal, 8i32, 0u32),
            ] {
                let (m, c) = make_color_bitmaps(dim, dim, false);
                let mut cd = [0u8; CURSORDATA_SIZE];
                wr_u16(&mut cd, 0x10, 1);
                wr_u32(&mut cd, 0x18, flags);
                wr_u16(&mut cd, 0x1c, 1);
                wr_u16(&mut cd, 0x1e, 2);
                wr_u64(&mut cd, 0x20, m as u64);
                wr_u64(&mut cd, 0x28, c as u64);
                wr_u32(&mut cd, 0x54, dim as u32);
                wr_u32(&mut cd, 0x58, (dim * 2) as u32);
                assert_eq!(NtUserSetCursorIconDataEx(h, &empty_mod, &empty_res, cd.as_ptr(), 96), TRUE);
            }

            let hani = super::super::NtUserCreateEmptyCursorObject(1);
            assert!(hani != 0);

            // Packed buffer (8-byte aligned): [h0, h1] (16B) + rates [12, 24, 12] (12B) + seq [0, 1, 0] (12B) = 40B.
            let mut packed_words = [0u64; 6];
            let packed = std::slice::from_raw_parts_mut(
                packed_words.as_mut_ptr().cast::<u8>(),
                std::mem::size_of_val(&packed_words),
            );
            wr_u64(packed, 0, f0 as u64);
            wr_u64(packed, 8, f1 as u64);
            wr_u32(packed, 16, 12);
            wr_u32(packed, 20, 24);
            wr_u32(packed, 24, 12);
            wr_u32(packed, 28, 0);
            wr_u32(packed, 32, 1);
            wr_u32(packed, 36, 0);

            let mut cd = [0u8; CURSORDATA_SIZE];
            wr_u16(&mut cd, 0x10, 1);
            wr_u32(&mut cd, 0x18, CURSORF_ACON);
            wr_u32(&mut cd, 0x60, 2); // cpcur
            wr_u32(&mut cd, 0x64, 3); // cicur
            wr_u64(&mut cd, 0x68, packed.as_ptr() as u64);
            wr_u64(&mut cd, 0x70, 28); // aicur_off = 2*8 + 3*4
            wr_u64(&mut cd, 0x78, 16); // ajifRate_off = 2*8

            // Negative 1: mismatched offsets preserve LastError.
            wr_u64(&mut cd, 0x70, 24);
            set_error(0x3131);
            assert_eq!(NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), 0x3131);
            wr_u64(&mut cd, 0x70, 28);

            // Negative 2: misaligned aspcur (+1) preserves LastError.
            wr_u64(&mut cd, 0x68, packed.as_ptr().add(1) as u64);
            set_error(0x3232);
            assert_eq!(NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), 0x3232);
            wr_u64(&mut cd, 0x68, packed.as_ptr() as u64);

            // Negative 3: out-of-range step index -> ERROR_INVALID_PARAMETER.
            wr_u32(packed, 36, 2);
            set_error(0);
            assert_eq!(NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            wr_u32(packed, 36, 0);

            // Negative 4: all-zero rates -> ERROR_INVALID_PARAMETER.
            wr_u32(packed, 16, 0);
            wr_u32(packed, 20, 0);
            wr_u32(packed, 24, 0);
            set_error(0);
            assert_eq!(NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            wr_u32(packed, 16, 12);
            wr_u32(packed, 20, 24);
            wr_u32(packed, 24, 12);

            // Negative 5: frame without CURSORF_ACONFRAME -> ERROR_INVALID_CURSOR_HANDLE.
            wr_u64(packed, 8, normal as u64);
            set_error(0);
            assert_eq!(NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_CURSOR_HANDLE);
            wr_u64(packed, 8, f1 as u64);

            // Positive commit!
            set_error(0x5555);
            assert_eq!(NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd.as_ptr(), 96), TRUE);
            assert_eq!(teb::last_error(), 0x5555);

            let (mut rate, mut steps) = (0u32, 0u32);
            let s0 = super::super::NtUserGetCursorFrameInfo(hani, 0, &mut rate, &mut steps);
            assert!(s0 != 0 && rate == 12 && steps == 3);
            let s1 = super::super::NtUserGetCursorFrameInfo(hani, 1, &mut rate, &mut steps);
            assert!(s1 != 0 && s1 != s0 && rate == 24 && steps == 3);
            let s2 = super::super::NtUserGetCursorFrameInfo(hani, 2, &mut rate, &mut steps);
            assert_eq!(s2, s0);

            let (mut cx, mut cy) = (0i32, 0i32);
            assert_eq!(super::super::NtUserGetIconSize(hani, 0, &mut cx, &mut cy), TRUE);
            assert_eq!((cx, cy), (8, 16));
            assert_eq!(super::super::NtUserGetIconSize(hani, 1, &mut cx, &mut cy), TRUE);
            assert_eq!((cx, cy), (12, 24));

            assert_eq!(super::super::NtUserDestroyCursor(hani, 0), TRUE);
            assert_eq!(super::super::NtUserDestroyCursor(f0, 0), TRUE);
            assert_eq!(super::super::NtUserDestroyCursor(f1, 0), TRUE);
            assert_eq!(super::super::NtUserDestroyCursor(normal, 0), TRUE);
        }
    }

    #[test]
    fn negative_handles_pointers_flags_and_bitmap_dims() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let empty_mod = empty_us();
            let empty_res = int_res_us(0);
            let mut cd = [0u8; CURSORDATA_SIZE];

            // Invalid handles -> ERROR_INVALID_CURSOR_HANDLE.
            for &bad_h in &[0usize, 0x123456usize] {
                set_error(0);
                assert_eq!(NtUserSetCursorIconDataEx(bad_h, &empty_mod, &empty_res, cd.as_ptr(), 96), FALSE);
                assert_eq!(teb::last_error(), e::INVALID_CURSOR_HANDLE);
            }

            let hcur = super::super::NtUserCreateEmptyCursorObject(0);
            assert!(hcur != 0);

            // Null / bad pointers preserve LastError (SEH filter 0x336170).
            set_error(0x4141);
            assert_eq!(NtUserSetCursorIconDataEx(hcur, null(), &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), 0x4141);

            assert_eq!(NtUserSetCursorIconDataEx(hcur, &empty_mod, null(), cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), 0x4141);

            assert_eq!(NtUserSetCursorIconDataEx(hcur, &empty_mod, &empty_res, null(), 96), FALSE);
            assert_eq!(teb::last_error(), 0x4141);

            // Misaligned Buffer and Length > MaximumLength / odd Length preserve LastError.
            let wide = [b'A' as u16, 0];
            let bad_align = UnicodeString {
                length: 2,
                maximum_length: 4,
                _pad: 0,
                buffer: (wide.as_ptr() as usize + 1) as *mut u16,
            };
            assert_eq!(NtUserSetCursorIconDataEx(hcur, &bad_align, &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), 0x4141);

            let bad_len = UnicodeString {
                length: 6,
                maximum_length: 4,
                _pad: 0,
                buffer: wide.as_ptr() as *mut u16,
            };
            assert_eq!(NtUserSetCursorIconDataEx(hcur, &bad_len, &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), 0x4141);

            let odd_len = UnicodeString {
                length: 3,
                maximum_length: 4,
                _pad: 0,
                buffer: wide.as_ptr() as *mut u16,
            };
            assert_eq!(NtUserSetCursorIconDataEx(hcur, &odd_len, &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), 0x4141);

            // Forbidden CURSORF_flags bits -> ERROR_INVALID_FLAGS.
            for &bad_flags in &[0x0010u32, 0x0800u32, 0x8000_0000u32] {
                wr_u32(&mut cd, 0x18, bad_flags);
                set_error(0);
                assert_eq!(NtUserSetCursorIconDataEx(hcur, &empty_mod, &empty_res, cd.as_ptr(), 96), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            }
            wr_u32(&mut cd, 0x18, 0);

            // Missing mask or zero cx/cy -> ERROR_INVALID_PARAMETER.
            wr_u32(&mut cd, 0x54, 16);
            wr_u32(&mut cd, 0x58, 32);
            set_error(0);
            assert_eq!(NtUserSetCursorIconDataEx(hcur, &empty_mod, &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Mismatched mask/color height -> ERROR_INVALID_PARAMETER.
            let (m16, c16) = make_color_bitmaps(16, 16, false);
            let (m12, c12) = make_color_bitmaps(16, 12, false);
            wr_u64(&mut cd, 0x20, m16 as u64);
            wr_u64(&mut cd, 0x28, c12 as u64);
            set_error(0);
            assert_eq!(NtUserSetCursorIconDataEx(hcur, &empty_mod, &empty_res, cd.as_ptr(), 96), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            gdi32::DeleteObject(m16);
            gdi32::DeleteObject(c16);
            gdi32::DeleteObject(m12);
            gdi32::DeleteObject(c12);
            assert_eq!(super::super::NtUserDestroyCursor(hcur, 0), TRUE);
        }
    }
}
