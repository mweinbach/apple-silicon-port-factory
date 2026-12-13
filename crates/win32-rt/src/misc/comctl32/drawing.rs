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

// USER32 stores straight-alpha BGRA. Combine both coverage values before
// converting back to straight alpha so transparent edges retain their hue.
pub(in crate::misc) fn blend_pixel(dest: &mut [u8], src: &[u8]) {
    let source = src[3] as u32 * 255;
    if source == 0 {
        return;
    }
    let background = dest[3] as u32 * (255 - src[3] as u32);
    let alpha = source + background;
    for i in 0..3 {
        dest[i] =
            ((src[i] as u32 * source + dest[i] as u32 * background + alpha / 2) / alpha) as u8;
    }
    dest[3] = ((alpha + 127) / 255) as u8;
}

// A COLOR32 cell with meaningful alpha uses it in preference to the
// binary AND mask. Older images use the mask, or are fully opaque if
// there is none. A transparent overlay must not erase the base image.
unsafe fn layer(
    width: i32,
    height: i32,
    flags: u32,
    (color, mask): (usize, usize),
    ignore_mask: bool,
) -> Option<(Vec<[u8; 4]>, bool)> {
    let mut image = pixels(color, width, height)?;
    let alpha = flags & 0x20 != 0 && image.iter().any(|px| px[3] != 0);
    if !alpha {
        if mask == 0 || ignore_mask {
            for px in &mut image {
                px[3] = 255;
            }
        } else {
            let bits = pixels(mask, width, height)?;
            for (px, bit) in image.iter_mut().zip(bits) {
                px[3] = if bit[0] >= 128 { 0 } else { 255 };
            }
        }
    }
    Some((image, alpha))
}

struct Layers {
    base: Vec<[u8; 4]>,
    has_alpha: bool,
    overlay: Option<Vec<[u8; 4]>>,
}

// Read the complete cell and overlay from a single list generation.
// GetBitmapBits only copies the native bitmap, without a destination DC.
unsafe fn read_layers(
    (width, height): (i32, i32),
    flags: u32,
    style: u32,
    base: (usize, usize),
    overlay: Option<(usize, usize)>,
) -> Option<Layers> {
    let ignore_mask = style & ILD_IMAGE != 0;
    let (base, has_alpha) = layer(width, height, flags, base, ignore_mask && overlay.is_none())?;
    let overlay = match overlay {
        Some(cell) => Some(layer(width, height, flags, cell, ignore_mask)?.0),
        None => None,
    };
    Some(Layers {
        base,
        has_alpha,
        overlay,
    })
}

