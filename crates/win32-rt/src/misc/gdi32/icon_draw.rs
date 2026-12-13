//! Bitmap-backed USER32 icon drawing. Adapted from Wine 12.0-rc2
//! dlls/user32/cursoricon.c and dlls/win32u/cursoricon.c (NtUserDrawIconEx).
//! Copyright 1995 Alexandre Julliard, 1996 Martin Von Loewis, 1997 Alex
//! Korobka, 1998 Turchanov Sergey, 2007 Henri Verbeet, 2009 Vincent Povirk
//! for CodeWeavers, 2016 Dmitry Timoshkov. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::user32::{cursor::icon_frame, misc::GetSystemMetrics};

const DI_MASK: u32 = 0x01;
const DI_IMAGE: u32 = 0x02;
const DI_NORMAL: u32 = DI_MASK | DI_IMAGE;
const DI_COMPAT: u32 = 0x04;
const DI_DEFAULTSIZE: u32 = 0x08;
const DI_NOMIRROR: u32 = 0x10;
const SM_CXICON: i32 = 11;
const SM_CYICON: i32 = 12;
const ERROR_INVALID_ICON_HANDLE: u32 = 1414;

struct Frame {
    w: usize,
    h: usize,
    bgra: Vec<u8>,
    mask: Vec<u8>,
    mask_stride: usize,
    has_alpha: bool,
}

impl Frame {
    fn get(handle: usize) -> Option<Self> {
        // Snapshot before taking the GDI lock. A concurrent DestroyIcon must
        // not invalidate our bits or reverse the icon/GDI mutex order.
        let (width, height, bgra, mask, depth) = icon_frame(handle)?;
        let (w, h) = (width as usize, height as usize);
        let mask_stride = w.div_ceil(16).checked_mul(2)?;
        if w == 0
            || h == 0
            || w > i32::MAX as usize
            || h > i32::MAX as usize
            || bgra.len() != w.checked_mul(h)?.checked_mul(4)?
            || mask.len() != mask_stride.checked_mul(h)?
        {
            return None;
        }
        let has_alpha = depth == 32 && bgra.chunks_exact(4).any(|p| p[3] != 0);
        Some(Self {
            w,
            h,
            bgra,
            mask,
            mask_stride,
            has_alpha,
        })
    }

    fn pixel(&self, x: usize, y: usize, under: [u8; 4], mode: u32, alpha: bool) -> [u8; 4] {
        let bit = (self.mask[y * self.mask_stride + x / 8] >> (7 - x % 8)) & 1;
        let mask = 0u8.wrapping_sub(bit);
        if mode == DI_MASK {
            return [mask, mask, mask, 255];
        }
        if mode == 0 {
            return under;
        }
        let offset = 4 * (y * self.w + x);
        let [b, g, r, a] = std::array::from_fn(|i| self.bgra[offset + i]);
        if alpha {
            // Input is straight BGRA. GDI's source-over path consumes
            // premultiplied RGB and scales the destination by (1-alpha).
            // A single nonzero alpha in the frame selects this operation
            // for every sample, even when DI_MASK is set.
            let blend = |src: u8, dst: u8| {
                let alpha = u32::from(a);
                let s = (u32::from(src) * alpha + 127) / 255;
                let d = (u32::from(dst) * (255 - alpha) + 127) / 255;
                (s + d).min(255) as u8
            };
            return [
                blend(r, under[0]),
                blend(g, under[1]),
                blend(b, under[2]),
                blend(255, under[3]),
            ];
        }
        if mode == DI_IMAGE {
            return [r, g, b, 255];
        }
        // The two legacy raster operations are SRCAND and SRCINVERT.
        // In particular a set AND bit with a white XOR pixel inverts the
        // existing destination. It is not a transparent skip.
        [
            (under[0] & mask) ^ r,
            (under[1] & mask) ^ g,
            (under[2] & mask) ^ b,
            if bit != 0 { under[3] } else { 255 },
        ]
    }
}

/// The export belongs to USER32. Keep this function out of GDI32's scanner.
pub unsafe extern "win64" fn DrawIcon(hdc: usize, x: i32, y: i32, icon: usize) -> BOOL {
    DrawIconEx(
        hdc,
        x,
        y,
        icon,
        0,
        0,
        0,
        0,
        DI_NORMAL | DI_COMPAT | DI_DEFAULTSIZE,
    )
}

