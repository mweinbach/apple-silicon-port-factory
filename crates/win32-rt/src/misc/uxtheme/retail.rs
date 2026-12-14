//! Retail Windows x64 `uxtheme.dll` guest-local replacement for Wine 12 stub `#60`
//! (`CreateThemeDataFromObjects`, ordinal-only `-noname`).
//!
//! # Reassessment of remaining Wine 12 `uxtheme.dll` stub declarations (`db/wine12_exports.tsv`)
//! Verified via read-only `xcrun llvm-objdump -p -d --no-show-raw-insn` against the
//! SHA-verified Microsoft x64 `uxtheme.dll` reference binary and its exact PDB RVA map:
//! - **Implemented**:
//!   - `#60` (`CreateThemeDataFromObjects`, RVA `0x5ee60`, ordinal-only):
//!     `(pDrawObj: *const c_void, pTextObj: *const c_void, dwFlags: DWORD) -> HTHEME`.
//!     Matches Wine 12 `uxtheme.spec` (`60 stub -noname CreateThemeDataFromObjects`).
//!     Validates `pDrawObj` (`*(u32*)pDrawObj <= 1`: `BT_IMAGEFILE = 0` or `BT_BORDERFILL = 1`;
//!     values `> 1` call `SetLastError(0)` and return `NULL`; both pointers null call
//!     `SetLastError(E_POINTER)` and return `NULL`). For `BT_IMAGEFILE`, premultiplies
//!     32bpp alpha in-place on `HBITMAP` fields at `+0x08` (when `+0x28 != 0`), `+0xe8`
//!     (when `+0x108 != 0`), and multi-image entries at `+0x128 + i * 0x38` (when
//!     `+0x20 != 0`, for `0 <= i < *(i32*)(+0x78)`) using the exact rounding formula
//!     `(c * a + 128 + ((c * a + 128) >> 8)) >> 8` (RVA `0x4f8cc`, `0x5d538`, `0x5d5cc`).
//!     Registers an object-backed `HTHEME` for part `0` / state `0` (negative indices clamp
//!     to `0`; `> 0` fails with `E_FAIL`) without taking ownership of caller object memory.
//! - **Rejected (remain withheld)**:
//!   - `#18`, `#19`, `#20..#28`, `#30..#32`, `#62`, `#63` (16 ordinals): forwarded to
//!     `SHUNIMPL.dll` (`#189`, `#188`, `#395..#403`, `#215`, `#431`, `#406`, `#409`, `#404`)
//!     in retail x64 `uxtheme.dll`; retired failure-only and unverified in retail binary.
//!   - `#33` (`Remote_ReestablishServerConnection`, RVA `0x4f4c0` -> `0x5ce8`): sends ALPC
//!     opcode `0x3ef` to the out-of-process Windows Themes service via
//!     `ntdll!NtAlpcSendWaitReceivePort` and returns `S_FALSE` (`1`) when disconnected;
//!     no guest-local Themes ALPC server exists.
//!   - `#36` (`RefreshThemeForTS`, RVA `0x5ef30`): ICF-merged with `EnableTheming` (`#103`);
//!     constructs an empty `CThemeApiHelper` (`slot = -1`), runs its no-op destructor, and
//!     unconditionally returns `S_OK` (inert success).
//!
//! # Verified retail object layouts (`reference-ymfwijpk/uxtheme.dll`)
//! - `CBorderFill` (`*(u32*)pDrawObj == 1`, RVA `0x32c80`, `0x30887`, `0x2efcf`, `0x32006`,
//!   `0x4c1b4`):
//!   `+0x08` `no_draw: i32`, `+0x0c` `border_type: i32` (`0 = BT_RECT`, `1 = BT_ROUNDRECT`,
//!   `2 = BT_ELLIPSE`), `+0x10` `border_color: u32`, `+0x14` `border_size: i32`,
//!   `+0x18` `round_w: i32`, `+0x1c` `round_h: i32`, `+0x20` `fill_type: i32` (`0 = FT_SOLID`),
//!   `+0x24` `fill_color: u32`, `+0x2c..+0x3c` `content_margins: [i32; 4]`.
//! - `CImageFile` (`*(u32*)pDrawObj == 0`, RVA `0x4f8cc`, `0x2309c`, `0x3056d`, `0x31420`,
//!   `0x31fc9`):
//!   `+0x08` `hbitmap: usize`, `+0x14` `single_w: i32`, `+0x18` `single_h: i32`,
//!   `+0x28` `source_has_alpha: i32`, `+0x78` `multi_count: i32`,
//!   `+0xbc..+0xcc` `content_margins: [i32; 4]`, `+0xe8` `glyph_hbitmap: usize`,
//!   `+0x108` `glyph_has_alpha: i32`, `+0x128 + i * 0x38` multi-image entries
//!   (`+0x00` `hbitmap: usize`, `+0x20` `has_alpha: i32`).
//! - `CTextDraw` (RVA `0x16dc0`, `0x2f790`):
//!   `+0x04` `text_color: u32`, `+0x1c` `shadow_offset: [i32; 2]`, `+0x24` `shadow_color: u32`,
//!   `+0x28` `shadow_type: i32`, `+0x2c` `border_size: i32`, `+0x30` `border_color: u32`,
//!   `+0x38` `glow_color: u32`, `+0x3c` `glow_size: i32`, `+0x44` `font_prop_id: u16`,
//!   `+0x48` `italic: i32`.
//!
//! # Limitations
//! - Non-solid `CBorderFill` fill types (`fill_type != 0`, e.g., gradients/tiles) return
//!   `E_NOTIMPL` instead of guessing unverified gradient field offsets.
//! - `CImageFile` drawing paints the primary `HBITMAP` (`+0x08`) via `GdiAlphaBlend` or
//!   `StretchBlt`; 9-grid sizing margins, multi-image DPI selection, and text glow/shadow
//!   post-effects are not synthesized beyond verified fields.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{buffered, visual, E_HANDLE};
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use crate::misc::gdi32 as gdi;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::teb;
use crate::types::*;
use crate::user32::{
    misc::{DrawTextW, FillRect},
    RECT,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};

const BT_IMAGEFILE: u32 = 0;
const BT_BORDERFILL: u32 = 1;

const BORDER_RECT: i32 = 0;
const BORDER_ROUNDRECT: i32 = 1;
const BORDER_ELLIPSE: i32 = 2;
const FILL_SOLID: i32 = 0;

