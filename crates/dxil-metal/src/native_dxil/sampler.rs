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
//! Apple9 filters explicit mip levels on a 1/64 grid. Only pack endpoints
//! that the physical sampler can represent. MSL interpolates between
//! neighboring mips, shortened to those endpoints when necessary.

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

/// A legacy table is sufficient for a clamped instruction only if the
/// description proves the exact isotropic, unrestricted linear-mip case.
pub(super) fn full_linear(word: Option<u32>) -> bool {
    word == Some((LINEAR << 24) | (LAST << 12))
}

#[cfg(test)]
mod tests {
    use super::*;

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
