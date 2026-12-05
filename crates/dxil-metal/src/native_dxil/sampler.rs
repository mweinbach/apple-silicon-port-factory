//! Optional native data in the high half of a sampler's metadata word.
//! The low half is always the bit-exact D3D bias. MSC tables leave the
//! high half clear. The renderer authenticates both halves and the Metal ID
//! against the original description at submission.
//!
//! All supported D3D view dimensions fit u32. No view has an index above
//! 31. Equal min/mag filters make clamping outside that range immaterial
//! for mip selection. Negative sampler maxima are deliberately excluded
//! because an instruction minimum can still distinguish them.
//!
//! Apple9 filters explicit mip levels on a 1/64 grid. Only use the old
//! limits word for endpoints the physical sampler can represent. Packed
//! integer reads can also use exact endpoints independent of that grid.

const LINEAR: u32 = 0xa1;
// The old a2 tag said only that anisotropy was enabled. Never infer a
// limit from it. The new tags carry the actual ratio used by lod.metal.
const ANISOTROPIC_BASE: u32 = 0xb0;
const NEAREST: u32 = 0xa3;
const LAST: u32 = 31 * 64;

fn endpoint(lod: f32) -> Option<u32> {
    let scaled = lod.clamp(0., 31.) * 64.;
    (scaled == scaled as u32 as f32).then_some(scaled as u32)
}

/// No native extension is available for mixed spatial filters, reduction
/// modes or limits that would need rounding. Keep the original slot there.
pub fn limits(filter: u32, anisotropy: u32, min: f32, max: f32) -> Option<u32> {
    if !min.is_finite() || !max.is_finite() || min > max || max < 0. {
        return None;
    }
    let (lo, hi) = (endpoint(min)?, endpoint(max)?);
    // A fractional comparison at a physical clamp can already be
    // rounded to UNORM8 on Apple9 (1/64 becomes 4/255). Only use
    // whole-mip comparison endpoints, then blend the results in MSL.
    let integral = lo % 64 == 0 && hi % 64 == 0;
    if filter & 0x80 != 0 && !integral {
        return None;
    }
    let mode = match filter & !0x80 {
        0 | 0x14 if integral => NEAREST,
        1 | 0x15 => LINEAR,
        0x55 if anisotropy == 1 => LINEAR,
        0x55 if matches!(anisotropy, 2 | 4 | 8 | 16) => ANISOTROPIC_BASE + anisotropy,
        _ => return None,
    };
    Some((mode << 24) | (hi << 12) | lo)
}

pub(super) fn valid(word: u32) -> bool {
    let lo = word & 4095;
    let hi = (word >> 12) & 4095;
    lo <= hi
        && hi <= LAST
        && match word >> 24 {
            LINEAR => true,
            NEAREST => lo % 64 == 0 && hi % 64 == 0,
            mode => matches!(mode.checked_sub(ANISOTROPIC_BASE), Some(2 | 4 | 8 | 16)),
        }
}

// A strict sampler's second word stores the two spatial filter bits
// (point, linear, mag only, min only), then three 3-bit address modes
// and a five-bit border code. XOR clamp so old all-clamp cube samplers
// keep their original 0/1 encoding.
// Comparison samplers never take this path.
const EXACT: u32 = 0x4e00_0000;

/// Return the second slot word and the high half of metadata. If hardware
/// limits are unavailable, split the two original f32 bounds across the
/// spare 48 bits and the low 16 bits of the extended word. Its next byte
/// carries the same mip and anisotropy code as an ordinary limits word.
pub fn native_words(
    filter: u32,
    anisotropy: u32,
    min: f32,
    max: f32,
    address: [u32; 3],
    white: bool,
) -> (u64, u32) {
    native_border_words(filter, anisotropy, min, max, address, [f32::from(white); 4])
}

/// The renderer separately verifies that a used border is one of Metal's
/// three colors. Preserve the sign of each zero in the D3D declaration.
/// Zero and one retain the original transparent black and white codes.
/// Otherwise odd codes carry a nonempty sign mask for transparent black.
/// Even codes carry the RGB sign mask plus one for opaque black.
pub fn native_border_words(
    filter: u32,
    anisotropy: u32,
    min: f32,
    max: f32,
    address: [u32; 3],
    border: [f32; 4],
) -> (u64, u32) {
    let limits = limits(filter, anisotropy, min, max);
    if filter & 0x80 != 0 {
        return (0, limits.unwrap_or(0));
    }
    let mode = match filter {
        0 | 4 | 0x10 | 0x14 => NEAREST,
        1 | 5 | 0x11 | 0x15 => LINEAR,
        0x55 if anisotropy == 1 => LINEAR,
        0x55 if matches!(anisotropy, 2 | 4 | 8 | 16) => ANISOTROPIC_BASE + anisotropy,
        _ => return (0, 0),
    };
    if !min.is_finite()
        || !max.is_finite()
        || min > max
        || address.iter().any(|a| !(1..=5).contains(a))
    {
        return (0, 0);
    }
    let mut spatial = match filter & 0x14 {
        0 => 0,
        0x14 => 1,
        4 => 2,
        _ => 3,
    };
    for (i, a) in address.into_iter().enumerate() {
        spatial |= u64::from(a ^ 3) << (2 + 3 * i);
    }
    if address.contains(&4) {
        let mut signs = 0;
        for (i, c) in border.into_iter().enumerate() {
            signs |= u64::from(c.is_sign_negative()) << i;
        }
        let code = if border == [1.; 4] {
            1
        } else if border == [0., 0., 0., 1.] {
            2 * (signs + 1)
        } else if signs != 0 {
            2 * signs + 1
        } else {
            0
        };
        spatial |= code << 11;
    }
    if let Some(limits) = limits {
        return (spatial, limits);
    }
    let bounds = u64::from(min.to_bits()) << 16 | u64::from(max.to_bits()) << 48;
    (
        spatial | bounds,
        EXACT | (mode << 16) | (max.to_bits() >> 16),
    )
}