/// Static icons ignore the animation step. The cursor owner currently
/// exposes only static frames. DI_NOMIRROR preserves source orientation.
pub unsafe extern "win64" fn DrawIconEx(
    hdc: usize,
    x: i32,
    y: i32,
    icon: usize,
    width: i32,
    height: i32,
    step: u32,
    brush: usize,
    flags: u32,
) -> BOOL {
    let Some(frame) = crate::misc::win32u::icon_step(icon, step).and_then(Frame::get) else {
        crate::teb::set_last_error(ERROR_INVALID_ICON_HANDLE);
        return FALSE;
    };
    let dimension = |requested: i32, size: usize, index: i32| {
        if requested != 0 {
            requested
        } else if flags & DI_DEFAULTSIZE != 0 {
            GetSystemMetrics(index)
        } else {
            size as i32
        }
    };
    let width = dimension(width, frame.w, SM_CXICON);
    let height = dimension(height, frame.h, SM_CYICON);
    let m = objs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    };
    let orientation = if flags & DI_NOMIRROR != 0 { 0x8000_0000 } else { 0 };
    let Some((x, y, w, h)) = dc.device_transfer_rop(x, y, width, height, orientation) else {
        return FALSE;
    };
    if w == 0 || h == 0 {
        return TRUE;
    }
    if !matches!(bm.bpp, 1 | 4 | 8 | 16 | 24 | 32) || !bm.valid_pixels(true) {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let alpha = frame.has_alpha && bm.bpp > 8 && flags & DI_IMAGE != 0;
    let mode = flags & DI_NORMAL;
    // An offscreen brush and source are both sampled at each destination
    // pixel. Composing them under the GDI lock avoids allocating an image
    // of the (potentially huge) requested size. Brush origin is local.
    let background = if matches!(m.get(&brush), Some(Obj::Brush(_)))
        || stock_index(brush).and_then(stock_brush).is_some()
    {
        let state = DcState::default();
        let value = state.brush(&m, brush);
        Some((state, value))
    } else {
        None
    };
    if mode == 0 && background.is_none() {
        return TRUE;
    }
    let (w64, h64) = (i64::from(w).abs(), i64::from(h).abs());
    let left = i64::from(x) + i64::from(w).min(0);
    let top = i64::from(y) + i64::from(h).min(0);
    let right = (left + w64).min(bm.width as i64);
    let bottom = (top + h64).min(bm.height as i64);
    let map = |index: i64, extent: i64, size: usize, mirror: bool| {
        let offset = if mirror { extent - 1 - index } else { index };
        (offset * size as i64 / extent) as usize
    };
    for py in top.max(0)..bottom {
        let sy = map(py - top, h64, frame.h, h < 0);
        for px in left.max(0)..right {
            let (dx, dy) = (px as i32, py as i32);
            if !dc.accepts(dx, dy) {
                continue;
            }
            let sx = map(px - left, w64, frame.w, w < 0);
            let Some(mut under) = bm.get_rgba(dx, dy) else {
                return FALSE;
            };
            if let Some((state, brush)) = &background {
                if let Some(color) =
                    paint::brush_at(state, brush, (px - left) as i32, (py - top) as i32)
                {
                    under = color;
                }
            }
            let result = frame.pixel(sx, sy, under, mode, alpha);
            if !dc.bounds.write_pixel(bm, dx, dy, result) {
                return FALSE;
            }
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::cursor::{CreateIconFromResourceEx, DestroyIcon};

    // RT_ICON stores XOR data first and a separate DWORD-aligned AND mask.
    // These values exercise the same color vectors as Wine 12.0-rc2
    // dlls/user32/tests/cursoricon.c, test_DrawIcon and test_DrawIconEx.
    unsafe fn two_pixel_icon(depth: u16, colors: [u32; 2], mask: u8) -> usize {
        let mut resource = [0u8; 52];
        resource[0..4].copy_from_slice(&40u32.to_le_bytes());
        resource[4..8].copy_from_slice(&2i32.to_le_bytes());
        resource[8..12].copy_from_slice(&2i32.to_le_bytes());
        resource[12..14].copy_from_slice(&1u16.to_le_bytes());
        resource[14..16].copy_from_slice(&depth.to_le_bytes());
        let size = usize::from(depth) / 8;
        for (i, c) in colors.into_iter().enumerate() {
            let off = 40 + i * size;
            resource[off..off + size].copy_from_slice(&c.to_le_bytes()[..size]);
        }
        resource[48] = mask;
        let icon = CreateIconFromResourceEx(
            resource.as_ptr(),
            resource.len() as u32,
            TRUE,
            0x30000,
            0,
            0,
            0,
        );
        assert_ne!(icon, 0);
        icon
    }

    struct Surface {
        dc: usize,
        bitmap: usize,
        old: usize,
    }
    impl Surface {
        unsafe fn new(w: i32, h: i32) -> Self {
            let dc = CreateCompatibleDC(0);
            let mut info = [0u8; 40];
            info[0..4].copy_from_slice(&40u32.to_le_bytes());
            info[4..8].copy_from_slice(&w.to_le_bytes());
            info[8..12].copy_from_slice(&(-h).to_le_bytes());
            info[12..14].copy_from_slice(&1u16.to_le_bytes());
            info[14..16].copy_from_slice(&32u16.to_le_bytes());
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, info.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
            assert!(bitmap != 0 && !bits.is_null());
            let old = SelectObject(dc, bitmap);
            assert_eq!(PatBlt(dc, 0, 0, w, h, WHITENESS), TRUE);
            Self { dc, bitmap, old }
        }
    }
    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bitmap);
                DeleteDC(self.dc);
            }
        }
    }

    #[test]
    fn wine12_draw_icon_ex_legacy_mask_and_xor_survive_mapping_and_clipping() {
        unsafe {
            let surface = Surface::new(6, 5);
            let dc = surface.dc;
            let icon = two_pixel_icon(24, [0x00a0b0c0; 2], 0x40);
            assert_eq!(SetWindowOrgEx(dc, 10, 20, std::ptr::null_mut()), TRUE);
            assert_eq!(DrawIconEx(dc, 10, 20, icon, 0, 0, 0, 0, 0), TRUE);
            assert_eq!(GetPixel(dc, 10, 20), 0x00ffffff);
            assert_eq!(DrawIconEx(dc, 10, 20, icon, 0, 0, 0, 0, DI_MASK), TRUE);
            assert_eq!(GetPixel(dc, 10, 20), 0);
            assert_eq!(GetPixel(dc, 11, 20), 0x00ffffff);
            assert_eq!(DrawIconEx(dc, 10, 21, icon, 2, 1, 0, 0, DI_IMAGE), TRUE);
            assert_eq!(GetPixel(dc, 10, 21), 0x00c0b0a0);
            assert_eq!(GetPixel(dc, 11, 21), 0x00c0b0a0);
            assert_eq!(IntersectClipRect(dc, 11, 22, 14, 24), SIMPLEREGION);
            // Animated step numbers are ignored on a static icon.
            assert_eq!(
                crate::misc::win32u::NtUserDrawIconEx(dc, 10, 22, icon, 4, 2, 7, 0, DI_NORMAL),
                TRUE
            );
            assert_eq!(GetPixel(dc, 11, 22), 0x00c0b0a0);
            assert_eq!(GetPixel(dc, 12, 23), 0x003f4f5f);
            assert_eq!(GetPixel(dc, 13, 22), 0x003f4f5f);
            assert_eq!(SelectClipRgn(dc, 0), SIMPLEREGION);
            assert_eq!(GetPixel(dc, 10, 22), 0x00ffffff);
            assert_eq!(GetPixel(dc, 14, 23), 0x00ffffff);
            assert_eq!(DrawIconEx(0, 0, 0, icon, 2, 1, 0, 0, DI_NORMAL), FALSE);
            assert_eq!(DestroyIcon(icon), TRUE);
            assert_eq!(DrawIconEx(dc, 10, 20, icon, 2, 1, 0, 0, DI_NORMAL), FALSE);
        }
    }

    #[test]
    fn wine12_draw_icon_frame_alpha_background_brush_and_default_extent() {
        unsafe {
            let (w, h) = (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON));
            let surface = Surface::new(w + 1, h + 1);
            let dc = surface.dc;
            let icon = two_pixel_icon(32, [0x80a0b0c0, 0x000000ff], 0x80);
            assert_eq!(DrawIconEx(dc, 0, 0, icon, 0, 0, 0, 0, DI_NORMAL), TRUE);
            assert_eq!(GetPixel(dc, 0, 0), 0x00dfd7cf);
            assert_eq!(GetPixel(dc, 1, 0), 0x00ffffff);
            let brush = CreateSolidBrush(0x0000ff00);
            assert_eq!(DrawIconEx(dc, 0, 1, icon, 0, 0, 0, brush, DI_IMAGE), TRUE);
            assert_eq!(GetPixel(dc, 0, 1), 0x0060d750);
            assert_eq!(GetPixel(dc, 1, 1), 0x0000ff00);
            assert_eq!(DeleteObject(brush), TRUE);
            assert_eq!(DestroyIcon(icon), TRUE);
            let opaque = two_pixel_icon(32, [0xffa0b0c0; 2], 0xc0);
            assert_eq!(DrawIcon(dc, 0, 0, opaque), TRUE);
            assert_eq!(GetPixel(dc, 0, 0), 0x00c0b0a0);
            assert_eq!(GetPixel(dc, w - 1, h - 1), 0x00c0b0a0);
            assert_eq!(GetPixel(dc, w, h), 0x00ffffff);
            assert_eq!(DestroyIcon(opaque), TRUE);
            assert!(crate::lookup("win32u.dll", "NtUserDrawIconEx").is_some());
            assert!(crate::lookup("gdi32.dll", "DrawIconEx").is_none());
        }
    }
    #[test]
    fn wine12_draw_icon_registered_constructor_planes_and_mask_truth_table() {
        use crate::user32::cursor::{CreateIcon, CreateIconIndirect, ICONINFO};
        type DrawEx =
            unsafe extern "win64" fn(usize, i32, i32, usize, i32, i32, u32, usize, u32) -> BOOL;
        unsafe {
            let surface = Surface::new(4, 3);
            let dc = surface.dc;
            // Four AND/XOR combinations give black, white, unchanged, inverted.
            let a = [0x30u8, 0];
            let b = [0x50u8, 0];
            let mono = CreateIcon(std::ptr::null_mut(), 4, 1, 1, 1, a.as_ptr(), b.as_ptr());
            assert_ne!(mono, 0);
            for (row, dll, symbol) in [
                (0, "user32.dll", "DrawIconEx"),
                (1, "win32u.dll", "NtUserDrawIconEx"),
            ] {
                for x in 0..4 {
                    assert_eq!(SetPixel(dc, x, row, 0x00123456), 0x00123456);
                }
                let draw: DrawEx =
                    std::mem::transmute(crate::lookup(dll, symbol).expect("icon export"));
                assert_eq!(draw(dc, 0, row, mono, 0, 0, 0, 0, DI_NORMAL), TRUE);
                assert_eq!(
                    [0, 1, 2, 3].map(|x| GetPixel(dc, x, row)),
                    [0, 0x00ffffff, 0x00123456, 0x00edcba9]
                );
            }
            assert_eq!(DestroyIcon(mono), TRUE);

            // CreateIconIndirect snapshots both bitmaps. Destroying them must
            // not affect the icon. The alpha values are all zero, so a mixed
            // AND mask must retain the legacy XOR rather than force source-over.
            let and = [0x40u8, 0];
            let colors = [0x00a0b0c0u32, 0x00a0b0c0];
            let hbm_mask = CreateBitmap(2, 1, 1, 1, and.as_ptr());
            let hbm_color = CreateBitmap(2, 1, 1, 32, colors.as_ptr().cast());
            let info = ICONINFO {
                f_icon: TRUE,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask,
                hbm_color,
            };
            let icon = CreateIconIndirect(&info);
            assert_ne!(icon, 0);
            assert_eq!(DeleteObject(hbm_color), TRUE);
            assert_eq!(DeleteObject(hbm_mask), TRUE);
            assert_eq!(DrawIconEx(dc, 0, 2, icon, 0, 0, 0, 0, DI_NORMAL), TRUE);
            assert_eq!(GetPixel(dc, 0, 2), 0x00c0b0a0);
            assert_eq!(GetPixel(dc, 1, 2), 0x003f4f5f);
            assert_eq!(DestroyIcon(icon), TRUE);
            assert!(crate::lookup("user32.dll", "DrawIcon").is_some());
            assert!(crate::lookup("gdi32.dll", "DrawIcon").is_none());
        }
    }
}
