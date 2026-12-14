//! Verified Win64 `NtUserGetOemBitmapSize` and `NtUserBitBltSysBmp` OEM bitmap
//! syscalls (`user_more::oem_bitmaps`).
//!
//! # Primary sources
//! - System Informer (`phnt/include/ntuser.h` lines 24977 & 27498, MIT/CC0)
//!   with live Windows 10/11 x64 validation remarks:
//!   - `NtUserGetOemBitmapSize(_In_ ULONG OemBitmapIndex, _Out_ PSIZE Size)`
//!     returns an 8-byte `SIZE` for indices `0..=92`; `>= 93` fails with
//!     `ERROR_INVALID_PARAMETER`.
//!   - `NtUserBitBltSysBmp(_In_ HDC Hdc, _In_ LONG X, _In_ LONG Y,
//!     _In_ ULONG OemBitmapIndex, _In_ LONG Rop)` draws OEM bitmap `0..=92`
//!     into `Hdc` at `(X, Y)`; `>= 93` fails with `ERROR_INVALID_PARAMETER`.
//! - ReactOS (`win32ss/include/ntuser.h`, `OBI_TYPES` / `OBI_CTYPES = 93`,
//!   `OBI_CLOSE = 0`, `OBI_UPARROW = 46`, `OBI_DNARROW = 50`,
//!   `OBI_MNARROW = 62`, GPL/LGPL).

use crate::misc::gdi32::{self, SIZE as GdiSize};
use crate::types::*;
use crate::user32::{guest, misc as u32_misc, window};
use std::ffi::c_void;
use std::ptr::null_mut;

const OBI_CTYPES: u32 = 93;
const OBJ_DC: u32 = 3;
const OBJ_MEMDC: u32 = 10;

const SM_CXVSCROLL: i32 = 2;
const SM_CYHSCROLL: i32 = 3;
const SM_CXSIZE: i32 = 30;
const SM_CYSIZE: i32 = 31;
const SM_CXSMSIZE: i32 = 52;
const SM_CYSMSIZE: i32 = 53;
const SM_CXMENUCHECK: i32 = 71;
const SM_CYMENUCHECK: i32 = 72;

