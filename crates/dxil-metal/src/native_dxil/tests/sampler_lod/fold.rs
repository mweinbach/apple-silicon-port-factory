use super::*;

// Round the exact rational n / (d * 2^fraction) by integer division.
// All nonzero values here, including n=1 at a corner, are normal binary32.
fn rational(n: u64, d: u64, fraction: i32) -> u32 {
    if n == 0 {
        return 0;
    }
    let mut e = n.ilog2() as i32;
    while (u128::from(n) << 2) < (u128::from(d) << (e + 2)) {
        e -= 1;
    }
    let a = u128::from(n) << (23 - e).max(0);
    let b = u128::from(d) << (e - 23).max(0);
    let q = (a / b) as u32;
    let rem = (a % b) * 2;
    let up = rem > b || (rem == b && q & 1 != 0);
    (((127 + e - fraction) as u32) << 23) + (q - (1 << 23)) + u32::from(up)
}

fn fold(n: u64, thirds: bool, fraction: i32, sticky: bool) -> u32 {
    let hi = (n >> 32) as u32;
    let lo = n as u32;
    let k = hi.leading_zeros();
    let drop = 32 - k;
    assert!(drop <= 28);
    let top = (hi << (k & 31)) | (lo >> drop);
    assert_eq!(u64::from(top), n >> drop);
    let extra = if thirds && hi == 0 {
        lo.leading_zeros().min(31)
    } else {
        0
    };
    let num = top << extra;
    let q = if thirds { num / 3 } else { num };
    let lost = (thirds && q * 3 != num) || top << drop != lo;
    let scale = f32::from_bits(((127 - fraction + drop as i32 - extra as i32) as u32) << 23);
    (((q | u32::from(sticky && lost)) as f32) * scale).to_bits()
}

#[test]
fn recover_every_dropped_bit_that_can_affect_rounding() {
    for (d, fraction) in [(1u64, 36), (3, 36), (1, 44)] {
        let mut detected = 0;
        let mut check = |n: u64| {
            if n >= 1 << 60 {
                return;
            }
            let want = rational(n, d, fraction);
            assert_eq!(fold(n, d == 3, fraction, true), want, "n={n} d={d}");
            detected += usize::from(fold(n, d == 3, fraction, false) != want);
        };
        check(0);
        for i in 0..60 {
            for n in [(1u64 << i) - 1, 1u64 << i, (1u64 << i) + 1] {
                check(n);
            }
        }
        // Both parities, carry into the exponent, and either side of a tie.
        for shift in 0..36 {
            for q in [1 << 23, (1 << 23) + 1, (1 << 24) - 2, (1 << 24) - 1] {
                let mid = ((q * 2 + 1) << shift) * d;
                check(mid - 1);
                check(mid);
                check(mid + 1);
            }
        }
        assert!(detected > 0);
    }
}

#[test]
fn change_only_the_unsigned_accumulator_normalization() {
    assert!(!Passes::NONE.rgb_fold);
    assert_eq!(
        Passes::default().rgb_fold,
        cfg!(feature = "experimental-rgb-fold")
    );
    let opts = CompileOptions::default();
    let before = include_str!(concat!(env!("OUT_DIR"), "/rgb.metal"));
    let after = include_str!(concat!(env!("OUT_DIR"), "/rgb_fold.metal"));
    assert_ne!(before, after);
    assert!(after.contains("uint4 drop = 32u - k;"));
    for (bytes, rs) in [
        (CUBES, image_root(1)),
        (LAYERS, image_root(3)),
        (sample_run::CODE, sample_run::layout()),
    ] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        for base in [
            Passes::NONE,
            RGB_WORDS,
            Passes {
                rgb_split: true,
                cube_centers: true,
                cube_weights: true,
                volume_weights: true,
                volume_planes: true,
                ..RGB_WORDS
            },
        ] {
            let tr = |rgb_fold| translate_with_passes(&req, Passes { rgb_fold, ..base }).unwrap();
            let original = tr(false);
            let mut candidate = tr(true);
            assert_eq!(candidate, tr(true));
            if base.rgb_words {
                assert_eq!(original.msl.matches(before).count(), 1);
                assert_eq!(candidate.msl.matches(after).count(), 1);
                assert!(!candidate.msl.contains("PF_RGB_FOLD"));
                candidate.msl = candidate.msl.replacen(after, before, 1);
                assert!(candidate.optimizations.iter().any(|o| o.pass == "rgb_fold"));
                candidate.optimizations.retain(|o| o.pass != "rgb_fold");
            }
            assert_eq!(candidate, original);
        }
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_folded_packed_sums_for_each_target() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    for (code, rs) in [
        (CUBES, image_root(1)),
        (sample_run::CODE, sample_run::layout()),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for rgb_split in [true, false] {
            let msl = translate_with_passes(
                &req,
                Passes {
                    rgb_split,
                    rgb_fold: true,
                    volume_weights: true,
                    cube_centers: true,
                    cube_weights: true,
                    ..RGB_WORDS
                },
            )
            .unwrap()
            .msl;
            for target in [
                MetalTarget::macos(26, 0),
                MetalTarget::ios(26, 0),
                MetalTarget::ios_simulator(26, 0),
            ] {
                assert!(MetalToolchain::discover(target)
                    .unwrap()
                    .compile(&msl)
                    .unwrap()
                    .starts_with(b"MTLB"));
            }
        }
    }
}
