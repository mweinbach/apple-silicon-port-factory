//! WCS channel-array conversions for two matrix/TRC RGB profiles. Unlike
//! TranslateColors these buffers are packed, have byte capacities, and must
//! reject legacy ICC transforms. See icm.h WCS_ALWAYS and COLORDATATYPE.

use super::*;
use crate::user32::guest::valid;

pub(super) const WCS_ALWAYS: u32 = 0x0020_0000;
const COLOR_BYTE: u32 = 1;
const COLOR_WORD: u32 = 2;
const COLOR_FLOAT: u32 = 3;
const COLOR_FIXED: u32 = 4;
const COLOR_PACKED: u32 = 5;
const COLOR_XR: u32 = 6;
const COLOR_HALF: u32 = 7;

pub(super) fn supported(flags: u32) -> bool {
    // A PRESERVEBLACK pipeline needs a CMYK gamut map. A sequential
    // transform would need thread affinity and different lifetime rules.
    flags & 0x0090_0000 == 0
}

pub(super) fn model(profile: &ProfileObj) -> Option<ParsedColorModel> {
    let tags = matrix::IccTags::parse(&profile.data)?;
    tags.rgb()
}

fn width(channels: u32, ty: u32) -> Option<usize> {
    match (channels, ty) {
        (3, COLOR_BYTE) => Some(3),
        (3, COLOR_WORD | COLOR_FIXED | COLOR_HALF) => Some(6),
        (3, COLOR_FLOAT) => Some(12),
        (3 | 4, COLOR_PACKED | COLOR_XR) => Some(4),
        _ => None,
    }
}

fn decode(data: &[u8], ty: u32) -> Option<([f64; 3], u32)> {
    if matches!(ty, COLOR_PACKED | COLOR_XR) {
        let bits = u32::from_le_bytes(data.try_into().ok()?);
        let (scale, bias) = if ty == COLOR_XR {
            (510.0, 384.0)
        } else {
            (1023.0, 0.0)
        };
        let rgb = [0, 10, 20].map(|shift| (f64::from((bits >> shift) & 1023u32) - bias) / scale);
        return Some((rgb, bits >> 30));
    }
    let mut rgb = [0.; 3];
    for (component, bytes) in rgb.iter_mut().zip(data.chunks_exact(data.len() / 3)) {
        *component = match ty {
            COLOR_BYTE => f64::from(bytes[0]) / 255.0,
            COLOR_WORD => f64::from(u16::from_le_bytes(bytes.try_into().ok()?)) / 65535.0,
            COLOR_FLOAT => f64::from(f32::from_le_bytes(bytes.try_into().ok()?)),
            COLOR_FIXED => f64::from(i16::from_le_bytes(bytes.try_into().ok()?)) / 8192.0,
            COLOR_HALF => f64::from(f16_to_f32(u16::from_le_bytes(bytes.try_into().ok()?))),
            _ => return None,
        };
        if !component.is_finite() {
            return None;
        }
    }
    Some((rgb, 3))
}

fn encode(data: &mut [u8], ty: u32, rgb: [f64; 3], alpha: u32) {
    if matches!(ty, COLOR_PACKED | COLOR_XR) {
        let (scale, bias) = if ty == COLOR_XR {
            (510.0, 384.0)
        } else {
            (1023.0, 0.0)
        };
        let mut bits = alpha << 30;
        for (index, value) in rgb.into_iter().enumerate() {
            let component = (value * scale + bias).round().clamp(0., 1023.) as u32;
            bits |= component << (index * 10);
        }
        data.copy_from_slice(&bits.to_le_bytes());
        return;
    }
    let bytes_per = data.len() / 3;
    for (value, bytes) in rgb.into_iter().zip(data.chunks_exact_mut(bytes_per)) {
        match ty {
            COLOR_BYTE => bytes[0] = (value * 255.).round() as u8,
            COLOR_WORD => bytes.copy_from_slice(&((value * 65535.).round() as u16).to_le_bytes()),
            COLOR_FLOAT => bytes.copy_from_slice(&(value as f32).to_le_bytes()),
            COLOR_FIXED => bytes.copy_from_slice(&((value * 8192.).round() as i16).to_le_bytes()),
            COLOR_HALF => bytes.copy_from_slice(&f32_to_f16(value as f32).to_le_bytes()),
            _ => unreachable!("validated channel type"),
        }
    }
}