/// This tag is meaningful only for freshly linked sampler operands. Other
/// shapes still have to satisfy their original hardware-only restrictions.
pub fn exact(word: u32) -> bool {
    word & 0xff00_0000 == EXACT
}

pub(super) fn valid_slot(spatial: u64, word: u32, comparison: bool) -> bool {
    if word == 0 || comparison {
        return spatial == 0 && (word == 0 || valid(word));
    }
    let border = (spatial >> 11) & 31;
    if border & 1 == 0 && border > 16 {
        return false;
    }
    let address: [u32; 3] = std::array::from_fn(|i| (((spatial >> (2 + i * 3)) & 7) as u32) ^ 3);
    if address.iter().any(|a| !(1..=5).contains(a))
        || (border != 0 && !address.contains(&4))
    {
        return false;
    }
    if !exact(word) {
        return spatial < 65536 && spatial & 3 <= 1 && valid(word);
    }
    let min = f32::from_bits((spatial >> 16) as u32);
    let max = f32::from_bits((word << 16) | (spatial >> 48) as u32);
    let mode = (word >> 16) & 255;
    let filter = match spatial & 3 {
        0 => 0,
        1 => 0x14,
        2 => 4,
        _ => 0x10,
    };
    let (filter, ratio) = match mode {
        NEAREST => (filter, 1),
        LINEAR => (filter | 1, 1),
        m if filter == 0x14 && m > ANISOTROPIC_BASE => (0x55, m - ANISOTROPIC_BASE),
        _ => return false,
    };
    native_words(filter, ratio, min, max, address, false) == (spatial & !(31 << 11), word)
}

/// A legacy table is sufficient for a clamped instruction only if the
/// description proves the exact isotropic, unrestricted linear-mip case.
pub(super) fn full_linear(word: Option<u32>) -> bool {
    word == Some((LINEAR << 24) | (LAST << 12))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_addressing_and_exact_endpoints_are_independent_of_hardware_clamps() {
        for filter in [0, 1, 4, 5, 0x10, 0x11, 0x14, 0x15, 0x55] {
            for address in [[3; 3], [1, 2, 5], [4, 3, 4]] {
                for (lo, hi) in [
                    (-f32::MAX, f32::MAX),
                    (0.125, 1.75),
                    (0.123, 1.123),
                    (-2., -1.),
                ] {
                    let (spatial, word) = native_words(filter, 8, lo, hi, address, true);
                    assert!(valid_slot(spatial, word, false));
                    assert_eq!(exact(word), limits(filter, 8, lo, hi).is_none());
                    for (i, a) in address.iter().enumerate() {
                        assert_eq!(((spatial >> (2 + 3 * i)) & 7) ^ 3, u64::from(*a));
                    }
                    assert_eq!(spatial & 2048 != 0, address.contains(&4));
                    assert!(!valid_slot(
                        (spatial & !(31 << 11)) | (18 << 11),
                        word,
                        false
                    ));
                    if exact(word) {
                        assert_eq!((spatial >> 16) as u32, lo.to_bits());
                        assert_eq!((word << 16) | (spatial >> 48) as u32, hi.to_bits());
                        assert!(!valid_slot(spatial, word, true));
                    }
                }
            }
        }
    }

    #[test]
    fn sampler_limits_do_not_round_or_infer_missing_bits() {
        let full = limits(0x15, 0, -f32::MAX, f32::MAX);
        assert!(full_linear(full));
        assert!(!full_linear(None));
        assert!(!full_linear(limits(0x55, 2, 0., f32::MAX)));
        for filter in [0x15, 0x55] {
            let word = limits(filter, 2, 0.25, 1.25).unwrap();
            assert!(valid(word));
            assert_eq!((word & 4095, (word >> 12) & 4095), (16, 80));
            assert_eq!(limits(filter, 2, 0., 1.25001), None);
            assert_eq!(limits(filter, 2, -2., -1.), None);
        }
        assert!(valid(limits(0, 0, 0., 1.).unwrap()));
        assert_eq!(limits(0, 0, 0., 1.5), None);
        for filter in [0x81, 0x95, 0xd5] {
            assert_eq!(limits(filter, 2, 0., 1.5), None);
            assert!(valid(limits(filter, 2, 0., 2.).unwrap()));
        }
        assert_eq!(limits(0x11, 0, 0., 1.), None);
        for limit in [2, 4, 8, 16] {
            let word = limits(0x55, limit, 0., f32::MAX).unwrap();
            assert_eq!(word >> 24, 0xb0 + limit);
            assert!(valid(word));
        }
        for bad in [
            0, 1, 0xa1000001, 0xa1fff000, 0xa3001000, 0xff000000, 0xa27c0000, 0xb17c0000,
            0xb37c0000, 0xc17c0000,
        ] {
            assert!(!valid(bad));
        }
    }
}
