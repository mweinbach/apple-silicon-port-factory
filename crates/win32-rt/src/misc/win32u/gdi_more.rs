//! Per-DC text scaling. See ntgdi.h and MS-EMF EMREXTTEXTOUTW.
use crate::misc::gdi32;
use crate::types::BOOL;

/// `ntgdi.h:217` `NtGdiSetFontXform(HDC hdc, DWORD dwxScale, DWORD dwyScale) -> BOOL`.
///
/// Sets per-DC horizontal and vertical font scale factors (passed as IEEE-754
/// `f32` bit patterns in integer GPR slots, matching `NtGdiSetMiterLimit`), or
/// clears the override when both are `0.0`. Active scales directly affect GDI
/// text extent and character-width queries on `hdc`.
pub unsafe extern "win64" fn NtGdiSetFontXform(
    hdc: usize,
    dwx_scale: u32,
    dwy_scale: u32,
) -> BOOL {
    gdi32::set_font_xform_bits(hdc, dwx_scale, dwy_scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32::SIZE;
    use crate::types::{err, FALSE, TRUE};

    #[test]
    fn set_font_xform_scales_text_extents_and_widths_and_validates_errors() {
        unsafe {
            // Negative: invalid DC handle.
            crate::teb::set_last_error(0);
            assert_eq!(
                NtGdiSetFontXform(0, 2.0f32.to_bits(), 2.0f32.to_bits()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let face: Vec<u16> = "Arial\0".encode_utf16().collect();
            let font = gdi32::CreateFontW(
                -20,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                face.as_ptr(),
            );
            assert_ne!(font, 0);
            let old_font = gdi32::SelectObject(dc, font);
            assert_ne!(old_font, 0);

            // Negative: non-finite, negative, and half-zero scales rejected.
            for (x, y) in [
                (f32::NAN.to_bits(), 1.0f32.to_bits()),
                (1.0f32.to_bits(), f32::INFINITY.to_bits()),
                ((-1.0f32).to_bits(), 1.0f32.to_bits()),
                (1.0f32.to_bits(), (-0.5f32).to_bits()),
                (2.0f32.to_bits(), 0.0f32.to_bits()),
                (0.0f32.to_bits(), 2.0f32.to_bits()),
            ] {
                crate::teb::set_last_error(0);
                assert_eq!(NtGdiSetFontXform(dc, x, y), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // Baseline measurements.
            let sample: Vec<u16> = "Hello".encode_utf16().collect();
            let mut base_ext = SIZE::default();
            assert_eq!(
                gdi32::GetTextExtentPoint32W(dc, sample.as_ptr(), sample.len() as i32, &mut base_ext),
                TRUE
            );
            assert!(base_ext.cx > 0 && base_ext.cy > 0);

            let mut base_w = [0i32; 2];
            assert_eq!(
                gdi32::GetCharWidth32W(dc, b'A' as u32, b'B' as u32, base_w.as_mut_ptr()),
                TRUE
            );
            let mut base_wf = [0.0f32; 2];
            assert_eq!(
                gdi32::GetCharWidthFloatW(dc, b'A' as u32, b'B' as u32, base_wf.as_mut_ptr()),
                TRUE
            );
            assert!(base_w[0] > 0 && base_wf[0] > 0.0);

            let mut glyphs = [0u16; 5];
            let gc = gdi32::GetGlyphIndicesW(
                dc,
                sample.as_ptr(),
                sample.len() as i32,
                glyphs.as_mut_ptr(),
                0,
            );
            assert_eq!(gc, sample.len() as u32);
            let mut base_gext = SIZE::default();
            assert_eq!(
                gdi32::GetTextExtentPointI(dc, glyphs.as_ptr(), glyphs.len() as i32, &mut base_gext),
                TRUE
            );
            let mut base_gw = [0i32; 5];
            assert_eq!(
                gdi32::GetCharWidthI(dc, 0, glyphs.len() as u32, glyphs.as_ptr(), base_gw.as_mut_ptr()),
                TRUE
            );

            // Positive: apply 2.0x horizontal, 1.5x vertical font scale.
            assert_eq!(
                NtGdiSetFontXform(dc, 2.0f32.to_bits(), 1.5f32.to_bits()),
                TRUE
            );

            let mut scaled_ext = SIZE::default();
            assert_eq!(
                gdi32::GetTextExtentPoint32W(
                    dc,
                    sample.as_ptr(),
                    sample.len() as i32,
                    &mut scaled_ext,
                ),
                TRUE
            );
            assert!(
                (scaled_ext.cx - base_ext.cx * 2).abs() <= sample.len() as i32,
                "expected ~2x cx: base={}, scaled={}",
                base_ext.cx,
                scaled_ext.cx
            );
            assert_eq!(scaled_ext.cy, ((base_ext.cy as f64) * 1.5).round() as i32);

            let mut scaled_w = [0i32; 2];
            assert_eq!(
                gdi32::GetCharWidth32W(dc, b'A' as u32, b'B' as u32, scaled_w.as_mut_ptr()),
                TRUE
            );
            assert!((scaled_w[0] - base_w[0] * 2).abs() <= 1);
            let mut scaled_wf = [0.0f32; 2];
            assert_eq!(
                gdi32::GetCharWidthFloatW(dc, b'A' as u32, b'B' as u32, scaled_wf.as_mut_ptr()),
                TRUE
            );
            assert!((scaled_wf[0] - base_wf[0] * 2.0).abs() < 0.01);

            let mut scaled_gext = SIZE::default();
            assert_eq!(
                gdi32::GetTextExtentPointI(
                    dc,
                    glyphs.as_ptr(),
                    glyphs.len() as i32,
                    &mut scaled_gext,
                ),
                TRUE
            );
            assert!((scaled_gext.cx - base_gext.cx * 2).abs() <= glyphs.len() as i32);
            assert_eq!(scaled_gext.cy, scaled_ext.cy);

            let mut scaled_gw = [0i32; 5];
            assert_eq!(
                gdi32::GetCharWidthI(
                    dc,
                    0,
                    glyphs.len() as u32,
                    glyphs.as_ptr(),
                    scaled_gw.as_mut_ptr(),
                ),
                TRUE
            );
            assert!((scaled_gw[0] - base_gw[0] * 2).abs() <= 1);

            let level = gdi32::SaveDC(dc);
            assert_ne!(level, 0);
            // Reset with (0.0, 0.0) restores exact baseline metrics.
            assert_eq!(NtGdiSetFontXform(dc, 0, 0), TRUE);
            let mut reset_ext = SIZE::default();
            assert_eq!(
                gdi32::GetTextExtentPoint32W(dc, sample.as_ptr(), sample.len() as i32, &mut reset_ext),
                TRUE
            );
            assert_eq!(reset_ext, base_ext);
            let mut reset_wf = [0.0f32; 2];
            assert_eq!(
                gdi32::GetCharWidthFloatW(dc, b'A' as u32, b'B' as u32, reset_wf.as_mut_ptr()),
                TRUE
            );
            assert_eq!(reset_wf, base_wf);
            assert_eq!(gdi32::RestoreDC(dc, level), TRUE);
            assert_eq!(gdi32::GetTextExtentPoint32W(dc, sample.as_ptr(), sample.len() as i32, &mut reset_ext), TRUE);
            assert_eq!(reset_ext, scaled_ext);

            assert_eq!(gdi32::SelectObject(dc, old_font), font);
            assert_eq!(gdi32::DeleteObject(font), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);

            // Deleted DC is rejected.
            crate::teb::set_last_error(0);
            assert_eq!(NtGdiSetFontXform(dc, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

}
