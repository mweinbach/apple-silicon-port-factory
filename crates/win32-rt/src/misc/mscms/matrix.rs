//! Matrix and tone response profiles for GDI color mapping and PostScript.
//! These consumers need a validated transform. An absent ICC tag must never
//! select the transform engine's sRGB compatibility defaults.

use super::*;

pub(super) struct IccTags<'a> {
    pub(super) header: PROFILEHEADER,
    tags: HashMap<u32, &'a [u8]>,
}

impl<'a> IccTags<'a> {
    pub(super) fn parse(data: &'a [u8]) -> Option<Self> {
        let header = parse_header(data)?;
        let data = data.get(..header.ph_size as usize)?;
        let count = read_be_u32(data, 128)? as usize;
        // Limit allocations for metadata supplied by untrusted guest profiles.
        if !is_valid_icc_profile(data) || !(1..=65536).contains(&count) {
            return None;
        }
        let start = 132 + count * 12;
        let mut tags = HashMap::with_capacity(count);
        let mut ranges = Vec::with_capacity(count);
        for t in parse_tag_table(data) {
            let offset = t.offset as usize;
            let end = offset.checked_add(t.size as usize)?;
            if offset < start || offset % 4 != 0 || t.size < 8 {
                return None;
            }
            let tag = data.get(offset..end)?;
            if tags.insert(t.sig, tag).is_some() {
                return None;
            }
            ranges.push((offset, end));
        }
        // Distinct signatures may point at the same block, e.g. shared r/g/bTRC.
        ranges.sort_unstable();
        if ranges.windows(2).any(|p| p[0] != p[1] && p[0].1 > p[1].0) {
            return None;
        }
        Some(Self { header, tags })
    }

    pub(super) fn tag(&self, sig: u32) -> Option<&'a [u8]> {
        self.tags.get(&sig).copied()
    }

    pub(super) fn curve(&self, sig: u32) -> Option<ToneCurve> {
        Self::curve_element(self.tag(sig)?).map(|(curve, _)| curve)
    }

    // v4 mAB and mBA tags contain aligned, sequential curve elements.
    // Report the encoded byte count separately from inter-element padding.
    pub(super) fn curve_element(tag: &[u8]) -> Option<(ToneCurve, usize)> {
        if tag.get(4..8)? != [0; 4] {
            return None;
        }
        let bytes = match &tag[..4] {
            b"curv" => {
                let n = read_be_u32(tag, 8)? as usize;
                if n > 65536 {
                    return None;
                }
                12 + n * 2
            }
            b"para" => {
                let func = read_be_u16(tag, 8)? as usize;
                let parameters = [1, 3, 4, 5, 7].get(func).copied()?;
                if read_be_u16(tag, 10)? != 0 {
                    return None;
                }
                12 + 4 * parameters
            }
            _ => return None,
        };
        let curve = ToneCurve::parse(tag.get(..bytes)?)?;
        match &curve {
            ToneCurve::Gamma(g) if *g <= 0.0 => return None,
            ToneCurve::Lut(values) if values.windows(2).any(|p| p[1] < p[0]) => return None,
            ToneCurve::Parametric {
                func_type,
                g,
                a,
                c,
                d,
                ..
            } => {
                if *g <= 0.0 || *a <= 0.0 {
                    return None;
                }
                if *func_type >= 3 {
                    if *c < 0.0 || !(0.0..=1.0).contains(d) {
                        return None;
                    }
                    // Permit at most a fixed-point quantization step at the join.
                    if curve.eval(*d - 1e-9) > curve.eval(*d) + 1.0 / 65536.0 {
                        return None;
                    }
                }
            }
            _ => {}
        }
        (curve.eval(0.0) < curve.eval(1.0)).then_some((curve, bytes))
    }

    pub(super) fn xyz(&self, sig: u32) -> Option<[f64; 3]> {
        let tag = self.tag(sig)?;
        if tag.get(4..8)? != [0; 4] {
            return None;
        }
        parse_xyz_tag(tag)
    }

    pub(super) fn rgb(&self) -> Option<ParsedColorModel> {
        if self.header.ph_data_color_space != SPACE_RGB
            || self.header.ph_connection_space != SPACE_XYZ
        {
            return None;
        }
        let r = self.xyz(TAG_RXYZ)?;
        let g = self.xyz(TAG_GXYZ)?;
        let b = self.xyz(TAG_BXYZ)?;
        let to_xyz = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
        Some(ParsedColorModel {
            data_space: SPACE_RGB,
            to_xyz,
            from_xyz: invert_3x3(to_xyz)?,
            trc_r: Some(self.curve(TAG_RTRC)?),
            trc_g: Some(self.curve(TAG_GTRC)?),
            trc_b: Some(self.curve(TAG_BTRC)?),
            trc_k: None,
        })
    }
}

