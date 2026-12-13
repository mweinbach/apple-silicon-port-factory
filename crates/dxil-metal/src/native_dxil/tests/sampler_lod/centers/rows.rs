use super::*;

const SHARED: Passes = Passes {
    cube_centers: true,
    cube_weights: true,
    shared_cube_taps: true,
    ..RGB_WORDS
};

#[test]
fn pair_only_complete_live_interior_rows() {
    assert!(!Passes::NONE.cube_row_reads);
    assert_eq!(
        Passes::default().cube_row_reads,
        cfg!(feature = "experimental-cube-row-reads")
    );
    let opts = CompileOptions::default();
    for (code, rs, level_calls) in [
        (CUBES, image_root(1), false),
        (LAYERS, image_root(3), false),
        (level_calls::CODE, level_calls::layout(), true),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for rgb_split in [false, true] {
            let translate = |passes, cube_row_reads| {
                translate_with_passes(
                    &req,
                    Passes {
                        level_calls,
                        rgb_split,
                        cube_row_reads,
                        ..passes
                    },
                )
                .unwrap()
            };
            for incomplete in [
                Passes {
                    rgb_words: false,
                    ..SHARED
                },
                Passes {
                    cube_centers: false,
                    ..SHARED
                },
                Passes {
                    cube_weights: false,
                    ..SHARED
                },
                Passes {
                    shared_cube_taps: false,
                    ..SHARED
                },
            ] {
                assert_eq!(translate(incomplete, true), translate(incomplete, false));
            }
            let before = translate(SHARED, false);
            let after = translate(SHARED, true);
            if code == LAYERS {
                assert_eq!(before, after);
                continue;
            }
            assert_eq!(before.access, after.access);
            assert!(!before.msl.contains(".block_read<"));
            let header = include_str!(concat!(
                env!("OUT_DIR"),
                "/cube_centers_weighted_shared_rows.metal"
            ));
            let previous = include_str!(concat!(
                env!("OUT_DIR"),
                "/cube_centers_weighted_shared.metal"
            ));
            assert_eq!(after.msl.matches(header).count(), 1);
            assert_eq!(after.msl.replace(header, previous), before.msl);
            assert_eq!(header.matches("#if __METAL_VERSION__ >= 410").count(), 2);
            assert_eq!(header.matches("tex.block_read<2, 1>").count(), 2);
            assert!(header.contains("packed_rgb & use_centers & !any(edge) & (product != 0u)"));
            assert!(header.contains("pair, int2(home), face, m"));
            assert!(header.contains("pair, int2(home) + int2(0, 1), face, m"));
            assert!(header.contains("taps_x = lo.value<1, 0>()"));
            assert!(header.contains("taps_y = hi.value<0, 0>()"));
            assert!(header.contains("tex.sample(point, pf_center_dir("));
            assert!(header.contains("if (diagonal_weight) taps_xy = read(next);"));
            assert_eq!(
                after
                    .optimizations
                    .iter()
                    .filter(|x| x.pass == "cube_row_reads")
                    .count(),
                before
                    .optimizations
                    .iter()
                    .filter(|x| x.pass == "shared_cube_taps")
                    .count()
            );
        }
    }
}

#[test]
fn row_guard_excludes_cross_face_and_zero_weight_neighbors() {
    for power in 0..=10 {
        let side = 1_i32 << power;
        for q in -128_i32..=(side * 256 - 128) {
            // Both axes have this form. The product of the two nonnegative
            // remainders is nonzero exactly when both neighbors contribute.
            let edge = (q as u32) >= ((side - 1) * 256) as u32;
            let active = (q.unsigned_abs() & 255) != 0;
            let left = q.div_euclid(256);
            let interior = left >= 0 && left + 1 < side;
            assert_eq!(!edge && active, interior && q.rem_euclid(256) != 0);
            if !edge && active {
                assert_eq!(left, q.abs() >> 8);
            }
        }
    }
}

#[test]
#[ignore = "requires the offline Metal 4.1 toolchain"]
fn compile_cube_rows_with_both_language_versions() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain, MslCompileOptions};
    let opts = CompileOptions::default();
    for (code, rs, level_calls) in [
        (CUBES, image_root(1), false),
        (level_calls::CODE, level_calls::layout(), true),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for rgb_split in [false, true] {
            let passes = Passes {
                rgb_split,
                level_calls,
                cube_row_reads: true,
                ..SHARED
            };
            let msl = translate_with_passes(&req, passes).unwrap().msl;
            for target in [
                MetalTarget::macos(26, 0),
                MetalTarget::ios(26, 0),
                MetalTarget::ios_simulator(26, 0),
            ] {
                let old = MetalToolchain::discover(target).unwrap();
                assert!(old.compile(&msl).unwrap().starts_with(b"MTLB"));
                let mut target = target;
                target.min_os = (27, 0);
                target.msl = MslCompileOptions::metal41(false);
                let modern = MetalToolchain::discover(target).unwrap();
                assert!(modern.compile(&msl).unwrap().starts_with(b"MTLB"));
            }
        }
    }
}
