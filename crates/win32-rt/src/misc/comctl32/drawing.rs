//! Image-list drawing adapted from Wine 12.0-rc2 dlls/comctl32/imagelist.c.
//! Copyright 1998 Eric Kohl, 2000 Jason Mawdsley, 2001 and 2004 Michael Stefaniuc,
//! 2001 Charles Loep, 2002 Dimitrie O. Paun, 2009 Owen Rudge. LGPL-2.1-or-later.

use crate::misc::{comctl32_v6::ImageListDrawParams, gdi32};
use crate::types::{BOOL, FALSE};

const CLR_NONE: u32 = 0xffff_ffff;
const CLR_DEFAULT: u32 = 0xff00_0000;
const SRCCOPY: u32 = 0x00cc_0020;
const SRCAND: u32 = 0x0088_00c6;
const ILD_TRANSPARENT: u32 = 1;
const ILD_BLEND25: u32 = 2;
const ILD_BLEND50: u32 = 4;
const ILD_MASK: u32 = 0x10;
const ILD_IMAGE: u32 = 0x20;
const ILD_ROP: u32 = 0x40;
const ILD_PRESERVEALPHA: u32 = 0x1000;
const ILS_SATURATE: u32 = 4;
const ILS_ALPHA: u32 = 8;

// The common image-list allocator owns one top-down 32bpp GDI bitmap per
// cell. Use the actual byte count, including when validating a stale handle.
pub(in crate::misc) unsafe fn pixels(
    bitmap: usize,
    width: i32,
    height: i32,
) -> Option<Vec<[u8; 4]>> {
    let size = width.checked_mul(height)?.checked_mul(4)?;
    if width <= 0
        || height <= 0
        || size > 64 * 1024 * 1024
        || gdi32::GetBitmapBits(bitmap, 0, std::ptr::null_mut()) != size
    {
        return None;
    }
    let mut data = Vec::new();
    data.try_reserve_exact(size as usize / 4).ok()?;
    data.resize(size as usize / 4, [0; 4]);
    (gdi32::GetBitmapBits(bitmap, size, data.as_mut_ptr().cast()) == size).then_some(data)
}

fn bgra(color: u32) -> [u8; 4] {
    [(color >> 16) as u8, (color >> 8) as u8, color as u8, 255]
}

/// Select a cell into a temporary DC, leaving the caller's DC state intact.
unsafe fn blit(p: &ImageListDrawParams, bitmap: usize, rop: u32, alpha: bool) -> BOOL {
    let dc = gdi32::CreateCompatibleDC(p.hdc_dst);
    if dc == 0 {
        return FALSE;
    }
    let old = gdi32::SelectObject(dc, bitmap);
    let result = if gdi32::GetCurrentObject(dc, 7) != bitmap {
        FALSE
    } else if alpha {
        gdi32::GdiAlphaBlend(
            p.hdc_dst,
            p.x,
            p.y,
            p.cx,
            p.cy,
            dc,
            p.x_bitmap,
            p.y_bitmap,
            p.cx,
            p.cy,
            0x01ff_0000,
        )
    } else {
        gdi32::BitBlt(
            p.hdc_dst, p.x, p.y, p.cx, p.cy, dc, p.x_bitmap, p.y_bitmap, rop,
        )
    };
    gdi32::SelectObject(dc, old);
    gdi32::DeleteDC(dc);
    result
}

