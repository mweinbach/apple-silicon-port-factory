//! msimg32.dll image transfers and gradient rendering, forwarded to GDI32.

use crate::types::BOOL;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "TransparentBlt", ptr: crate::Ptr(crate::bridge_entry!(TransparentBlt)) },
    crate::Export { name: "AlphaBlend", ptr: crate::Ptr(crate::bridge_entry!(AlphaBlend)) },
];
pub static ORDINALS: &[(u16, &str)] = &[(1, "vSetDdrawflag")];

// Wine 12 dlls/msimg32/msimg32_main.c (Uwe Bonnes, LGPL-2.1-or-later).
// This obsolete DirectDraw driver notification is void, with an observable
// last error. MSIMG32 has no DirectDraw display driver to notify.
pub unsafe extern "win64" fn vSetDdrawflag() {
    log::warn!("msimg32!vSetDdrawflag: no DirectDraw display driver");
    crate::teb::set_last_error(crate::types::err::ERROR_CALL_NOT_IMPLEMENTED);
}

pub unsafe extern "win64" fn GradientFill(
    hdc: usize, vertices: *const u8, vertex_count: u32,
    mesh: *const u32, primitive_count: u32, mode: u32,
) -> BOOL {
    crate::misc::gdi32::GdiGradientFill(hdc, vertices, vertex_count, mesh, primitive_count, mode)
}

// Darwin packs adjacent 32-bit stack arguments. The Win64 dispatcher
// supplies a separate eight-byte slot for each width, height and operation.
mod blit {
    use super::*;

    pub unsafe extern "win64" fn TransparentBlt(
        dst: usize, x: i32, y: i32, cx: i32, cy: i32, src: usize,
        x1: i32, y1: i32, w1: i32, h1: i32, key: u32,
    ) -> BOOL {
        crate::misc::gdi32::GdiTransparentBlt(dst, x, y, cx, cy, src, x1, y1, w1, h1, key)
    }