fn fail_bool(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

unsafe fn current_dpi() -> u32 {
    let ctx = u32_misc::GetThreadDpiAwarenessContext();
    let d = u32_misc::GetDpiFromDpiAwarenessContext(ctx);
    if d >= 48 {
        d
    } else {
        window::dpi().max(96)
    }
}

fn scale_96(base: i32, dpi: u32) -> i32 {
    ((i64::from(base) * i64::from(dpi) + 48) / 96).max(1) as i32
}

/// Returns the DPI-scaled `(cx, cy)` dimensions for OEM bitmap index `0..=92`
/// (`OBI_*` table in `tagSERVERINFO::oembmi[93]`).
unsafe fn oem_bitmap_dims(index: u32, dpi: u32) -> (i32, i32) {
    match index {
        // 0..=27: standard caption buttons (close, reduce, zoom, restore, help,
        // active/pushed/disabled variants).
        0..=27 => (
            u32_misc::GetSystemMetricsForDpi(SM_CXSIZE, dpi).max(scale_96(18, dpi)),
            u32_misc::GetSystemMetricsForDpi(SM_CYSIZE, dpi).max(scale_96(18, dpi)),
        ),
        // 28..=45: small caption buttons & MDI controls.
        28..=45 => (
            u32_misc::GetSystemMetricsForDpi(SM_CXSMSIZE, dpi).max(scale_96(15, dpi)),
            u32_misc::GetSystemMetricsForDpi(SM_CYSMSIZE, dpi).max(scale_96(15, dpi)),
        ),
        // 46..=61: scrollbar arrows (OBI_UPARROW..OBI_RGARROW* / combo / grip).
        46..=61 => (
            u32_misc::GetSystemMetricsForDpi(SM_CXVSCROLL, dpi).max(scale_96(16, dpi)),
            u32_misc::GetSystemMetricsForDpi(SM_CYHSCROLL, dpi).max(scale_96(16, dpi)),
        ),
        // 62..=77: menu arrows, checkmarks, bullets, radio/checkbox glyphs.
        62..=77 => (
            u32_misc::GetSystemMetricsForDpi(SM_CXMENUCHECK, dpi).max(scale_96(13, dpi)),
            u32_misc::GetSystemMetricsForDpi(SM_CYMENUCHECK, dpi).max(scale_96(13, dpi)),
        ),
        // 78..=92: sizebox grips and secondary UI glyphs.
        _ => (scale_96(16, dpi), scale_96(16, dpi)),
    }
}

#[derive(Clone, Copy)]
enum GlyphKind {
    Close,
    Minimize,
    Maximize,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Check,
    BoxFrame,
}

fn glyph_for_index(index: u32) -> GlyphKind {
    match index {
        0..=3 | 28..=31 => GlyphKind::Close,
        4..=7 | 32..=35 => GlyphKind::Minimize,
        8..=15 | 36..=45 => GlyphKind::Maximize,
        46..=49 => GlyphKind::ArrowUp,
        50..=53 => GlyphKind::ArrowDown,
        54..=57 => GlyphKind::ArrowRight,
        58..=61 => GlyphKind::ArrowLeft,
        62..=65 => GlyphKind::ArrowRight, // OBI_MNARROW
        66..=77 => GlyphKind::Check,
        _ => GlyphKind::BoxFrame,
    }
}

fn render_oem_glyph(index: u32, w: usize, h: usize, bgra: &mut [u8]) {
    // Classic system face background (#D4D0C8) with dark ink (#101010) glyph.
    let face = [0xC8u8, 0xD0, 0xD4, 0xFF];
    let hi = [0xFFu8, 0xFF, 0xFF, 0xFF];
    let sh = [0x80u8, 0x80, 0x80, 0xFF];
    let ink = [0x10u8, 0x10, 0x10, 0xFF];

    let mut set_px = |x: usize, y: usize, color: [u8; 4]| {
        if x < w && y < h {
            let off = (y * w + x) * 4;
            bgra[off..off + 4].copy_from_slice(&color);
        }
    };

    for y in 0..h {
        for x in 0..w {
            let color = if x == 0 || y == 0 {
                hi
            } else if x + 1 == w || y + 1 == h {
                sh
            } else {
                face
            };
            set_px(x, y, color);
        }
    }

    let kind = glyph_for_index(index);
    let pad = (w.min(h) / 4).max(2);
    let x0 = pad;
    let x1 = w.saturating_sub(pad + 1).max(x0);
    let y0 = pad;
    let y1 = h.saturating_sub(pad + 1).max(y0);
    let cx = w / 2;
    let cy = h / 2;

    match kind {
        GlyphKind::Close => {
            let span = (x1 - x0).min(y1 - y0);
            for i in 0..=span {
                set_px(x0 + i, y0 + i, ink);
                set_px(x0 + i + 1, y0 + i, ink);
                set_px(x0 + span - i, y0 + i, ink);
                set_px((x0 + span - i).saturating_sub(1), y0 + i, ink);
            }
        }
        GlyphKind::Minimize => {
            let row = y1.saturating_sub(1);
            for x in x0..=x1 {
                set_px(x, row, ink);
                set_px(x, row.saturating_add(1), ink);
            }
        }
        GlyphKind::Maximize | GlyphKind::BoxFrame => {
            for x in x0..=x1 {
                set_px(x, y0, ink);
                set_px(x, y0 + 1, ink);
                set_px(x, y1, ink);
            }
            for y in y0..=y1 {
                set_px(x0, y, ink);
                set_px(x1, y, ink);
            }
        }
        GlyphKind::ArrowUp => {
            let rows = (y1 - y0).max(1);
            for r in 0..=rows {
                let half = r * (x1 - x0) / (2 * rows);
                for x in cx.saturating_sub(half)..=(cx + half).min(x1) {
                    set_px(x, y0 + r, ink);
                }
            }
        }
        GlyphKind::ArrowDown => {
            let rows = (y1 - y0).max(1);
            for r in 0..=rows {
                let half = (rows - r) * (x1 - x0) / (2 * rows);
                for x in cx.saturating_sub(half)..=(cx + half).min(x1) {
                    set_px(x, y0 + r, ink);
                }
            }
        }
        GlyphKind::ArrowRight => {
            let cols = (x1 - x0).max(1);
            for c in 0..=cols {
                let half = (cols - c) * (y1 - y0) / (2 * cols);
                for y in cy.saturating_sub(half)..=(cy + half).min(y1) {
                    set_px(x0 + c, y, ink);
                }
            }
        }
        GlyphKind::ArrowLeft => {
            let cols = (x1 - x0).max(1);
            for c in 0..=cols {
                let half = c * (y1 - y0) / (2 * cols);
                for y in cy.saturating_sub(half)..=(cy + half).min(y1) {
                    set_px(x0 + c, y, ink);
                }
            }
        }
        GlyphKind::Check => {
            let mid_x = x0 + (x1 - x0) / 3;
            for x in x0..=mid_x {
                let dy = x - x0;
                let y = (cy + dy).min(y1);
                set_px(x, y, ink);
                set_px(x, y.saturating_sub(1), ink);
            }
            for x in mid_x..=x1 {
                let dy = x - mid_x;
                let y = y1.saturating_sub(dy).max(y0);
                set_px(x, y, ink);
                set_px(x, y.saturating_sub(1), ink);
            }
        }
    }
}

/// Returns the current-thread DPI-scaled dimensions of OEM system bitmap
/// `index` (`0..=92`) in an 8-byte `SIZE` struct.
pub unsafe extern "win64" fn NtUserGetOemBitmapSize(index: u32, size: *mut GdiSize) -> BOOL {
    if index >= OBI_CTYPES || size.is_null() {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::valid(size as usize, std::mem::size_of::<GdiSize>(), true) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    let dpi = current_dpi();
    let (cx, cy) = oem_bitmap_dims(index, dpi);
    size.write_unaligned(GdiSize { cx, cy });
    if cx > 0 && cy > 0 {
        TRUE
    } else {
        FALSE
    }
}

/// Renders and blits OEM system bitmap `index` (`0..=92`) into `hdc` at
/// `(x, y)` with raster operation `rop` (Win10/11 5-arg `NtUserBitBltSysBmp`).
pub unsafe extern "win64" fn NtUserBitBltSysBmp(
    hdc: usize,
    x: i32,
    y: i32,
    index: u32,
    rop: i32,
) -> BOOL {
    if index >= OBI_CTYPES {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let obj_type = gdi32::GetObjectType(hdc);
    if obj_type != OBJ_DC && obj_type != OBJ_MEMDC {
        return fail_bool(err::ERROR_INVALID_HANDLE);
    }
    let dpi = current_dpi();
    let (cx, cy) = oem_bitmap_dims(index, dpi);
    if cx <= 0 || cy <= 0 {
        return FALSE;
    }

    let mem_dc = gdi32::CreateCompatibleDC(hdc);
    if mem_dc == 0 {
        return FALSE;
    }
    let mut bmi = [0u8; 40];
    bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
    bmi[4..8].copy_from_slice(&cx.to_le_bytes());
    bmi[8..12].copy_from_slice(&(-cy).to_le_bytes()); // top-down 32bpp BGRA
    bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
    bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
    let mut bits: *mut c_void = null_mut();
    let dib = gdi32::CreateDIBSection(mem_dc, bmi.as_ptr(), 0, &mut bits, null_mut(), 0);
    if dib == 0 || bits.is_null() {
        if dib != 0 {
            let _ = gdi32::DeleteObject(dib);
        }
        let _ = gdi32::DeleteDC(mem_dc);
        return FALSE;
    }

    let pixel_bytes = (cx as usize).saturating_mul(cy as usize).saturating_mul(4);
    let slice = std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixel_bytes);
    render_oem_glyph(index, cx as usize, cy as usize, slice);

    let prev = gdi32::SelectObject(mem_dc, dib);
    let ok = gdi32::BitBlt(hdc, x, y, cx, cy, mem_dc, 0, 0, rop as u32);
    if prev != 0 {
        let _ = gdi32::SelectObject(mem_dc, prev);
    }
    let _ = gdi32::DeleteObject(dib);
    let _ = gdi32::DeleteDC(mem_dc);
    ok
}