const DTBG_CLIPRECT: u32 = 0x01;
const DTBG_OMITBORDER: u32 = 0x04;
const DTBG_OMITCONTENT: u32 = 0x08;
const DTBG_COMPUTINGREGION: u32 = 0x10;
const DTBG_VALID_MASK: u32 = 0x7f;

const DTT_TEXTCOLOR: u32 = 0x01;
const DTT_CALCRECT: u32 = 0x0200;
const DT_CALCRECT: u32 = 0x0400;
const DT_MODIFYSTRING: u32 = 0x10000;

const PS_SOLID: i32 = 0;
const PS_NULL: i32 = 5;
const NULL_BRUSH: i32 = 5;
const TRANSPARENT_MODE: i32 = 1;
const SRCCOPY: u32 = 0x00CC_0020;
const AC_SRC_OVER_ALPHA: u32 = 0x01FF_0000;
const DIB_RGB_COLORS: u32 = 0;

const BORDERFILL_MIN_BYTES: usize = 0x3c;
const IMAGEFILE_MIN_BYTES: usize = 0x10c;
const IMAGEFILE_MULTI_OFFSET: usize = 0x128;
const IMAGEFILE_MULTI_STRIDE: usize = 0x38;
const TEXTDRAW_MIN_BYTES: usize = 0x4c;
const MAX_MULTI_IMAGES: usize = 64;
const MAX_PREMULTIPLY_BYTES: usize = 64 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
struct DrawBgOpts {
    size: u32,
    flags: u32,
    clip: RECT,
}
const _: () = assert!(std::mem::size_of::<DrawBgOpts>() == 24);

#[derive(Clone, Copy)]
struct ObjectTheme {
    draw_obj: usize,
    text_obj: usize,
    _flags: u32,
}

static OBJECT_THEMES: LazyLock<Mutex<HashMap<usize, ObjectTheme>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct DcGuard(usize);
impl Drop for DcGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                gdi::DeleteDC(self.0);
            }
        }
    }
}

struct ObjGuard(usize);
impl Drop for ObjGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                gdi::DeleteObject(self.0);
            }
        }
    }
}

unsafe fn read_at<T: Copy>(base: usize, offset: usize) -> Result<T, HRESULT> {
    let addr = base.checked_add(offset).ok_or(E_POINTER)?;
    buffered::input(addr as *const T).map_err(|_| E_POINTER)
}

fn check_readable(base: usize, len: usize) -> Result<(), HRESULT> {
    if base == 0 || !guest_io_accessible(base, len, false) {
        return Err(E_POINTER);
    }
    Ok(())
}

fn get_object_theme(theme: usize) -> Option<ObjectTheme> {
    OBJECT_THEMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&theme)
        .copied()
}

fn register_object_theme(entry: ObjectTheme) -> usize {
    // Disjoint monotonic token range from visual::CLASSES (0x5548_...).
    static NEXT: AtomicUsize = AtomicUsize::new(0x554F_0000_0000_0001);
    let token = NEXT.fetch_add(1, Ordering::Relaxed);
    OBJECT_THEMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(token, entry);
    token
}

#[inline]
fn premultiply_pixel(pixel: u32) -> u32 {
    let a = pixel >> 24;
    if a == 0xff {
        return pixel;
    }
    if a == 0 {
        return 0;
    }
    let rb = (pixel & 0x00ff_00ff)
        .wrapping_mul(a)
        .wrapping_add(0x0080_0080);
    let rb = rb.wrapping_add((rb >> 8) & 0x00ff_00ff);
    let rb = (rb >> 8) & 0x00ff_00ff;
    let g = ((pixel >> 8) & 0xff).wrapping_mul(a).wrapping_add(0x80);
    let g = g.wrapping_add(g >> 8) & 0xff00;
    (a << 24) | rb | g
}

unsafe fn bitmap_dimensions(hbm: usize) -> Option<(i32, i32)> {
    if hbm == 0 {
        return None;
    }
    let mut bm = [0u8; 32];
    if gdi::GetObjectW(hbm, 32, bm.as_mut_ptr()) < 12 {
        return None;
    }
    let w = i32::from_le_bytes([bm[4], bm[5], bm[6], bm[7]]);
    let h = i32::from_le_bytes([bm[8], bm[9], bm[10], bm[11]]);
    if w > 0 && h > 0 {
        Some((w, h))
    } else {
        None
    }
}

unsafe fn premultiply_bitmap(hbm: usize) -> Result<(), HRESULT> {
    let Some((width, height)) = bitmap_dimensions(hbm) else {
        return Ok(());
    };
    let count = (width as usize)
        .checked_mul(height as usize)
        .ok_or(E_OUTOFMEMORY)?;
    let byte_len = count.checked_mul(4).ok_or(E_OUTOFMEMORY)?;
    if byte_len > MAX_PREMULTIPLY_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    let dc = DcGuard(gdi::CreateCompatibleDC(0));
    if dc.0 == 0 {
        return Err(E_FAIL);
    }
    let mut bmi = [0u8; 40];
    bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
    bmi[4..8].copy_from_slice(&width.to_le_bytes());
    bmi[8..12].copy_from_slice(&height.to_le_bytes());
    bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
    bmi[14..16].copy_from_slice(&32u16.to_le_bytes());

    let mut pixels = vec![0u32; count];
    let got = gdi::GetDIBits(
        dc.0,
        hbm,
        0,
        height as u32,
        pixels.as_mut_ptr().cast(),
        bmi.as_mut_ptr(),
        DIB_RGB_COLORS,
    );
    if got <= 0 {
        return Ok(());
    }
    for px in &mut pixels {
        *px = premultiply_pixel(*px);
    }
    gdi::SetDIBits(
        dc.0,
        hbm,
        0,
        height as u32,
        pixels.as_ptr().cast(),
        bmi.as_ptr(),
        DIB_RGB_COLORS,
    );
    Ok(())
}