#[derive(Clone, Copy)]
struct Format {
    ty: u32,
    channels: u32,
    bytes: u32,
}

impl Format {
    fn layout(self, count: usize) -> Result<(usize, usize), u32> {
        let stride = width(self.channels, self.ty).ok_or(ERROR_INVALID_PARAMETER)?;
        let len = count.checked_mul(stride).ok_or(ERROR_INVALID_PARAMETER)?;
        if len > self.bytes as usize {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        Ok((stride, len))
    }
}

unsafe fn apply(
    transform: HANDLE,
    count: u32,
    source: Format,
    input: *const u8,
    target: Option<Format>,
    output: *mut u8,
) -> Result<(), u32> {
    let tr = get_transform(transform).ok_or(ERROR_INVALID_HANDLE)?;
    if !tr.wcs {
        return Err(ERROR_INVALID_TRANSFORM);
    }
    let n = count as usize;
    if n == 0 || n > 1 << 24 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (src_stride, input_size) = source.layout(n)?;
    let (dst_stride, output_size) = match target {
        Some(format) => format.layout(n)?,
        None => (1, n),
    };
    if !valid(input as usize, input_size, false) || !valid(output as usize, output_size, true) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // Stage all output, allowing overlapping arrays, and commit only after
    // all input values have passed finite-value and length checks.
    let mut staged = Vec::new();
    staged
        .try_reserve_exact(output_size)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    staged.resize(output_size, 0);
    let pixels = std::slice::from_raw_parts(input, input_size);
    for (src, dst) in pixels
        .chunks_exact(src_stride)
        .zip(staged.chunks_exact_mut(dst_stride))
    {
        let (rgb, alpha) = decode(src, source.ty).ok_or(ERROR_INVALID_PARAMETER)?;
        if let Some(format) = target {
            let color = if tr.identity_rgb {
                rgb
            } else {
                tr.dst.xyz_to_rgb(tr.src.rgb_to_xyz(rgb))
            };
            encode(dst, format.ty, color, alpha);
        } else {
            let linear = mul_3x3_vec(tr.dst.from_xyz, tr.src.rgb_to_xyz(rgb));
            let inside = rgb.iter().all(|v| (0.0..=1.0).contains(v))
                && linear.iter().all(|v| (-0.005..=1.005).contains(v));
            dst[0] = if inside { 0 } else { 255 };
        }
    }
    std::ptr::copy_nonoverlapping(staged.as_ptr(), output, output_size);
    Ok(())
}

fn result(status: Result<(), u32>) -> BOOL {
    match status {
        Ok(()) => TRUE,
        Err(error) => {
            set_last_error(error);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn WcsCheckColors(
    transform: HANDLE,
    count: u32,
    channels: u32,
    ty: u32,
    bytes: u32,
    input: *const u8,
    out: *mut u8,
) -> BOOL {
    result(apply(
        transform,
        count,
        Format {
            ty,
            channels,
            bytes,
        },
        input,
        None,
        out,
    ))
}

pub unsafe extern "win64" fn WcsTranslateColors(
    transform: HANDLE,
    count: u32,
    channels: u32,
    ty: u32,
    bytes: u32,
    input: *const u8,
    out_channels: u32,
    out_ty: u32,
    out_bytes: u32,
    out: *mut u8,
) -> BOOL {
    result(apply(
        transform,
        count,
        Format {
            ty,
            channels,
            bytes,
        },
        input,
        Some(Format {
            ty: out_ty,
            channels: out_channels,
            bytes: out_bytes,
        }),
        out,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_subnormal_round_trip_ties_and_packed_xr_alpha() {
        for bits in 0..=u16::MAX {
            let v = f16_to_f32(bits);
            if !v.is_nan() {
                assert_eq!(f32_to_f16(v), bits);
            }
        }
        assert_eq!(f32_to_f16(1.0 + 1.0 / 2048.), 0x3c00);
        assert_eq!(f32_to_f16(1.0 + 3.0 / 2048.), 0x3c02);
        let mut data = [0; 4];
        encode(&mut data, COLOR_XR, [0., 0.5, 1.], 2);
        assert_eq!(
            u32::from_le_bytes(data),
            384 | (639 << 10) | (894 << 20) | (2 << 30)
        );
        assert_eq!(decode(&data, COLOR_XR), Some(([0., 0.5, 1.], 2)));
    }

    unsafe fn open(data: &mut [u8]) -> HANDLE {
        let p = PROFILE {
            dw_type: PROFILE_MEMBUFFER,
            p_profile_data: data.as_mut_ptr().cast(),
            cb_data_size: data.len() as u32,
        };
        OpenColorProfileW(&p, PROFILE_READ, 0, 3)
    }

    #[test]
    fn forced_wcs_transform_rejects_legacy_and_stages_overlapping_arrays() {
        unsafe {
            let srgb = open(&mut builtin_srgb_icc_bytes().clone());
            let linear = open(&mut build_icc_rgb_profile(
                "Linear RGB",
                [0.43606567, 0.22248840, 0.01391602],
                [0.38514709, 0.71687317, 0.09707642],
                [0.14306641, 0.06060791, 0.71409607],
                make_gamma_curv_tag(1.),
                None,
                None,
            ));
            assert!(!srgb.is_null() && !linear.is_null());
            let handles = [srgb, linear];
            let legacy = CreateMultiProfileTransform(handles.as_ptr(), 2, &0, 1, 0, 0);
            let transform = CreateMultiProfileTransform(handles.as_ptr(), 2, &0, 1, WCS_ALWAYS, 0);
            assert!(!legacy.is_null() && !transform.is_null());
            CloseColorProfile(srgb);
            CloseColorProfile(linear);
            let mut bytes = [0xa5u8; 27];
            bytes[1..7].copy_from_slice(&[128, 128, 128, 0, 255, 0]);
            let before = bytes;
            let raw = bytes.as_mut_ptr().add(1);
            assert_eq!(WcsCheckColors(legacy, 2, 3, COLOR_BYTE, 6, raw, raw), FALSE);
            assert_eq!(
                WcsTranslateColors(legacy, 2, 3, COLOR_BYTE, 6, raw, 3, COLOR_FLOAT, 24, raw),
                FALSE
            );
            assert_eq!(
                WcsTranslateColors(transform, 2, 3, COLOR_BYTE, 6, raw, 3, COLOR_FLOAT, 23, raw),
                FALSE
            );
            assert_eq!(
                WcsTranslateColors(transform, 2, 4, COLOR_BYTE, 8, raw, 3, COLOR_FLOAT, 24, raw),
                FALSE
            );
            assert_eq!(bytes, before);

            assert_eq!(
                WcsTranslateColors(transform, 2, 3, COLOR_BYTE, 6, raw, 3, COLOR_FLOAT, 24, raw),
                TRUE
            );
            let values = raw.cast::<[f32; 6]>().read_unaligned();
            assert!(
                values[..3].iter().all(|v| (0.208..0.23).contains(v)),
                "{values:?}"
            );
            assert!(values[3] < 0.01 && values[4] > 0.99 && values[5] < 0.01);
            assert_eq!([bytes[0], bytes[25], bytes[26]], [0xa5; 3]);
            let mut gamut = [0x44; 3];
            raw.cast::<f32>().write_unaligned(-0.25);
            assert_eq!(
                WcsCheckColors(transform, 2, 3, COLOR_FLOAT, 24, raw, gamut.as_mut_ptr()),
                TRUE
            );
            assert_eq!(gamut, [255, 0, 0x44]);
            raw.cast::<f32>().add(4).write_unaligned(f32::NAN);
            gamut.fill(0x44);
            assert_eq!(
                WcsCheckColors(transform, 2, 3, COLOR_FLOAT, 24, raw, gamut.as_mut_ptr()),
                FALSE
            );
            assert_eq!(gamut, [0x44; 3]);
            assert_eq!(DeleteColorTransform(transform), TRUE);
            assert_eq!(DeleteColorTransform(legacy), TRUE);
        }
    }
}
