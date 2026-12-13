//! EXTTEXTMETRIC (prntfont.h) reports point size in twips, design
//! coordinates in font units, and scale limits in device units.

use super::*;

#[cfg(any(target_os = "macos", target_os = "ios"))]
unsafe fn metrics(font: &FontData, dpi: i32) -> Option<[i16; 26]> {
    if dpi <= 0 {
        return None;
    }
    let face = native::Face::new(font)?;
    let scale = face.scale()?;
    let os2 = face.table(*b"OS/2")?;
    let post = face.table(*b"post")?;
    let design = |at| be16(&os2, at).map(|v| v as i16);
    let units = |v: f64| (v * f64::from(scale.units) / f64::from(scale.pixels)).round() as i16;
    let glyphs = face.glyphs(&[b'H' as u16, b'x' as u16, b'd' as u16, b'p' as u16]);
    let (bounds, _) = face.metrics(&glyphs);
    let top = |i: usize| units(bounds[i].y + bounds[i].h);
    let height = |i, at| design(at).filter(|n| *n > 0).unwrap_or_else(|| top(i));
    let twips = gdi_muldiv(scale.pixels, 1440, dpi);
    let angle = i32::from_be_bytes(post.get(4..8)?.try_into().ok()?);
    let underline = (be16(&post, 8)? as i16).saturating_neg();
    let thickness = (be16(&post, 10)? as i16).saturating_abs();
    let strike = design(28)?;
    let strike_width = design(26)?;
    let pair_count = kerning_pairs(&face, None).map_or(0, |v| v.len().min(65535) as i16);
    Some([
        52,
        i16::try_from(twips).ok()?,
        0, // scalable outline, either portrait or landscape
        i16::try_from(scale.pixels).ok()?,
        1,
        i16::MAX,
        i16::try_from(scale.units).ok()?,
        height(0, 88),
        height(1, 86),
        top(2),
        units(-bounds[3].y),
        (-f64::from(angle) * 10.0 / 65536.0).round() as i16,
        design(24)?.saturating_neg(),
        design(16)?,
        design(20)?,
        design(12)?,
        underline,
        thickness,
        underline,
        underline.saturating_add(thickness.saturating_mul(2)),
        thickness,
        thickness,
        strike.saturating_add(strike_width / 2),
        strike_width,
        pair_count,
        0, // OpenType 'kern' stores pairs, not kerning tracks.
    ])
}

pub unsafe extern "win64" fn GetETM(hdc: usize, out: *mut u8) -> BOOL {
    if !crate::user32::guest::valid(out as usize, 52, true) {
        return bad_parameter();
    }
    let Some((font, _)) = text::selected_font(hdc) else {
        return FALSE;
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(value) = metrics(&font, GetDeviceCaps(hdc, 90)) {
        out.cast::<[i16; 26]>().write_unaligned(value);
        return TRUE;
    }
    crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_font_extended_metrics_twips_and_odd_output() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut result = [0xa5u8; 54];
            let data = result.as_mut_ptr().add(1);
            assert_eq!(GetETM(0, data), FALSE);
            assert_eq!(result, [0xa5; 54]);
            assert_eq!(GetETM(dc, data), TRUE);
            let fields = data.cast::<[i16; 26]>().read_unaligned();
            assert_eq!(fields[0], 52);
            assert_eq!(
                i32::from(fields[1]),
                gdi_muldiv(i32::from(fields[3]), 1440, GetDeviceCaps(dc, 90))
            );
            assert!(fields[6] > 0 && fields[7] > 0 && fields[8] > 0);
            assert_eq!((result[0], result[53]), (0xa5, 0xa5));
            let mut other = [0u8; 52];
            assert_eq!(Escape(dc, 256, 0, null(), other.as_mut_ptr()), TRUE);
            assert_eq!(other.as_slice(), &result[1..53]);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