/// Ordinal `#60` (`CreateThemeDataFromObjects`, `-noname`, RVA `0x5ee60`).
pub(in crate::misc::uxtheme) unsafe extern "win64" fn CreateThemeDataFromObjects(
    p_draw: *const u8,
    p_text: *const u8,
    flags: u32,
) -> usize {
    let draw_addr = p_draw as usize;
    let text_addr = p_text as usize;

    if draw_addr != 0 {
        let bg_type = match read_at::<u32>(draw_addr, 0) {
            Ok(v) => v,
            Err(hr) => {
                teb::set_last_error(hr as u32);
                return 0;
            }
        };
        if bg_type > BT_BORDERFILL {
            // Retail 0x5ee8e..0x5eef2: SetLastError(0) and return NULL.
            teb::set_last_error(0);
            return 0;
        }
        if bg_type == BT_IMAGEFILE {
            if let Err(hr) = check_readable(draw_addr, IMAGEFILE_MIN_BYTES) {
                teb::set_last_error(hr as u32);
                return 0;
            }
            let multi_count = match read_at::<i32>(draw_addr, 0x78) {
                Ok(n) => n,
                Err(hr) => {
                    teb::set_last_error(hr as u32);
                    return 0;
                }
            };
            if multi_count > 0 {
                let count = multi_count as usize;
                if count > MAX_MULTI_IMAGES {
                    teb::set_last_error(E_INVALIDARG as u32);
                    return 0;
                }
                let needed = match count
                    .checked_mul(IMAGEFILE_MULTI_STRIDE)
                    .and_then(|n| n.checked_add(IMAGEFILE_MULTI_OFFSET))
                {
                    Some(n) => n,
                    None => {
                        teb::set_last_error(E_INVALIDARG as u32);
                        return 0;
                    }
                };
                if let Err(hr) = check_readable(draw_addr, needed) {
                    teb::set_last_error(hr as u32);
                    return 0;
                }
            }
            if let Err(hr) = (|| -> Result<(), HRESULT> {
                if read_at::<i32>(draw_addr, 0x28)? != 0 {
                    premultiply_bitmap(read_at::<usize>(draw_addr, 0x08)?)?;
                }
                if read_at::<i32>(draw_addr, 0x108)? != 0 {
                    premultiply_bitmap(read_at::<usize>(draw_addr, 0xe8)?)?;
                }
                if multi_count > 0 {
                    for i in 0..(multi_count as usize) {
                        let off = IMAGEFILE_MULTI_OFFSET + i * IMAGEFILE_MULTI_STRIDE;
                        if read_at::<i32>(draw_addr, off + 0x20)? != 0 {
                            premultiply_bitmap(read_at::<usize>(draw_addr, off)?)?;
                        }
                    }
                }
                Ok(())
            })() {
                teb::set_last_error(hr as u32);
                return 0;
            }
        } else if let Err(hr) = check_readable(draw_addr, BORDERFILL_MIN_BYTES) {
            teb::set_last_error(hr as u32);
            return 0;
        }
    } else if text_addr == 0 {
        // Retail 0x5ee9d..0x5eef2: SetLastError(E_POINTER) and return NULL.
        teb::set_last_error(E_POINTER as u32);
        return 0;
    }

    if text_addr != 0 {
        if let Err(hr) = check_readable(text_addr, TEXTDRAW_MIN_BYTES) {
            teb::set_last_error(hr as u32);
            return 0;
        }
    }

    let handle = register_object_theme(ObjectTheme {
        draw_obj: draw_addr,
        text_obj: text_addr,
        _flags: flags,
    });
    teb::set_last_error(0);
    handle
}

pub(super) fn is_object_theme(theme: usize) -> bool {
    get_object_theme(theme).is_some()
}

pub(super) fn close_object_theme(theme: usize) -> Option<HRESULT> {
    OBJECT_THEMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&theme)
        .map(|_| S_OK)
}

fn select_draw_obj(entry: ObjectTheme, part: i32, state: i32) -> Result<usize, HRESULT> {
    // Retail caches one part (0) and one state (0); negative indices clamp to 0.
    if part > 0 || state > 0 || entry.draw_obj == 0 {
        return Err(E_FAIL);
    }
    Ok(entry.draw_obj)
}

fn select_text_obj(entry: ObjectTheme, part: i32, state: i32) -> Result<usize, HRESULT> {
    if part > 0 || state > 0 || entry.text_obj == 0 {
        return Err(E_FAIL);
    }
    Ok(entry.text_obj)
}

pub(super) unsafe fn adjust_bounds(
    theme: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    out: *mut RECT,
    expand: bool,
) -> Option<HRESULT> {
    let entry = get_object_theme(theme)?;
    let Ok(r) = buffered::input(rect) else {
        return Some(E_POINTER);
    };
    if out.is_null() {
        return Some(E_POINTER);
    }
    let draw = match select_draw_obj(entry, id, state) {
        Ok(d) => d,
        Err(hr) => return Some(hr),
    };
    let bg_type = match read_at::<u32>(draw, 0) {
        Ok(v) => v,
        Err(hr) => return Some(hr),
    };
    let margins_off = match bg_type {
        BT_BORDERFILL => 0x2c,
        BT_IMAGEFILE => 0xbc,
        _ => return Some(E_FAIL),
    };
    let [left, right, top, bottom] = match read_at::<[i32; 4]>(draw, margins_off) {
        Ok(m) => m,
        Err(hr) => return Some(hr),
    };
    let step = |a: i32, b: i32, sub: bool| {
        if sub {
            a.checked_sub(b)
        } else {
            a.checked_add(b)
        }
    };
    let Some(adjusted) = (|| {
        Some(RECT::new(
            step(r.left, left, expand)?,
            step(r.top, top, expand)?,
            step(r.right, right, !expand)?,
            step(r.bottom, bottom, !expand)?,
        ))
    })() else {
        return Some(E_INVALIDARG);
    };
    Some(if buffered::output(out, adjusted) {
        S_OK
    } else {
        E_POINTER
    })
}

pub(super) unsafe fn part_size(
    theme: usize,
    id: i32,
    state: i32,
    size_kind: i32,
    out: *mut [i32; 2],
) -> Option<HRESULT> {
    let entry = get_object_theme(theme)?;
    if out.is_null() {
        return Some(E_POINTER);
    }
    let draw = match select_draw_obj(entry, id, state) {
        Ok(d) => d,
        Err(hr) => return Some(hr),
    };
    let bg_type = match read_at::<u32>(draw, 0) {
        Ok(v) => v,
        Err(hr) => return Some(hr),
    };
    let dims = match bg_type {
        BT_BORDERFILL => {
            let border = match read_at::<i32>(draw, 0x14) {
                Ok(v) => v,
                Err(hr) => return Some(hr),
            };
            match size_kind {
                0 => {
                    let s = border.saturating_mul(2).max(1);
                    [s, s]
                }
                1 => {
                    let s = border.saturating_mul(2).saturating_add(1);
                    [s, s]
                }
                _ => return Some(E_INVALIDARG),
            }
        }
        BT_IMAGEFILE => match size_kind {
            0 => [1, 1],
            1 | 2 => {
                let single_w = match read_at::<i32>(draw, 0x14) {
                    Ok(v) => v,
                    Err(hr) => return Some(hr),
                };
                let single_h = match read_at::<i32>(draw, 0x18) {
                    Ok(v) => v,
                    Err(hr) => return Some(hr),
                };
                if single_w > 0 && single_h > 0 {
                    [single_w, single_h]
                } else {
                    let hbm = match read_at::<usize>(draw, 0x08) {
                        Ok(v) => v,
                        Err(hr) => return Some(hr),
                    };
                    match bitmap_dimensions(hbm) {
                        Some((w, h)) => [w, h],
                        None => [0, 0],
                    }
                }
            }
            _ => return Some(E_INVALIDARG),
        },
        _ => return Some(E_FAIL),
    };
    Some(if buffered::output(out, dims) {
        S_OK
    } else {
        E_POINTER
    })
}

