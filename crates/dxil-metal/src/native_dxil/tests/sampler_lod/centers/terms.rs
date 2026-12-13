use super::*;

const WEIGHTED: Passes = Passes {
    cube_centers: true,
    cube_weights: true,
    ..RGB_WORDS
};

#[test]
fn change_only_the_masked_rgb_tail_of_the_weighted_filter() {
    assert!(!Passes::NONE.cube_terms);
    assert_eq!(
        Passes::default().cube_terms,
        cfg!(feature = "experimental-cube-terms")
    );
    let opts = CompileOptions::default();
    for (code, rs, level_calls) in [
        (CUBES, image_root(1), false),
        (LAYERS, image_root(3), false),
        (level_calls::CODE, level_calls::layout(), true),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for passes in [
            Passes::NONE,
            Passes {
                rgb_words: false,
                ..WEIGHTED
            },
            Passes {
                cube_weights: false,
                ..WEIGHTED
            },
            Passes {
                cube_centers: false,
                ..WEIGHTED
            },
        ] {
            assert_eq!(
                translate_with_passes(&req, passes).unwrap(),
                translate_with_passes(
                    &req,
                    Passes {
                        cube_terms: true,
                        ..passes
                    }
                )
                .unwrap()
            );
        }
        // Exercise all valid header combinations, including the guarded
        // signed path that must keep its own conditional additions.
        for bits in 0_u32..64 {
            let bit = |n: u32| bits & (1 << n) != 0;
            let p = Passes {
                level_calls,
                rgb_split: bit(0),
                shared_cube_taps: bit(1),
                cube_row_reads: bit(2),
                cube_unit_solo: bit(3),
                cube_unit_run6: bit(4),
                cube_cell_reads: bit(5),
                ..WEIGHTED
            };
            if (!p.shared_cube_taps && (p.cube_row_reads || p.cube_unit_solo))
                || (!p.cube_unit_solo && (p.cube_unit_run6 || p.cube_cell_reads))
            {
                continue;
            }
            let plain = translate_with_passes(&req, p).unwrap();
            let mut reduced = translate_with_passes(
                &req,
                Passes {
                    cube_terms: true,
                    ..p
                },
            )
            .unwrap();
            if code == LAYERS {
                assert_eq!(plain, reduced);
                continue;
            }
            let count = |name| {
                reduced
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == name)
                    .count()
            };
            assert!(count("cube_terms") > 0);
            assert_eq!(count("cube_terms"), count("cube_weights"));
            reduced.optimizations.retain(|o| o.pass != "cube_terms");
            let start = "pf_packed_add(sum, first, primary_weight);";
            let end = "return corner ? pf_packed_thirds(sum)";
            let tail = |s: &str| {
                let a = s.find(start).unwrap() + start.len();
                a..a + s[a..].find(end).unwrap()
            };
            let range = tail(&reduced.msl);
            let body = &reduced.msl[range.clone()];
            assert_eq!(body.matches("pf_packed_add(").count(), 3);
            assert!(!body.contains("if ("));
            for call in [
                "sum, x, weights.x",
                "sum, y, weights.y",
                "sum, z, diagonal_weight",
            ] {
                assert!(body.contains(call));
            }
            reduced
                .msl
                .replace_range(range, &plain.msl[tail(&plain.msl)]);
            assert_eq!(plain, reduced);
        }
    }
}

#[test]
fn first_tap_always_participates_in_the_special_value_maximum() {
    for x in 0..256_u32 {
        for y in 0..256_u32 {
            for corner in [false, true] {
                let span = if corner { 768 } else { 256 };
                let product = x * y;
                let side = |f| span * f - (product << u32::from(corner));
                let diagonal = if corner { 0 } else { product };
                let first = span * 256 - side(x) - side(y) - diagonal;
                let base = (256 - x) * (256 - y);
                assert_eq!(first, if corner { 3 * base + product } else { base });
                assert!(first > 0);
                assert_eq!(side(x) == 0, x == 0);
                assert_eq!(side(y) == 0, y == 0);
                assert_eq!(diagonal == 0, corner || x == 0 || y == 0);
            }
        }
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_masked_rgb_terms_for_each_target() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain, MslCompileOptions};
    let opts = CompileOptions::default();
    let rs = image_root(1);
    let req = CompileRequest::new(CUBES, Some(&rs), &opts);
    for rgb_split in [false, true] {
        for shared_cube_taps in [false, true] {
            let passes = Passes {
                rgb_split,
                shared_cube_taps,
                cube_terms: true,
                cube_row_reads: shared_cube_taps,
                cube_unit_solo: shared_cube_taps,
                cube_cell_reads: shared_cube_taps,
                ..WEIGHTED
            };
            let msl = translate_with_passes(&req, passes).unwrap().msl;
            for mut target in [
                MetalTarget::macos(26, 0),
                MetalTarget::ios(26, 0),
                MetalTarget::ios_simulator(26, 0),
            ] {
                if shared_cube_taps {
                    target.min_os = (27, 0);
                    target.msl = MslCompileOptions::metal41(false);
                }
                assert!(MetalToolchain::discover(target)
                    .unwrap()
                    .compile(&msl)
                    .unwrap()
                    .starts_with(b"MTLB"));
            }
        }
    }
}