    /// `BOOL AlphaBlend(HDC, int, int, int, int, HDC, int, int, int, int, BLENDFUNCTION)`.
    /// `BLENDFUNCTION` is a 4-byte struct `{ BlendOp, BlendFlags, SourceConstantAlpha, AlphaFormat }`
    /// passed by value in a 32-bit integer slot on both Win64 and AAPCS64.
    pub unsafe extern "win64" fn AlphaBlend(
        hdc_dest: usize,
        x_dest: i32,
        y_dest: i32,
        w_dest: i32,
        h_dest: i32,
        hdc_src: usize,
        x_src: i32,
        y_src: i32,
        w_src: i32,
        h_src: i32,
        ftn: u32,
    ) -> BOOL {
        crate::misc::gdi32::GdiAlphaBlend(
            hdc_dest, x_dest, y_dest, w_dest, h_dest, hdc_src, x_src, y_src, w_src, h_src, ftn,
        )
    }
}
pub use blit::TransparentBlt;
crate::win64_bridge!(fn TransparentBlt(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32) -> BOOL);
pub use blit::AlphaBlend;
crate::win64_bridge!(fn AlphaBlend(usize, i32, i32, i32, i32, usize, i32, i32, i32, i32, u32) -> BOOL);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetPixel, SelectObject,
        SetPixel,
    };
    use crate::types::{FALSE, TRUE};

    #[test]
    fn direct_draw_notification_preserves_its_void_abi_and_sets_last_error() {
        let address = crate::lookup("msimg32.dll", "vSetDdrawflag");
        assert!(address.is_some());
        assert_eq!(crate::lookup_ordinal("msimg32.dll", 1), address);
        crate::teb::set_last_error(42);
        unsafe { vSetDdrawflag() };
        assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_CALL_NOT_IMPLEMENTED);
    }

    fn make_bmi32(w: i32, h: i32) -> [u8; 40] {
        let mut bmi = [0u8; 40];
        bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
        bmi[4..8].copy_from_slice(&w.to_le_bytes());
        bmi[8..12].copy_from_slice(&h.to_le_bytes());
        bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
        bmi[14..16].copy_from_slice(&32u16.to_le_bytes());
        bmi
    }

    #[test]
    fn msimg32_alpha_blend_const_and_per_pixel_alpha() {
        unsafe {
            assert!(crate::lookup("msimg32.dll", "AlphaBlend").is_some());
            assert!(crate::lookup("gdi32.dll", "GdiAlphaBlend").is_some());

            let src_dc = CreateCompatibleDC(0);
            let dst_dc = CreateCompatibleDC(0);
            let bmi = make_bmi32(4, -4);
            let mut sb: *mut std::ffi::c_void = std::ptr::null_mut();
            let mut db: *mut std::ffi::c_void = std::ptr::null_mut();
            let src_bm = CreateDIBSection(src_dc, bmi.as_ptr(), 0, &mut sb, std::ptr::null_mut(), 0);
            let dst_bm = CreateDIBSection(dst_dc, bmi.as_ptr(), 0, &mut db, std::ptr::null_mut(), 0);
            let old_s = SelectObject(src_dc, src_bm);
            let old_d = SelectObject(dst_dc, dst_bm);

            // Constant alpha (50%): blend pure red (R=255) over pure blue (B=255).
            SetPixel(src_dc, 0, 0, 0x0000_00FF); // R=255, G=0, B=0
            SetPixel(dst_dc, 0, 0, 0x00FF_0000); // R=0, G=0, B=255
            let ftn_const_half = 128u32 << 16; // AC_SRC_OVER, flags=0, sca=128, format=0
            assert_eq!(AlphaBlend(dst_dc, 0, 0, 1, 1, src_dc, 0, 0, 1, 1, ftn_const_half), TRUE);
            let px = GetPixel(dst_dc, 0, 0);
            let r = px & 0xFF;
            let g = (px >> 8) & 0xFF;
            let b = (px >> 16) & 0xFF;
            assert!((126..=130).contains(&r), "expected blended R~128, got {r}");
            assert_eq!(g, 0);
            assert!((126..=130).contains(&b), "expected blended B~127, got {b}");

            // Per-pixel premultiplied alpha (`AC_SRC_ALPHA`): premultiplied green (G=100, A=128)
            // over white (R=200, G=200, B=200, A=255) with SCA=255 -> R~100, G~200, B~100.
            let src_px = sb as *mut u8;
            // BGRA at pixel (1, 0) = offset 4
            *src_px.add(4) = 0; // B
            *src_px.add(5) = 100; // G (premultiplied)
            *src_px.add(6) = 0; // R
            *src_px.add(7) = 128; // A
            SetPixel(dst_dc, 1, 0, 0x00C8_C8C8);
            let ftn_per_pixel = (1u32 << 24) | (255u32 << 16); // AC_SRC_ALPHA | SCA=255
            assert_eq!(AlphaBlend(dst_dc, 1, 0, 1, 1, src_dc, 1, 0, 1, 1, ftn_per_pixel), TRUE);
            let px2 = GetPixel(dst_dc, 1, 0);
            let r2 = px2 & 0xFF;
            let g2 = (px2 >> 8) & 0xFF;
            let b2 = (px2 >> 16) & 0xFF;
            assert!((99..=101).contains(&r2), "expected R~100, got {r2}");
            assert!((199..=201).contains(&g2), "expected G~200, got {g2}");
            assert!((99..=101).contains(&b2), "expected B~100, got {b2}");

            // Shrinking always uses COLORONCOLOR regardless of destination DC's stretch mode
            // (default BLACKONWHITE would otherwise bitwise-AND white+black to black; HALFTONE
            // would otherwise average to mid-gray).
            SetPixel(src_dc, 0, 2, 0x00FF_FFFF); // white
            SetPixel(src_dc, 1, 2, 0x0000_0000); // black
            SetPixel(dst_dc, 0, 2, 0x0000_0000);
            let ftn_opaque = 255u32 << 16; // SCA=255, format=0
            assert_eq!(AlphaBlend(dst_dc, 0, 2, 1, 1, src_dc, 0, 2, 2, 1, ftn_opaque), TRUE);
            assert_eq!(GetPixel(dst_dc, 0, 2), 0x00FF_FFFF, "default BLACKONWHITE DC must still sample COLORONCOLOR");
            crate::misc::gdi32::SetStretchBltMode(dst_dc, 4 /* HALFTONE */);
            SetPixel(dst_dc, 0, 2, 0x0000_0000);
            assert_eq!(AlphaBlend(dst_dc, 0, 2, 1, 1, src_dc, 0, 2, 2, 1, ftn_opaque), TRUE);
            assert_eq!(GetPixel(dst_dc, 0, 2), 0x00FF_FFFF, "HALFTONE DC must still sample COLORONCOLOR");

            // Same-bitmap overlapping rectangles must fail with ERROR_INVALID_PARAMETER
            // without modifying destination pixels, while disjoint rectangles succeed.
            SetPixel(dst_dc, 0, 3, 0x0000_00FF); // red
            SetPixel(dst_dc, 1, 3, 0x00FF_0000); // blue
            assert_eq!(AlphaBlend(dst_dc, 1, 3, 2, 1, dst_dc, 0, 3, 2, 1, ftn_const_half), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetPixel(dst_dc, 1, 3), 0x00FF_0000, "failed overlapping AlphaBlend must leave bitmap unchanged");
            SetPixel(dst_dc, 2, 3, 0x0000_FF00); // green
            assert_eq!(AlphaBlend(dst_dc, 2, 3, 1, 1, dst_dc, 0, 3, 1, 1, ftn_opaque), TRUE);
            assert_eq!(GetPixel(dst_dc, 2, 3), 0x0000_00FF, "disjoint same-bitmap AlphaBlend must succeed");

            // Window DCs and memory DCs without bitmap backing must fail honestly with
            // ERROR_NOT_SUPPORTED instead of silently reporting success.
            let win_dc = crate::misc::gdi32::window_dc(0x12340);
            assert_eq!(AlphaBlend(win_dc, 0, 0, 1, 1, src_dc, 0, 0, 1, 1, ftn_const_half), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_NOT_SUPPORTED);
            assert_eq!(AlphaBlend(dst_dc, 0, 0, 1, 1, win_dc, 0, 0, 1, 1, ftn_const_half), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_NOT_SUPPORTED);
            let empty_dc = CreateCompatibleDC(0);
            assert_eq!(AlphaBlend(empty_dc, 0, 0, 1, 1, src_dc, 0, 0, 1, 1, ftn_const_half), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_NOT_SUPPORTED);
            DeleteDC(empty_dc);

            // Invalid BlendOp, BlendFlags, negative size, or out-of-bounds src rect must fail cleanly.
            assert_eq!(AlphaBlend(dst_dc, 0, 0, 1, 1, src_dc, 0, 0, 1, 1, 1), FALSE);
            assert_eq!(AlphaBlend(dst_dc, 0, 0, -1, 1, src_dc, 0, 0, 1, 1, ftn_const_half), FALSE);
            assert_eq!(AlphaBlend(dst_dc, 0, 0, 1, 1, src_dc, 2, 2, 4, 4, ftn_const_half), FALSE);

            SelectObject(src_dc, old_s);
            SelectObject(dst_dc, old_d);
            DeleteObject(src_bm);
            DeleteObject(dst_bm);
            DeleteDC(src_dc);
            DeleteDC(dst_dc);
        }
    }
}
