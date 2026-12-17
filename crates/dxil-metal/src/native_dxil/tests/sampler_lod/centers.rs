use super::*;

mod rows;
mod terms;
mod units;

#[test]
fn cached_cube_requires_live_half_metadata_and_a_fixed_cube() {
    assert_eq!(
        Passes::default().cached_cube,
        cfg!(feature = "experimental-cached-cube")
    );
    let opts = CompileOptions::default();
    let rs = image_root(1);
    let req = CompileRequest::new(CUBES, Some(&rs), &opts);
    for (uniform_cube, rgb_words, level_calls, cube_centers) in [
        (false, true, false, false),
        (true, false, false, false),
        (true, true, true, false),
        (true, true, false, true),
        (true, true, false, false),
    ] {
        let run = |cached_cube| {
            translate_with_passes(
                &req,
                Passes {
                    uniform_cube,
                    cached_cube,
                    rgb_words,
                    level_calls,
                    cube_centers,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let mut before = run(false);
        let mut after = run(true);
        if !uniform_cube || !rgb_words || level_calls || cube_centers {
            assert_eq!(before, after);
            continue;
        }
        assert_eq!(after.msl.matches("return pf_cube_cached(").count(), 1);
        assert!(!after.msl.contains("pf_uniform_cube("));
        assert!(after
            .msl
            .contains("linear && (pf_image & 255u) == 10u && uint(t.meta) == 0u"));
        assert!(after
            .msl
            .contains("smp.meta == 0xa17c000000000000ul && smp.spatial == 1ul"));
        for name in [
            "return pf_cube_spatial(",
            "pf_packed_filter(",
            "is_null_texture(",
        ] {
            assert_eq!(
                before.msl.matches(name).count(),
                after.msl.matches(name).count()
            );
        }
        before.optimizations.retain(|o| o.pass != "uniform_cube");
        after.optimizations.retain(|o| o.pass != "cached_cube");
        after.msl.clone_from(&before.msl);
        assert_eq!(before, after);
    }
}

#[test]
fn uniform_cube_only_specializes_inline_non_array_levels() {
    assert!(!Passes::NONE.uniform_cube);
    assert_eq!(
        Passes::default().uniform_cube,
        cfg!(feature = "experimental-uniform-cube")
    );
    let opts = CompileOptions::default();
    let rs = image_root(1);
    let req = CompileRequest::new(CUBES, Some(&rs), &opts);
    for (rgb_words, level_calls, cube_centers) in [
        (false, false, false),
        (true, true, false),
        (true, false, true),
        (true, false, false),
    ] {
        let translate = |uniform_cube| {
            translate_with_passes(
                &req,
                Passes {
                    uniform_cube,
                    rgb_words,
                    level_calls,
                    cube_centers,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = translate(false);
        let mut after = translate(true);
        if !rgb_words || level_calls || cube_centers {
            assert_eq!(before, after);
            continue;
        }
        // Both a cube and an array sample are present alongside gathers.
        assert_eq!(after.msl.matches("pf_uniform_cube(pf_cube,").count(), 1);
        assert!(after
            .msl
            .contains("smp.meta == 0xa17c000000000000ul && smp.spatial == 1ul"));
        assert!(after
            .msl
            .contains("(pf_image & 255u) == 10u && uint(t.meta) == 0u"));
        for token in [
            "pf_packed_filter(",
            "return pf_cube_spatial(",
            "is_null_texture(",
        ] {
            assert_eq!(
                before.msl.matches(token).count(),
                after.msl.matches(token).count()
            );
        }
        assert_eq!(after.optimizations.len(), before.optimizations.len() + 1);
        after.optimizations.retain(|o| o.pass != "uniform_cube");
        after.msl = before.msl.clone();
        assert_eq!(before, after);
    }
}

#[test]
fn keep_the_checked_filter_and_original_slot_at_every_site() {
    assert!(!Passes::NONE.cube_centers);
    assert_eq!(
        Passes::default().cube_centers,
        cfg!(feature = "experimental-cube-centers")
    );
    let opts = CompileOptions::default();
    for (code, outputs) in [(CUBES, 1), (LAYERS, 3)] {
        let rs = image_root(outputs);
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let translate = |passes| translate_with_passes(&req, passes).unwrap();
        assert_eq!(
            translate(Passes {
                cube_centers: true,
                ..Passes::NONE
            }),
            translate_unoptimized(&req).unwrap()
        );
        for rgb_split in [false, true] {
            let passes = Passes {
                rgb_split,
                ..RGB_WORDS
            };
            let before = translate(passes);
            let mut after = translate(Passes {
                cube_centers: true,
                ..passes
            });
            if code == LAYERS {
                assert_eq!(before, after);
                continue;
            }
            // This entry also uses a cube array and both kinds of gather.
            // Only the non-array explicit cube level may select a point tap.
            assert_eq!(
                after
                    .optimizations
                    .iter()
                    .filter(|c| c.pass == "cube_centers")
                    .count(),
                1
            );
            assert_eq!(
                after
                    .msl
                    .matches("pf_center_supported(t.meta, linear, pf_side)")
                    .count(),
                1
            );
            let sum = if rgb_split {
                "PFRgbSplit"
            } else {
                "PFRgbSum<36>"
            };
            assert!(after
                .msl
                .contains(&format!("return pf_center_filter<{sum}>(pf_tex, m,")));
            assert_eq!(
                after
                    .msl
                    .matches(&format!("return pf_cube_spatial<{sum}>"))
                    .count(),
                2
            );
            assert_eq!(after.msl.matches("return pf_cube_spatial(").count(), 2);
            assert!(after
                .msl
                .contains("tex.sample(point, pf_center_dir(face, d, u, v), level(float(m)))"));
            let header = concat!(
                "\n",
                include_str!(concat!(env!("OUT_DIR"), "/cube_centers.metal"))
            );
            assert_eq!(after.msl.matches(header).count(), 1);
            after.msl = after
                .msl
                .replacen(header, "", 1)
                .replace(
                    "int(pf_side), linear, read_texel",
                    "int(pf_tex.get_width(m)), linear, read_texel",
                )
                .split_inclusive('\n')
                .filter(|line| {
                    !line.contains("uint pf_side = ") && !line.contains("if (pf_center_supported(")
                })
                .collect();
            after.optimizations.retain(|c| c.pass != "cube_centers");
            assert_eq!(before, after);
        }
        let mut ir = imported(code);
        ir.disable_optimizations = true;
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        let flags = Passes {
            cube_centers: true,
            cube_weights: true,
            ..RGB_WORDS
        };
        assert!(link_access(&mut ir, Some(&rs), &mut plan, Some(flags))
            .unwrap()
            .is_empty());
        assert!(!plan.cube_centers && !plan.cube_weights && !plan.rgb_words);
    }
}

#[test]
fn dyadic_centers_survive_seam_rotation_and_half_coordinates() {
    // The point sampler always sees one strict major of magnitude N.
    // The two minor projections are odd numerators shifted by -N.
    // Crossing either edge replaces the old major by +/-(N - 1),
    // which lands at the first or last texel, including a unit face.
    for shift in 0..=10 {
        let side = 1i32 << shift;
        let n = side as f32;
        for i in 0..side {
            let minor = 2 * i + 1 - side;
            for (component, expected) in [
                (minor, i),
                (-minor, side - 1 - i),
                (side - 1, side - 1),
                (1 - side, 0),
            ] {
                assert!(component.abs() < side);
                let ratio = component as f32 / n;
                let unit = ratio * 0.5 + 0.5;
                assert_eq!(unit * n, expected as f32 + 0.5);
                // Every center has at most eleven significant binary
                // digits, even after reflection across the face.
                assert_eq!((unit * 2048.0).fract(), 0.0);
            }
        }
    }
    // An odd width cannot use the same representability argument.
    assert_ne!((0.5f32 / 3.0 * 2048.0).fract(), 0.0);
}

#[test]
fn share_only_the_selected_cube_footprint_and_keep_both_accumulators() {
    assert!(!Passes::NONE.shared_cube_taps);
    assert_eq!(
        Passes::default().shared_cube_taps,
        cfg!(feature = "experimental-shared-cube-taps")
    );
    let opts = CompileOptions::default();
    let weighted = Passes {
        cube_weights: true,
        cube_centers: true,
        ..RGB_WORDS
    };
    for (code, rs, level_calls) in [
        (CUBES, image_root(1), false),
        (LAYERS, image_root(3), false),
        (level_calls::CODE, level_calls::layout(), true),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let translate = |passes| translate_with_passes(&req, passes).unwrap();
        let shared = |passes| {
            translate(Passes {
                shared_cube_taps: true,
                ..passes
            })
        };
        for incomplete in [
            Passes {
                rgb_words: false,
                ..weighted
            },
            Passes {
                cube_centers: false,
                ..weighted
            },
            Passes {
                cube_weights: false,
                ..weighted
            },
        ] {
            assert_eq!(shared(incomplete), translate(incomplete));
        }
        for rgb_split in [false, true] {
            let passes = Passes {
                rgb_split,
                level_calls,
                ..weighted
            };
            let before = translate(passes);
            let after = shared(passes);
            if code == LAYERS {
                assert_eq!(before, after);
                continue;
            }
            assert_eq!(
                after
                    .optimizations
                    .iter()
                    .filter(|c| c.pass == "shared_cube_taps")
                    .count(),
                before
                    .optimizations
                    .iter()
                    .filter(|c| c.pass == "cube_weights")
                    .count()
            );
            assert_eq!(after.msl.matches("return pf_center_filter<").count(), 1);
            assert!(after.msl.contains(
                "pf_center_supported(t.meta, linear, pf_side), (pf_image & 255u) == 26u)"
            ));
            assert!(after.msl.contains("if (packed_rgb && use_centers)"));
            assert!(!before.msl.contains("if (!packed_rgb)"));
            let header = include_str!(concat!(
                env!("OUT_DIR"),
                "/cube_centers_weighted_shared.metal"
            ));
            assert_eq!(after.msl.matches(header).count(), 1);
            let (common, narrow) = header.split_once("    // Inactive channels").unwrap();
            assert!(common.contains("PFPlaneSum wide = {}"));
            assert!(
                common.contains("return corner ? pf_packed_thirds(wide) : pf_packed_result(wide)")
            );
            assert!(narrow.contains("high <= min(e + (corner ? 7u : 9u), 142u)"));
            assert_eq!(
                before.msl.matches("return pf_cube_spatial(").count(),
                after.msl.matches("return pf_cube_spatial(").count() + 1
            );
            for needle in [
                "is_null_texture(",
                "pf_packed_filter(",
                "pf_level_color,",
                "pf_cube_project(",
                "pf_center_supported(",
            ] {
                assert_eq!(
                    before.msl.matches(needle).count(),
                    after.msl.matches(needle).count(),
                    "{needle}"
                );
            }
        }
    }
}

#[test]
fn bound_weights_only_after_authentication_and_keep_the_live_read_fallback() {
    assert!(!Passes::NONE.cube_weights);
    assert_eq!(
        Passes::default().cube_weights,
        cfg!(feature = "experimental-cube-weights")
    );
    let opts = CompileOptions::default();
    for (code, outputs) in [(CUBES, 1), (LAYERS, 3)] {
        let rs = image_root(outputs);
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let translate = |passes| translate_with_passes(&req, passes).unwrap();
        for passes in [
            Passes::NONE,
            RGB_WORDS,
            Passes {
                cube_centers: true,
                ..Passes::NONE
            },
        ] {
            assert_eq!(
                translate(Passes {
                    cube_weights: true,
                    ..passes
                }),
                translate(passes)
            );
        }
        for rgb_split in [false, true] {
            let passes = Passes {
                rgb_split,
                cube_centers: true,
                ..RGB_WORDS
            };
            let before = translate(passes);
            let mut after = translate(Passes {
                cube_weights: true,
                ..passes
            });
            if code == LAYERS {
                assert_eq!(before, after);
                continue;
            }
            assert_eq!(
                after
                    .optimizations
                    .iter()
                    .filter(|c| c.pass == "cube_weights")
                    .count(),
                1
            );
            let sum = if rgb_split {
                "PFRgbSplit"
            } else {
                "PFRgbSum<36>"
            };
            let live = "pf_center_supported(t.meta, linear, pf_side)";
            let site = "pf_tex, m, pf_cube.face, pf_cube.uv, int(pf_side)";
            let packed = "if ((pf_image & 255u) == 26u) return";
            let fast = format!("{packed} pf_center_filter<{sum}>({site}, linear, {live});");
            let slow = format!("if ({live}) return pf_center_filter<{sum}>({site});\n              {packed} pf_cube_spatial<{sum}>(pf_cube.face, pf_cube.uv, int(pf_side), linear, read_texel);");
            assert_eq!(after.msl.matches(&fast).count(), 1);
            assert!(!before.msl.contains("if (use_centers)"));
            let old = include_str!(concat!(env!("OUT_DIR"), "/cube_centers.metal"));
            let new = include_str!(concat!(env!("OUT_DIR"), "/cube_centers_weighted.metal"));
            for required in [
                "if (!linear)",
                "if (use_centers)",
                "first = tex.read(home, face, m)",
                "high <= min(e + (corner ? 7u : 9u), 142u)",
                "return fma(hi - lo, fy, lo)",
                "quotient | sticky",
                "return corner ? pf_packed_thirds(sum) : pf_packed_result(sum)",
            ] {
                assert!(new.contains(required), "{required}");
            }
            after.msl = after.msl.replace(new, old).replace(&fast, &slow);
            after.optimizations.retain(|c| c.pass != "cube_weights");
            assert_eq!(before, after);
        }
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_centers_with_inline_and_shared_cube_levels() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    for (code, rs, level_calls) in [
        (CUBES, image_root(1), false),
        (level_calls::CODE, level_calls::layout(), true),
    ] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for (rgb_split, cube_weights, shared_cube_taps) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (true, true, false),
            (false, true, true),
            (true, true, true),
        ] {
            let t = translate_with_passes(
                &req,
                Passes {
                    cube_centers: true,
                    cube_weights,
                    shared_cube_taps,
                    level_calls,
                    rgb_split,
                    ..RGB_WORDS
                },
            )
            .unwrap();
            assert_eq!(t.msl.matches("return pf_center_filter<").count(), 1);
            assert_eq!(t.msl.contains("= pf_compute_level"), level_calls);
            for target in [
                MetalTarget::macos(26, 0),
                MetalTarget::ios(26, 0),
                MetalTarget::ios_simulator(26, 0),
            ] {
                let tool = MetalToolchain::discover(target).unwrap();
                assert!(tool.compile(&t.msl).unwrap().starts_with(b"MTLB"));
            }
        }
    }
}