pub(super) unsafe fn is_partially_transparent(theme: usize, id: i32, state: i32) -> Option<BOOL> {
    let entry = get_object_theme(theme)?;
    let draw = match select_draw_obj(entry, id, state) {
        Ok(d) => d,
        Err(hr) => {
            teb::set_last_error(hr as u32);
            return Some(FALSE);
        }
    };
    let bg_type = match read_at::<u32>(draw, 0) {
        Ok(v) => v,
        Err(hr) => {
            teb::set_last_error(hr as u32);
            return Some(FALSE);
        }
    };
    let result = match bg_type {
        BT_BORDERFILL => {
            let (Ok(no_draw), Ok(border_type)) =
                (read_at::<i32>(draw, 0x08), read_at::<i32>(draw, 0x0c))
            else {
                teb::set_last_error(E_POINTER as u32);
                return Some(FALSE);
            };
            (border_type != 0 || no_draw != 0) as BOOL
        }
        BT_IMAGEFILE => {
            let Ok(has_alpha) = read_at::<i32>(draw, 0x28) else {
                teb::set_last_error(E_POINTER as u32);
                return Some(FALSE);
            };
            (has_alpha != 0) as BOOL
        }
        _ => {
            teb::set_last_error(E_FAIL as u32);
            return Some(FALSE);
        }
    };
    teb::set_last_error(0);
    Some(result)
}

unsafe fn fill_solid_rect(dc: usize, rect: RECT, color: u32) -> Result<(), HRESULT> {
    if rect.left >= rect.right || rect.top >= rect.bottom {
        return Ok(());
    }
    let brush = ObjGuard(gdi::CreateSolidBrush(color & 0x00ff_ffff));
    if brush.0 == 0 {
        return Err(E_FAIL);
    }
    if FillRect(dc, &rect, brush.0) == 0 {
        return Err(E_FAIL);
    }
    Ok(())
}

unsafe fn paint_border_fill(
    draw: usize,
    dc: usize,
    bounds: RECT,
    flags: u32,
) -> Result<(), HRESULT> {
    if read_at::<i32>(draw, 0x08)? != 0 {
        return Ok(());
    }
    let border_type = read_at::<i32>(draw, 0x0c)?;
    let border_color = read_at::<u32>(draw, 0x10)?;
    let border_size = read_at::<i32>(draw, 0x14)?;
    let round_w = read_at::<i32>(draw, 0x18)?;
    let round_h = read_at::<i32>(draw, 0x1c)?;
    let fill_type = read_at::<i32>(draw, 0x20)?;
    let fill_color = read_at::<u32>(draw, 0x24)?;

    if fill_type != FILL_SOLID {
        return Err(E_NOTIMPL);
    }
    let draw_border = flags & DTBG_OMITBORDER == 0 && border_size > 0;
    let draw_content = flags & DTBG_OMITCONTENT == 0;

    match border_type {
        BORDER_RECT => {
            if draw_border {
                let left_strip = RECT::new(
                    bounds.left,
                    bounds.top,
                    bounds.left.saturating_add(border_size).min(bounds.right),
                    bounds.bottom,
                );
                let right_strip = RECT::new(
                    bounds.right.saturating_sub(border_size).max(bounds.left),
                    bounds.top,
                    bounds.right,
                    bounds.bottom,
                );
                let top_strip = RECT::new(
                    bounds.left,
                    bounds.top,
                    bounds.right,
                    bounds.top.saturating_add(border_size).min(bounds.bottom),
                );
                let bottom_strip = RECT::new(
                    bounds.left,
                    bounds.bottom.saturating_sub(border_size).max(bounds.top),
                    bounds.right,
                    bounds.bottom,
                );
                for strip in [left_strip, right_strip, top_strip, bottom_strip] {
                    fill_solid_rect(dc, strip, border_color)?;
                }
            }
            if draw_content {
                let inset = border_size.max(0);
                let inner = RECT::new(
                    bounds.left.saturating_add(inset),
                    bounds.top.saturating_add(inset),
                    bounds.right.saturating_sub(inset),
                    bounds.bottom.saturating_sub(inset),
                );
                fill_solid_rect(dc, inner, fill_color)?;
            }
            Ok(())
        }
        BORDER_ROUNDRECT | BORDER_ELLIPSE => {
            if !draw_border && !draw_content {
                return Ok(());
            }
            let pen = ObjGuard(if draw_border {
                gdi::CreatePen(PS_SOLID, border_size, border_color & 0x00ff_ffff)
            } else {
                gdi::CreatePen(PS_NULL, 0, 0)
            });
            if pen.0 == 0 {
                return Err(E_FAIL);
            }
            let owned_brush = if draw_content {
                let b = ObjGuard(gdi::CreateSolidBrush(fill_color & 0x00ff_ffff));
                if b.0 == 0 {
                    return Err(E_FAIL);
                }
                Some(b)
            } else {
                None
            };
            let brush_handle = owned_brush
                .as_ref()
                .map_or_else(|| gdi::GetStockObject(NULL_BRUSH), |b| b.0);
            let old_pen = gdi::SelectObject(dc, pen.0);
            let old_brush = gdi::SelectObject(dc, brush_handle);
            let ok = if border_type == BORDER_ROUNDRECT {
                gdi::RoundRect(
                    dc,
                    bounds.left,
                    bounds.top,
                    bounds.right,
                    bounds.bottom,
                    round_w,
                    round_h,
                )
            } else {
                gdi::Ellipse(dc, bounds.left, bounds.top, bounds.right, bounds.bottom)
            };
            gdi::SelectObject(dc, old_brush);
            gdi::SelectObject(dc, old_pen);
            if ok != FALSE {
                Ok(())
            } else {
                Err(E_FAIL)
            }
        }
        _ => Err(E_NOTIMPL),
    }
}