pub(in crate::misc) unsafe fn draw(
    mut p: ImageListDrawParams,
    width: i32,
    height: i32,
    flags: u32,
    list_bg: u32,
    (bitmap, mask): (usize, usize),
    overlay: Option<(usize, usize)>,
) -> BOOL {
    if p.hdc_dst == 0
        || bitmap == 0
        || p.x_bitmap < 0
        || p.y_bitmap < 0
        || p.cx < 0
        || p.cy < 0
        || p.x_bitmap >= width
        || p.y_bitmap >= height
        || p.f_state & !(ILS_ALPHA | ILS_SATURATE) != 0
        || p.f_style & !0x1f77 != 0
    {
        return FALSE;
    }
    p.cx = if p.cx == 0 { width } else { p.cx }.min(width - p.x_bitmap);
    p.cy = if p.cy == 0 { height } else { p.cy }.min(height - p.y_bitmap);
    if p.cx
        .checked_mul(p.cy)
        .is_none_or(|pixels| pixels > 16 * 1024 * 1024)
    {
        return FALSE;
    }
    let background = if p.rgb_bk == CLR_DEFAULT {
        list_bg
    } else {
        p.rgb_bk
    };
    let transparent = p.f_style & ILD_TRANSPARENT != 0 || background == CLR_NONE;
    if p.f_style & ILD_MASK != 0 && mask != 0 {
        return blit(&p, mask, if transparent { SRCAND } else { SRCCOPY }, false);
    }
    let rop = if p.f_style & ILD_ROP != 0 {
        p.dw_rop
    } else {
        SRCCOPY
    };
    let blend = p.f_style & (ILD_BLEND25 | ILD_BLEND50);
    if flags & 0x20 == 0 && mask == 0 && overlay.is_none() && blend == 0 && p.f_state == 0 {
        return blit(&p, bitmap, rop, false);
    }
    let Some(mut image) = pixels(bitmap, width, height) else {
        return FALSE;
    };
    let has_alpha = flags & 0x20 != 0 && image.iter().any(|px| px[3] != 0);
    let mask_bits = if mask != 0 && !has_alpha {
        let Some(bits) = pixels(mask, width, height) else {
            return FALSE;
        };
        Some(bits)
    } else {
        None
    };
    let overlay = if let Some((color, mask)) = overlay {
        let Some(color) = pixels(color, width, height) else {
            return FALSE;
        };
        let mask = if mask == 0 || p.f_style & ILD_IMAGE != 0 {
            None
        } else {
            let Some(bits) = pixels(mask, width, height) else {
                return FALSE;
            };
            Some(bits)
        };
        Some((color, mask))
    } else {
        None
    };
    let tint = bgra(match p.rgb_fg {
        CLR_DEFAULT => crate::user32::misc::GetSysColor(13), // COLOR_HIGHLIGHT
        CLR_NONE => gdi32::GetTextColor(p.hdc_dst),
        c => c,
    });
    let solid = bgra(background);
    let mut needs_alpha = false;
    for (i, px) in image.iter_mut().enumerate() {
        let masked = mask_bits.as_ref().is_some_and(|m| m[i][0] >= 128);
        let mut alpha = if has_alpha {
            px[3] as u32
        } else if masked {
            0
        } else {
            255
        };
        if blend != 0 {
            if has_alpha || p.f_state != 0 {
                let weight = if blend & ILD_BLEND25 != 0 { 4u32 } else { 2 };
                for c in 0..3 {
                    px[c] = ((px[c] as u32 * (weight - 1) + tint[c] as u32) / weight) as u8;
                }
            } else {
                // Wine's 8x8 monochrome hbrBlend25 and hbrBlend50 patterns.
                let (x, y) = (i % width as usize, i / width as usize);
                let row = if blend & ILD_BLEND50 != 0 {
                    [0x55, 0xaa][y % 2]
                } else {
                    [0xaa, 0x00, 0x55, 0x00][y % 4]
                };
                if row & (0x80 >> (x & 7)) != 0 {
                    px[..3].copy_from_slice(&tint[..3]);
                }
            }
        }
        if let Some((color, mask)) = &overlay {
            if mask.as_ref().is_none_or(|bits| bits[i][0] < 128) {
                *px = color[i];
                alpha = 255;
            }
        }
        if p.f_state & ILS_ALPHA != 0 {
            alpha = alpha * (p.frame & 0xff) / 255;
        } else if p.f_state & ILS_SATURATE != 0 {
            let gray = (px[2] as u32 * 299 + px[1] as u32 * 587 + px[0] as u32 * 114 + 500) / 1000;
            px[..3].fill(gray as u8);
        }
        for c in 0..3 {
            let bg = if transparent { 0 } else { solid[c] as u32 };
            px[c] = ((px[c] as u32 * alpha + bg * (255 - alpha)) / 255) as u8;
        }
        px[3] = if transparent { alpha as u8 } else { 255 };
        needs_alpha |= px[3] != 255;
    }
    let scratch = gdi32::CreateCompatibleBitmap(0, width, height);
    if scratch == 0 {
        return FALSE;
    }
    let bytes = (image.len() * 4) as u32;
    let result = if gdi32::SetBitmapBits(scratch, bytes, image.as_ptr().cast()) != bytes as i32 {
        FALSE
    } else {
        blit(
            &p,
            scratch,
            rop,
            needs_alpha && p.f_style & (ILD_PRESERVEALPHA | ILD_ROP) == 0,
        )
    };
    gdi32::DeleteObject(scratch);
    result
}