// Keep colors straight until the destination is known. A returned HICON
// keeps straight BGRA, while Draw converts to the GDI blend convention.
fn layered_pixels(
    layers: Layers,
    width: i32,
    style: u32,
    state: u32,
    tint: [u8; 4],
) -> Vec<[u8; 4]> {
    let Layers {
        base: mut image,
        has_alpha,
        overlay,
    } = layers;
    let blend = style & (ILD_BLEND25 | ILD_BLEND50);
    for (i, px) in image.iter_mut().enumerate() {
        if blend != 0 && px[3] != 0 {
            if has_alpha || state != 0 {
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
    }
    if let Some(top) = overlay {
        for (pixel, front) in image.iter_mut().zip(top.iter()) {
            blend_pixel(pixel, front);
        }
    }
    image
}

// Both returned bitmaps are private copies. The monochrome mask uses
// WORD-aligned scan lines and the same alpha threshold as Raster::cell.
// https://learn.microsoft.com/windows/win32/api/commctrl/nf-commctrl-imagelist_geticon
pub(in crate::misc) unsafe fn styled_icon_planes(
    size: (i32, i32),
    flags: u32,
    mut style: u32,
    base: (usize, usize),
    overlay: Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    let (w, h) = size;
    if !super::bitmap::valid_size(w, h, 1) {
        return None;
    }
    if base.1 == 0 {
        style &= !(ILD_BLEND25 | ILD_BLEND50);
    }
    let image = if style & ILD_MASK != 0 && base.1 != 0 {
        let mut mask = pixels(base.1, w, h)?;
        for px in &mut mask {
            px[3] = 255;
        }
        mask
    } else {
        let tint = bgra(crate::user32::misc::GetSysColor(13));
        let layers = read_layers(size, flags, style, base, overlay)?;
        layered_pixels(layers, w, style, 0, tint)
    };
    let stride = (w as usize).div_ceil(16) * 2;
    let mut bits = vec![0u8; stride * h as usize];
    for (i, p) in image.iter().enumerate() {
        if p[3] <= 25 {
            let x = i % w as usize;
            bits[i / w as usize * stride + x / 8] |= 0x80 >> (x & 7);
        }
    }
    let color = super::bitmap::make_bitmap(w, h, &image)?;
    let mask = gdi32::CreateBitmap(w, h, 1, 1, bits.as_ptr());
    if mask == 0 {
        gdi32::DeleteObject(color);
        return None;
    }
    Some((color, mask))
}

enum Source {
    Copy(Vec<[u8; 4]>),
    Compose(Layers),
}

// A snapshot owns its pixels. No borrowed HBITMAP or HIMAGELIST is
// dereferenced after the list guard has been released.
pub(in crate::misc) struct DrawSource {
    params: ImageListDrawParams,
    size: (i32, i32),
    background: u32,
    rop: u32,
    source: Source,
}

pub(in crate::misc) unsafe fn capture(
    mut p: ImageListDrawParams,
    width: i32,
    height: i32,
    flags: u32,
    list_bg: u32,
    (bitmap, mask): (usize, usize),
    overlay: Option<(usize, usize)>,
) -> Option<DrawSource> {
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
        return None;
    }
    p.cx = if p.cx == 0 { width } else { p.cx }.min(width - p.x_bitmap);
    p.cy = if p.cy == 0 { height } else { p.cy }.min(height - p.y_bitmap);
    if p.cx
        .checked_mul(p.cy)
        .is_none_or(|pixels| pixels > 16 * 1024 * 1024)
    {
        return None;
    }
    let background = if p.rgb_bk == CLR_DEFAULT {
        list_bg
    } else {
        p.rgb_bk
    };
    let mut rop = if p.f_style & ILD_ROP != 0 {
        p.dw_rop
    } else {
        SRCCOPY
    };
    let blend = p.f_style & (ILD_BLEND25 | ILD_BLEND50);
    let size = (width, height);
    let source = if p.f_style & ILD_MASK != 0 && mask != 0 {
        let transparent = p.f_style & ILD_TRANSPARENT != 0 || background == CLR_NONE;
        rop = if transparent { SRCAND } else { SRCCOPY };
        Source::Copy(pixels(mask, width, height)?)
    } else if flags & 0x20 == 0 && mask == 0 && overlay.is_none() && blend == 0 && p.f_state == 0 {
        Source::Copy(pixels(bitmap, width, height)?)
    } else {
        Source::Compose(read_layers(
            size,
            flags,
            p.f_style,
            (bitmap, mask),
            overlay,
        )?)
    };
    Some(DrawSource {
        params: p,
        size,
        background,
        rop,
        source,
    })
}

// Resolve the destination's text color and do all DC work outside the
// image-list lock. The snapshot is unaffected by replacement or removal.
pub(in crate::misc) unsafe fn draw(snapshot: DrawSource) -> BOOL {
    let DrawSource {
        params: p,
        size: (width, height),
        background,
        rop,
        source,
    } = snapshot;
    let (image, alpha) = match source {
        Source::Copy(image) => (image, false),
        Source::Compose(layers) => {
            let tint = bgra(match p.rgb_fg {
                CLR_DEFAULT => crate::user32::misc::GetSysColor(13), // COLOR_HIGHLIGHT
                CLR_NONE => gdi32::GetTextColor(p.hdc_dst),
                c => c,
            });
            let mut image = layered_pixels(layers, width, p.f_style, p.f_state, tint);
            let transparent = p.f_style & ILD_TRANSPARENT != 0 || background == CLR_NONE;
            let solid = bgra(background);
            let mut needs_alpha = false;
            for px in &mut image {
                let mut alpha = px[3] as u32;
                if p.f_state & ILS_ALPHA != 0 {
                    alpha = alpha * (p.frame & 0xff) / 255;
                } else if p.f_state & ILS_SATURATE != 0 {
                    let gray =
                        (px[2] as u32 * 299 + px[1] as u32 * 587 + px[0] as u32 * 114 + 500) / 1000;
                    px[..3].fill(gray as u8);
                }
                for c in 0..3 {
                    let bg = if transparent { 0 } else { solid[c] as u32 };
                    px[c] = ((px[c] as u32 * alpha + bg * (255 - alpha)) / 255) as u8;
                }
                px[3] = if transparent { alpha as u8 } else { 255 };
                needs_alpha |= px[3] != 255;
            }
            let blend = needs_alpha && p.f_style & (ILD_PRESERVEALPHA | ILD_ROP) == 0;
            (image, blend)
        }
    };
    let Some(scratch) = super::bitmap::make_bitmap(width, height, &image) else {
        return FALSE;
    };
    let result = blit(&p, scratch, rop, alpha);
    gdi32::DeleteObject(scratch);
    result
}