unsafe fn paint_image_file(draw: usize, dc: usize, bounds: RECT) -> Result<(), HRESULT> {
    let dst_w = bounds.right.checked_sub(bounds.left).ok_or(E_INVALIDARG)?;
    let dst_h = bounds.bottom.checked_sub(bounds.top).ok_or(E_INVALIDARG)?;
    if dst_w < 0 || dst_h < 0 {
        return Err(E_INVALIDARG);
    }
    if dst_w == 0 || dst_h == 0 {
        return Ok(());
    }
    let hbm = read_at::<usize>(draw, 0x08)?;
    let has_alpha = read_at::<i32>(draw, 0x28)? != 0;
    let Some((src_w, src_h)) = bitmap_dimensions(hbm) else {
        return Err(E_FAIL);
    };
    let src_dc = DcGuard(gdi::CreateCompatibleDC(dc));
    if src_dc.0 == 0 {
        return Err(E_FAIL);
    }
    let old = gdi::SelectObject(src_dc.0, hbm);
    let ok = if has_alpha {
        gdi::GdiAlphaBlend(
            dc,
            bounds.left,
            bounds.top,
            dst_w,
            dst_h,
            src_dc.0,
            0,
            0,
            src_w,
            src_h,
            AC_SRC_OVER_ALPHA,
        )
    } else {
        gdi::StretchBlt(
            dc,
            bounds.left,
            bounds.top,
            dst_w,
            dst_h,
            src_dc.0,
            0,
            0,
            src_w,
            src_h,
            SRCCOPY,
        )
    };
    gdi::SelectObject(src_dc.0, old);
    if ok != FALSE {
        Ok(())
    } else {
        Err(E_FAIL)
    }
}

unsafe fn paint_background(
    entry: ObjectTheme,
    dc: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    flags: u32,
    clip: Option<RECT>,
) -> HRESULT {
    if dc == 0 || gdi::GetCurrentObject(dc, 7) == 0 {
        return E_HANDLE;
    }
    let Ok(bounds) = buffered::input(rect) else {
        return E_POINTER;
    };
    let draw = match select_draw_obj(entry, id, state) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let bg_type = match read_at::<u32>(draw, 0) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let run = || match bg_type {
        BT_BORDERFILL => paint_border_fill(draw, dc, bounds, flags),
        BT_IMAGEFILE => paint_image_file(draw, dc, bounds),
        _ => Err(E_FAIL),
    };

    let Some(c) = clip else {
        return run().err().unwrap_or(S_OK);
    };
    let saved = gdi::SaveDC(dc);
    if saved == 0 {
        return E_HANDLE;
    }
    let hr = if gdi::IntersectClipRect(dc, c.left, c.top, c.right, c.bottom) == 0 {
        E_FAIL
    } else {
        run().err().unwrap_or(S_OK)
    };
    if gdi::RestoreDC(dc, saved) == FALSE {
        E_FAIL
    } else {
        hr
    }
}

pub(super) unsafe fn draw_background(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    clip: *const RECT,
) -> Option<HRESULT> {
    let entry = get_object_theme(theme)?;
    let clip = if clip.is_null() {
        None
    } else {
        match buffered::input(clip) {
            Ok(r) => Some(r),
            Err(_) => return Some(E_POINTER),
        }
    };
    Some(paint_background(entry, dc, id, state, rect, 0, clip))
}

pub(super) unsafe fn draw_background_ex(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    rect: *const RECT,
    options: *const u8,
) -> Option<HRESULT> {
    let entry = get_object_theme(theme)?;
    let (flags, clip) = if options.is_null() {
        (0, None)
    } else {
        let Ok(size) = buffered::input(options.cast::<u32>()) else {
            return Some(E_POINTER);
        };
        if size != std::mem::size_of::<DrawBgOpts>() as u32 {
            return Some(E_INVALIDARG);
        }
        let Ok(opts) = buffered::input(options.cast::<DrawBgOpts>()) else {
            return Some(E_POINTER);
        };
        if opts.flags & !DTBG_VALID_MASK != 0 {
            return Some(E_INVALIDARG);
        }
        if opts.flags & DTBG_COMPUTINGREGION != 0 {
            return Some(E_NOTIMPL);
        }
        (
            opts.flags,
            (opts.flags & DTBG_CLIPRECT != 0).then_some(opts.clip),
        )
    };
    Some(paint_background(entry, dc, id, state, rect, flags, clip))
}

unsafe fn read_text_units(text: LPCWSTR, count: i32) -> Result<Vec<u16>, HRESULT> {
    if text.is_null() {
        return Err(E_POINTER);
    }
    if count == -1 {
        return visual::read_units(text, DEFAULT_MAX_STR_LEN);
    }
    let n = usize::try_from(count).map_err(|_| E_INVALIDARG)?;
    if n > DEFAULT_MAX_STR_LEN {
        return Err(E_INVALIDARG);
    }
    let byte_len = n.checked_mul(2).ok_or(E_INVALIDARG)?;
    if !guest_io_accessible(text as usize, byte_len, false) {
        return Err(E_POINTER);
    }
    let mut units = vec![0u16; n];
    let bytes = std::slice::from_raw_parts_mut(units.as_mut_ptr().cast::<u8>(), byte_len);
    read_guest_io_bytes(text.cast(), bytes).map_err(|_| E_POINTER)?;
    Ok(units)
}

unsafe fn paint_text(
    entry: ObjectTheme,
    dc: usize,
    id: i32,
    state: i32,
    text: LPCWSTR,
    count: i32,
    flags: u32,
    rect: *mut RECT,
    color_override: Option<u32>,
    write_rect: bool,
) -> HRESULT {
    if dc == 0 || gdi::GetCurrentObject(dc, 7) == 0 {
        return E_HANDLE;
    }
    let Ok(mut bounds) = buffered::input(rect.cast_const()) else {
        return E_POINTER;
    };
    let units = match read_text_units(text, count) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let text_obj = match select_text_obj(entry, id, state) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let base_color = match read_at::<u32>(text_obj, 0x04) {
        Ok(c) => c,
        Err(hr) => return hr,
    };
    let color = color_override.unwrap_or(base_color) & 0x00ff_ffff;
    let old_color = gdi::SetTextColor(dc, color);
    let old_mode = gdi::SetBkMode(dc, TRANSPARENT_MODE);
    let draw_flags = (flags & !DT_MODIFYSTRING) | if write_rect { DT_CALCRECT } else { 0 };
    let drawn = if units.is_empty() {
        1
    } else {
        DrawTextW(
            dc,
            units.as_ptr(),
            units.len() as i32,
            &mut bounds,
            draw_flags,
        )
    };
    gdi::SetBkMode(dc, old_mode);
    gdi::SetTextColor(dc, old_color);
    if drawn == 0 {
        return E_FAIL;
    }
    if write_rect && !buffered::output(rect, bounds) {
        return E_POINTER;
    }
    S_OK
}