#[derive(Clone, Debug)]
pub(in crate::misc) struct GdiMapper {
    src: ParsedColorModel,
    dst: ParsedColorModel,
}

impl GdiMapper {
    pub(in crate::misc) fn new(header: &[u32; 17], icc: &[u8]) -> Option<Self> {
        // The caller supplies a native snapshot of the common LOGCOLORSPACEA/W
        // prefix, whose fields consist solely of signed/unsigned 32-bit words.
        let pfx = unsafe {
            header
                .as_ptr()
                .cast::<LogColorSpacePrefix>()
                .read_unaligned()
        };
        let src = match pfx.lcs_cs_type {
            LCS_CALIBRATED_RGB => calibrated_rgb(&pfx)?,
            LCS_sRGB | LCS_WINDOWS_COLOR_SPACE => model_from_log_color_space(&pfx),
            _ => return None,
        };
        let dst = IccTags::parse(icc)?.rgb()?;
        Some(Self { src, dst })
    }

    pub(in crate::misc) fn between(source_icc: &[u8], destination_icc: &[u8]) -> Option<Self> {
        Some(Self {
            src: IccTags::parse(source_icc)?.rgb()?,
            dst: IccTags::parse(destination_icc)?.rgb()?,
        })
    }

    fn xyz(&self, colorref: u32) -> [f64; 3] {
        let [r, g, b, _] = colorref.to_le_bytes();
        self.src.rgb_to_xyz([r, g, b].map(|v| f64::from(v) / 255.0))
    }

    pub(in crate::misc) fn translate(&self, colorref: u32) -> u32 {
        let [r, g, b] = self
            .dst
            .xyz_to_rgb(self.xyz(colorref))
            .map(|v| (v * 255.0).round() as u8);
        u32::from_le_bytes([r, g, b, 0])
    }

    pub(in crate::misc) fn in_gamut(&self, colorref: u32) -> bool {
        // Test the unbounded linear components. xyz_to_rgb would clip them.
        let device = mul_3x3_vec(self.dst.from_xyz, self.xyz(colorref));
        let curves = [&self.dst.trc_r, &self.dst.trc_g, &self.dst.trc_b];
        device.into_iter().zip(curves).all(|(v, curve)| {
            let Some(curve) = curve else { return false };
            let tolerance = 1.0 / 65536.0;
            v >= curve.eval(0.0) - tolerance && v <= curve.eval(1.0) + tolerance
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srgb() -> [u32; 17] {
        let mut header = [0; 17];
        header[3] = LCS_sRGB;
        header
    }

    #[test]
    fn gdi_mapper_round_trips_and_checks_unclipped_components() {
        let rgb = GdiMapper::new(&srgb(), builtin_srgb_icc_bytes()).unwrap();
        for color in [0, 0xff, 0xff00, 0xff0000, 0xffffff, 0x32a1ce] {
            assert_eq!(rgb.translate(color), color);
            assert!(rgb.in_gamut(color));
        }
        let linear = GdiMapper::new(&srgb(), builtin_scrgb_icc_bytes()).unwrap();
        assert_eq!(linear.translate(0x808080), 0x373737);
        let proof =
            GdiMapper::between(builtin_scrgb_icc_bytes(), builtin_srgb_icc_bytes()).unwrap();
        assert_eq!(proof.translate(0x373737), 0x808080);
        assert!(GdiMapper::between(&[], builtin_srgb_icc_bytes()).is_none());
        let mut calibration = [0u32; 17];
        assert!(GdiMapper::new(&calibration, builtin_srgb_icc_bytes()).is_none());
        for index in [5, 9, 13] {
            calibration[index] = 1 << 30;
        }
        let model = GdiMapper::new(&calibration, builtin_srgb_icc_bytes()).unwrap();
        assert!(!model.in_gamut(0xff));
        assert!(model.in_gamut(0));
    }

    #[test]
    fn gdi_mapper_rejects_corrupt_tags_and_singular_destination() {
        let icc = builtin_srgb_icc_bytes();
        assert!(GdiMapper::new(&srgb(), &icc[..icc.len() - 1]).is_none());
        let mut bad = icc.clone();
        let (r, _) = find_tag(icc, TAG_RXYZ).unwrap();
        let (_, g) = find_tag(icc, TAG_GXYZ).unwrap();
        bad[r.offset as usize..][..g.len()].copy_from_slice(g);
        assert!(GdiMapper::new(&srgb(), &bad).is_none());
        let mut bad = icc.clone();
        let (trc, _) = find_tag(icc, TAG_RTRC).unwrap();
        bad[trc.offset as usize + 8..][..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(GdiMapper::new(&srgb(), &bad).is_none());
        bad[trc.offset as usize..][..4].copy_from_slice(b"none");
        assert!(GdiMapper::new(&srgb(), &bad).is_none());
    }
}