pub(super) unsafe fn draw_text(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    text: LPCWSTR,
    count: i32,
    flags: u32,
    _flags2: u32,
    rect: *const RECT,
) -> Option<HRESULT> {
    let entry = get_object_theme(theme)?;
    Some(paint_text(
        entry,
        dc,
        id,
        state,
        text,
        count,
        flags,
        rect.cast_mut(),
        None,
        false,
    ))
}

pub(super) unsafe fn draw_text_ex(
    theme: usize,
    dc: usize,
    id: i32,
    state: i32,
    text: LPCWSTR,
    count: i32,
    flags: u32,
    rect: *mut RECT,
    raw_options: *const u8,
) -> Option<HRESULT> {
    let entry = get_object_theme(theme)?;
    let (color_override, calc) = if raw_options.is_null() {
        (None, flags & DT_CALCRECT != 0)
    } else {
        let Ok(cb_size) = buffered::input(raw_options.cast::<u32>()) else {
            return Some(E_POINTER);
        };
        // Retail DrawThemeTextEx (0x2f80a): accepts 0x38..=0x48 (sizeof DTTOPTS == 72).
        if !(0x38..=0x48).contains(&cb_size) {
            return Some(E_INVALIDARG);
        }
        let Ok(dtt_flags) = read_at::<u32>(raw_options as usize, 0x04) else {
            return Some(E_POINTER);
        };
        let color = if dtt_flags & DTT_TEXTCOLOR != 0 {
            match read_at::<u32>(raw_options as usize, 0x08) {
                Ok(c) => Some(c),
                Err(hr) => return Some(hr),
            }
        } else {
            None
        };
        (
            color,
            flags & DT_CALCRECT != 0 || dtt_flags & DTT_CALCRECT != 0,
        )
    };
    Some(paint_text(
        entry,
        dc,
        id,
        state,
        text,
        count,
        flags,
        rect,
        color_override,
        calc,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::uxtheme;
    use crate::strings::to_wide_z;

    fn put_u32(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn put_i32(buf: &mut [u8], off: usize, val: i32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn put_usize(buf: &mut [u8], off: usize, val: usize) {
        buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
    }

    unsafe fn make_dib(width: i32, height: i32) -> (usize, *mut u32) {
        let mut bmi = [0u8; 40];
        bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
        bmi[4..8].copy_from_slice(&width.to_le_bytes());
        bmi[8..12].copy_from_slice(&(-height).to_le_bytes());
        bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
        bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbm = gdi::CreateDIBSection(
            0,
            bmi.as_ptr(),
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        assert_ne!(hbm, 0);
        assert!(!bits.is_null());
        (hbm, bits.cast::<u32>())
    }

    #[test]
    fn ordinal_60_is_noname_only_and_validates_inputs() {
        assert_eq!(
            crate::lookup_ordinal("uxtheme.dll", 60),
            Some(CreateThemeDataFromObjects as *const ())
        );
        assert_eq!(
            crate::lookup("uxtheme.dll", "CreateThemeDataFromObjects"),
            None
        );
        assert_eq!(crate::lookup("uxtheme.dll", "#60"), None);

        unsafe {
            teb::set_last_error(0x1234);
            assert_eq!(
                CreateThemeDataFromObjects(std::ptr::null(), std::ptr::null(), 0),
                0
            );
            assert_eq!(teb::last_error(), E_POINTER as u32);

            let mut bad = [0u8; 0x40];
            put_u32(&mut bad, 0x00, 2); // BT_NONE (> 1)
            teb::set_last_error(0x1234);
            assert_eq!(
                CreateThemeDataFromObjects(bad.as_ptr(), std::ptr::null(), 0),
                0
            );
            assert_eq!(teb::last_error(), 0);

            put_u32(&mut bad, 0x00, 99);
            teb::set_last_error(0x5678);
            assert_eq!(
                CreateThemeDataFromObjects(bad.as_ptr(), std::ptr::null(), 0),
                0
            );
            assert_eq!(teb::last_error(), 0);

            // Inaccessible non-null pointers fail cleanly with E_POINTER.
            assert_eq!(
                CreateThemeDataFromObjects(0x1000 as *const u8, std::ptr::null(), 0),
                0
            );
            assert_eq!(teb::last_error(), E_POINTER as u32);
            assert_eq!(
                CreateThemeDataFromObjects(std::ptr::null(), 0x1000 as *const u8, 0),
                0
            );
            assert_eq!(teb::last_error(), E_POINTER as u32);
        }
    }

    #[test]
    fn border_fill_object_draws_measures_and_closes_cleanly() {
        unsafe {
            // Place CBorderFill at an unaligned (+1) address to exercise unaligned reads.
            let mut backing = [0u8; 0x41];
            let obj = &mut backing[1..];
            put_u32(obj, 0x00, BT_BORDERFILL);
            put_i32(obj, 0x08, 0); // _fNoDraw = FALSE
            put_i32(obj, 0x0c, BORDER_RECT);
            put_u32(obj, 0x10, 0x0011_2233); // _crBorder (COLORREF)
            put_i32(obj, 0x14, 2); // _iBorderSize
            put_i32(obj, 0x20, FILL_SOLID);
            put_u32(obj, 0x24, 0x00AA_BBCC); // _crFill
            put_i32(obj, 0x2c, 3); // cxLeftWidth
            put_i32(obj, 0x30, 4); // cxRightWidth
            put_i32(obj, 0x34, 5); // cyTopHeight
            put_i32(obj, 0x38, 6); // cyBottomHeight

            let snapshot = backing;
            let theme = CreateThemeDataFromObjects(backing.as_ptr().add(1), std::ptr::null(), 0);
            assert_ne!(theme, 0);
            assert_eq!(teb::last_error(), 0);

            // Content rect & extent use verified +0x2c MARGINS.
            let bounds = RECT::new(10, 20, 50, 70);
            let mut content = RECT::default();
            assert_eq!(
                uxtheme::GetThemeBackgroundContentRect(theme, 0, 0, 0, &bounds, &mut content),
                S_OK
            );
            assert_eq!(content, RECT::new(13, 25, 46, 64));

            let mut extent = RECT::default();
            assert_eq!(
                uxtheme::GetThemeBackgroundExtent(theme, 0, -1, -1, &content, &mut extent),
                S_OK
            );
            assert_eq!(extent, bounds);

            // Part > 0 or state > 0 fails with E_FAIL.
            assert_eq!(
                uxtheme::GetThemeBackgroundContentRect(theme, 0, 1, 0, &bounds, &mut content),
                E_FAIL
            );
            assert_eq!(uxtheme::IsThemePartDefined(theme, 1, 0), FALSE);
            assert_eq!(teb::last_error(), 0);

            // GetThemePartSize matches retail CBorderFill::GetPartSize (0x4c1b4).
            let mut sz = [0i32; 2];
            assert_eq!(
                uxtheme::GetThemePartSize(theme, 0, 0, 0, std::ptr::null(), 0, &mut sz),
                S_OK
            );
            assert_eq!(sz, [4, 4]);
            assert_eq!(
                uxtheme::GetThemePartSize(theme, 0, 0, 0, std::ptr::null(), 1, &mut sz),
                S_OK
            );
            assert_eq!(sz, [5, 5]);
            assert_eq!(
                uxtheme::GetThemePartSize(theme, 0, 0, 0, std::ptr::null(), 2, &mut sz),
                E_INVALIDARG
            );

            // Transparency: opaque BT_RECT is FALSE; _fNoDraw != 0 or BT_ROUNDRECT is TRUE.
            assert_eq!(
                uxtheme::IsThemeBackgroundPartiallyTransparent(theme, 0, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), 0);
            put_i32(&mut backing[1..], 0x0c, BORDER_ROUNDRECT);
            assert_eq!(
                uxtheme::IsThemeBackgroundPartiallyTransparent(theme, 0, 0),
                TRUE
            );
            put_i32(&mut backing[1..], 0x0c, BORDER_RECT);

            // Draw onto a 16x16 DIB DC and verify border + fill pixels.
            let dc = DcGuard(gdi::CreateCompatibleDC(0));
            let (hbm, _bits) = make_dib(16, 16);
            let hbm_guard = ObjGuard(hbm);
            let old = gdi::SelectObject(dc.0, hbm_guard.0);
            let dst = RECT::new(0, 0, 10, 10);
            assert_eq!(
                uxtheme::DrawThemeBackground(
                    theme,
                    dc.0,
                    0,
                    0,
                    (&dst as *const RECT).cast(),
                    std::ptr::null()
                ),
                S_OK
            );
            assert_eq!(gdi::GetPixel(dc.0, 0, 0), 0x0011_2233);
            assert_eq!(gdi::GetPixel(dc.0, 5, 5), 0x00AA_BBCC);

            // DTBG_OMITBORDER leaves border pixels untouched while filling interior.
            let opts = DrawBgOpts {
                size: 24,
                flags: DTBG_OMITBORDER | DTBG_CLIPRECT,
                clip: RECT::new(2, 2, 8, 8),
            };
            put_u32(&mut backing[1..], 0x24, 0x0044_5566);
            assert_eq!(
                uxtheme::DrawThemeBackgroundEx(
                    theme,
                    dc.0,
                    0,
                    0,
                    &dst,
                    (&opts as *const DrawBgOpts).cast()
                ),
                S_OK
            );
            assert_eq!(gdi::GetPixel(dc.0, 0, 0), 0x0011_2233);
            assert_eq!(gdi::GetPixel(dc.0, 4, 4), 0x0044_5566);

            // _fNoDraw != 0 suppresses drawing and reports partial transparency.
            put_i32(&mut backing[1..], 0x08, 1);
            put_u32(&mut backing[1..], 0x24, 0x00FF_00FF);
            assert_eq!(
                uxtheme::IsThemeBackgroundPartiallyTransparent(theme, 0, 0),
                TRUE
            );
            assert_eq!(
                uxtheme::DrawThemeBackground(
                    theme,
                    dc.0,
                    0,
                    0,
                    (&dst as *const RECT).cast(),
                    std::ptr::null()
                ),
                S_OK
            );
            assert_eq!(gdi::GetPixel(dc.0, 4, 4), 0x0044_5566);
            put_i32(&mut backing[1..], 0x08, 0);

            // Invalid DrawThemeBackgroundEx options fail cleanly.
            let bad_opts = DrawBgOpts {
                size: 16,
                flags: 0,
                clip: dst,
            };
            assert_eq!(
                uxtheme::DrawThemeBackgroundEx(
                    theme,
                    dc.0,
                    0,
                    0,
                    &dst,
                    (&bad_opts as *const DrawBgOpts).cast()
                ),
                E_INVALIDARG
            );

            // No text object attached -> DrawThemeText fails with E_FAIL.
            let text = to_wide_z("Hi");
            assert_eq!(
                uxtheme::DrawThemeText(theme, dc.0, 0, 0, text.as_ptr(), -1, 0, 0, &dst),
                E_FAIL
            );

            // OpenThemeFileFromData (#17) rejects object-backed handles (no theme file).
            let mut file_handle = 0usize;
            assert_eq!(
                visual::files::OpenThemeFileFromData(theme, &mut file_handle),
                E_HANDLE
            );

            gdi::SelectObject(dc.0, old);
            assert_eq!(uxtheme::CloseThemeData(theme), S_OK);
            assert_eq!(uxtheme::CloseThemeData(theme), E_HANDLE);
            // Caller buffer remains intact (except our deliberate fill_color edit).
            put_u32(&mut backing[1..], 0x24, 0x00AA_BBCC);
            assert_eq!(backing, snapshot);
        }
    }

    #[test]
    fn image_file_object_premultiplies_alpha_and_blits() {
        unsafe {
            let (hbm_main, main_bits) = make_dib(4, 1);
            let _main_guard = ObjGuard(hbm_main);
            main_bits.add(0).write_unaligned(0x80_FF_80_40); // A=128 -> R=128, G=64, B=32
            main_bits.add(1).write_unaligned(0x00_FF_AA_55); // A=0 -> 0
            main_bits.add(2).write_unaligned(0xFF_12_34_56); // A=255 -> unchanged
            main_bits.add(3).write_unaligned(0x40_FF_00_80); // A=64 -> R=64, G=0, B=32

            let (hbm_multi, multi_bits) = make_dib(1, 1);
            let _multi_guard = ObjGuard(hbm_multi);
            multi_bits.write_unaligned(0x80_FF_FF_FF); // A=128 -> 0x80808080

            let mut img = vec![0u8; IMAGEFILE_MULTI_OFFSET + IMAGEFILE_MULTI_STRIDE];
            put_u32(&mut img, 0x00, BT_IMAGEFILE);
            put_usize(&mut img, 0x08, hbm_main);
            put_i32(&mut img, 0x14, 4);
            put_i32(&mut img, 0x18, 1);
            put_i32(&mut img, 0x28, 1); // _fSourceHasAlpha = TRUE
            put_i32(&mut img, 0x78, 1); // _iMultiImageCount = 1
            put_i32(&mut img, 0xbc, 1); // _ContentMargins
            put_i32(&mut img, 0xc0, 2);
            put_i32(&mut img, 0xc4, 3);
            put_i32(&mut img, 0xc8, 4);
            put_usize(&mut img, IMAGEFILE_MULTI_OFFSET, hbm_multi);
            put_i32(&mut img, IMAGEFILE_MULTI_OFFSET + 0x20, 1);

            let theme = CreateThemeDataFromObjects(img.as_ptr(), std::ptr::null(), 0);
            assert_ne!(theme, 0);
            assert_eq!(teb::last_error(), 0);

            assert_eq!(main_bits.add(0).read_unaligned(), 0x80_80_40_20);
            assert_eq!(main_bits.add(1).read_unaligned(), 0x00_00_00_00);
            assert_eq!(main_bits.add(2).read_unaligned(), 0xFF_12_34_56);
            assert_eq!(main_bits.add(3).read_unaligned(), 0x40_40_00_20);
            assert_eq!(multi_bits.read_unaligned(), 0x80_80_80_80);

            assert_eq!(
                uxtheme::IsThemeBackgroundPartiallyTransparent(theme, 0, 0),
                TRUE
            );
            let mut sz = [0i32; 2];
            assert_eq!(
                uxtheme::GetThemePartSize(theme, 0, 0, 0, std::ptr::null(), 1, &mut sz),
                S_OK
            );
            assert_eq!(sz, [4, 1]);

            let bounds = RECT::new(0, 0, 20, 20);
            let mut content = RECT::default();
            assert_eq!(
                uxtheme::GetThemeBackgroundContentRect(theme, 0, 0, 0, &bounds, &mut content),
                S_OK
            );
            assert_eq!(content, RECT::new(1, 3, 18, 16));

            // Blit opaque pixel (index 2: BGRA = 56, 34, 12, FF -> COLORREF 0x00563412) onto DC.
            let dst_dc = DcGuard(gdi::CreateCompatibleDC(0));
            let (dst_hbm, _dst_bits) = make_dib(4, 1);
            let dst_guard = ObjGuard(dst_hbm);
            let old = gdi::SelectObject(dst_dc.0, dst_guard.0);
            let dst_rc = RECT::new(0, 0, 4, 1);
            assert_eq!(
                uxtheme::DrawThemeBackground(
                    theme,
                    dst_dc.0,
                    0,
                    0,
                    (&dst_rc as *const RECT).cast(),
                    std::ptr::null()
                ),
                S_OK
            );
            assert_eq!(gdi::GetPixel(dst_dc.0, 2, 0), 0x0056_3412);
            gdi::SelectObject(dst_dc.0, old);

            // Excessive multi-image count fails cleanly with E_INVALIDARG.
            put_i32(&mut img, 0x78, (MAX_MULTI_IMAGES + 1) as i32);
            assert_eq!(
                CreateThemeDataFromObjects(img.as_ptr(), std::ptr::null(), 0),
                0
            );
            assert_eq!(teb::last_error(), E_INVALIDARG as u32);

            assert_eq!(uxtheme::CloseThemeData(theme), S_OK);
        }
    }

    #[test]
    fn text_object_draws_and_measures_with_dtt_overrides() {
        unsafe {
            let mut text_obj = [0u8; 0x50];
            put_u32(&mut text_obj, 0x04, 0x0022_4466); // _crText

            let theme = CreateThemeDataFromObjects(std::ptr::null(), text_obj.as_ptr(), 0);
            assert_ne!(theme, 0);
            assert_eq!(teb::last_error(), 0);

            let dc = DcGuard(gdi::CreateCompatibleDC(0));
            let (hbm, _bits) = make_dib(64, 32);
            let hbm_guard = ObjGuard(hbm);
            let old = gdi::SelectObject(dc.0, hbm_guard.0);

            // No draw object -> DrawThemeBackground fails with E_FAIL.
            let mut rc = RECT::new(0, 0, 64, 32);
            assert_eq!(
                uxtheme::DrawThemeBackground(
                    theme,
                    dc.0,
                    0,
                    0,
                    (&rc as *const RECT).cast(),
                    std::ptr::null()
                ),
                E_FAIL
            );

            let label = to_wide_z("Test");
            assert_eq!(
                uxtheme::DrawThemeText(theme, dc.0, 0, 0, label.as_ptr(), -1, 0, 0, &rc),
                S_OK
            );

            let mut dtt = [0u8; 72];
            put_u32(&mut dtt, 0x00, 72);
            put_u32(&mut dtt, 0x04, DTT_TEXTCOLOR | DTT_CALCRECT);
            put_u32(&mut dtt, 0x08, 0x0000_00FF);
            rc = RECT::new(0, 0, 0, 0);
            assert_eq!(
                uxtheme::DrawThemeTextEx(
                    theme,
                    dc.0,
                    0,
                    0,
                    label.as_ptr(),
                    -1,
                    0,
                    &mut rc,
                    dtt.as_ptr()
                ),
                S_OK
            );
            assert!(rc.right > 0 && rc.bottom > 0);

            // Bad DTTOPTS cbSize -> E_INVALIDARG; part > 0 -> E_FAIL.
            put_u32(&mut dtt, 0x00, 8);
            assert_eq!(
                uxtheme::DrawThemeTextEx(
                    theme,
                    dc.0,
                    0,
                    0,
                    label.as_ptr(),
                    -1,
                    0,
                    &mut rc,
                    dtt.as_ptr()
                ),
                E_INVALIDARG
            );
            assert_eq!(
                uxtheme::DrawThemeText(theme, dc.0, 1, 0, label.as_ptr(), -1, 0, 0, &rc),
                E_FAIL
            );

            gdi::SelectObject(dc.0, old);
            assert_eq!(uxtheme::CloseThemeData(theme), S_OK);
        }
    }
}
