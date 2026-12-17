use super::*;

fn shapes(passes: Passes) -> Translation {
    let rs = root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 8, 0)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 2, 0)]),
    ]);
    let opts = CompileOptions::default();
    let code = include_bytes!("../fixtures/sampler_shapes.dxil");
    translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
}

#[test]
fn instruction_clamp_covers_each_view_and_only_the_selected_sampler() {
    for passes in [Passes::NONE, Passes::default()] {
        let t = shapes(passes);
        let state = t
            .access
            .iter()
            .position(|a| a.kind == ResourceKind::Sampler && !a.comparison)
            .unwrap() as u32;
        assert_eq!(
            t.access
                .iter()
                .filter(|a| a.packed_samplers.is_some())
                .count(),
            7
        );
        for a in &t.access {
            let expected = (a.sampled && !a.comparison).then_some(std::slice::from_ref(&state));
            assert_eq!(a.packed_samplers.as_deref(), expected);
        }
        assert_eq!(t.msl.matches("bool pf_empty =").count(), 11);
        assert!(t.msl.contains("pf_isotropic_lod(dfdx("));
        assert!(t
            .msl
            .contains("float3(t.tex.get_width(), t.tex.get_height(), t.tex.get_depth())"));
        assert_eq!(
            t.msl.matches("float pf_requested = pf_cube_lod(").count(),
            4
        );
        // Cube face selection supplies its own addressing. Only the
        // ordinary packed helper consumes the sampler address word.
        assert_eq!(
            t.msl.matches("ulong pf_state = smp.spatial;").count(),
            t.msl.matches("uint(pf_state)").count()
        );
        let samplers = t
            .access
            .iter()
            .filter(|a| a.kind == ResourceKind::Sampler)
            .map(|a| (a.register, a.instruction_clamp, a.sampler_lod, a.zero_bias))
            .collect::<Vec<_>>();
        assert_eq!(
            samplers,
            [
                (0, Some(true), SamplerLod::DimensionAware, false),
                (1, Some(false), SamplerLod::DimensionAware, false),
            ]
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode macOS, iOS and Simulator Metal toolchains"]
fn offline_clamp_shapes() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for passes in [Passes::NONE, Passes::default()] {
            let library = tools.compile(&shapes(passes).msl).unwrap();
            assert!(library.starts_with(b"MTLB"));
        }
        eprintln!("compiled both clamp variants for {target:?}");
    }
}

mod zero_axis;

const FIXED_AXIS: Passes = Passes {
    fixed_axis: true,
    ..Passes::NONE
};

#[test]
fn fixed_axis_preserves_sampling_and_skips_cubes() {
    let opts = CompileOptions::default();
    for (code, outputs, sites) in [(LAYERS, 3, 1), (CUBES, 1, 0)] {
        let rs = image_root(outputs);
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for (rgb_words, original, fused) in [
            (false, packed_filter::PACKED_MSL, packed_filter::PACKED_AXIS),
            (
                true,
                packed_filter::PACKED_RGB,
                packed_filter::PACKED_RGB_AXIS,
            ),
        ] {
            let base = translate_with_passes(
                &req,
                Passes {
                    rgb_words,
                    ..Passes::NONE
                },
            )
            .unwrap();
            let mut opt = translate_with_passes(
                &req,
                Passes {
                    rgb_words,
                    ..FIXED_AXIS
                },
            )
            .unwrap();
            assert_eq!(opt.optimizations.len(), base.optimizations.len() + sites);
            assert_eq!(opt.msl.matches(fused).count(), sites);
            assert!(!base.msl.contains("12582912.0f"));
            assert!(!opt.msl.contains("PF_FIXED_AXIS"));
            opt.optimizations.retain(|o| o.pass != "fixed_axis");
            opt.msl = opt.msl.replace(fused, original);
            assert_eq!(opt, base);
        }
        let mut ir = imported(code);
        ir.disable_optimizations = true;
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        assert!(link_access(&mut ir, Some(&rs), &mut plan, Some(FIXED_AXIS))
            .unwrap()
            .is_empty());
        assert!(!plan.fixed_axis);
    }
    assert_eq!(shapes(FIXED_AXIS), shapes(Passes::NONE));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn offline_fixed_axis_with_both_accumulators() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = image_root(3);
    let req = CompileRequest::new(LAYERS, Some(&rs), &opts);
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for rgb_words in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    rgb_words,
                    plane_words: true,
                    ..FIXED_AXIS
                },
            )
            .unwrap();
            assert!(t.msl.contains("12582912.0f"));
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}

const PLANE_WORDS: Passes = Passes {
    plane_words: true,
    ..Passes::NONE
};

#[test]
fn plane_words_only_change_spatial_arithmetic() {
    let opts = CompileOptions::default();
    for (code, outputs, sites) in [(LAYERS, 3, 1), (CUBES, 1, 2)] {
        let rs = image_root(outputs);
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for rgb_words in [false, true] {
            let passes = Passes {
                rgb_words,
                ..Passes::NONE
            };
            let base = translate_with_passes(&req, passes).unwrap();
            let mut opt = translate_with_passes(
                &req,
                Passes {
                    plane_words: true,
                    ..passes
                },
            )
            .unwrap();
            assert!(base.msl.contains("ulong4 value;"));
            assert!(!base.msl.contains("PF_PLANE_WORDS"));
            assert!(!opt.msl.contains("PF_PLANE_WORDS"));
            assert_eq!(opt.msl.matches(packed_filter::LOD_PLANE).count(), 1);
            assert_eq!(opt.optimizations.len(), sites + base.optimizations.len());
            opt.optimizations.retain(|o| o.pass != "plane_words");
            opt.msl = opt
                .msl
                .replace(packed_filter::LOD_PLANE, packed_filter::LOD_MSL);
            assert_eq!(opt, base);
        }

        let mut ir = imported(code);
        ir.disable_optimizations = true;
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        assert!(
            link_access(&mut ir, Some(&rs), &mut plan, Some(PLANE_WORDS))
                .unwrap()
                .is_empty()
        );
        assert!(!plan.plane_words);
    }
    assert_eq!(shapes(PLANE_WORDS), shapes(Passes::NONE));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn offline_plane_words_preserve_cube_and_array_overloads() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (code, outputs) in [(LAYERS, 3), (CUBES, 1)] {
            let rs = image_root(outputs);
            let req = CompileRequest::new(code, Some(&rs), &opts);
            for rgb_words in [false, true] {
                let passes = Passes {
                    rgb_words,
                    ..PLANE_WORDS
                };
                let t = translate_with_passes(&req, passes).unwrap();
                assert!(t.msl.contains(packed_filter::LOD_PLANE));
                assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
            }
        }
    }
}

mod centers;
mod fold;
mod plane;
mod split;

const RGB_WORDS: Passes = Passes {
    rgb_words: true,
    ..Passes::NONE
};

#[test]
fn unsigned_accumulation_checks_the_live_image_and_leaves_gathers_alone() {
    let opts = CompileOptions::default();
    for (code, outputs, sites, filter) in [
        (LAYERS, 3, 1, "pf_packed_spatial"),
        (CUBES, 1, 2, "pf_cube_spatial"),
    ] {
        let rs = image_root(outputs);
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let mut base = translate_unoptimized(&req).unwrap();
        let mut t = translate_with_passes(&req, RGB_WORDS).unwrap();
        assert_eq!(
            t,
            translate_with_passes(
                &req,
                Passes {
                    volume_weights: true,
                    ..RGB_WORDS
                }
            )
            .unwrap()
        );
        assert!(!base.msl.contains("PFRgbSum"));
        // The ordinary shader must not instantiate a template variant
        // or contain a separate function for the volume tap loop.
        let parameter = if filter == "pf_cube_spatial" {
            "class Sum = PFPlaneSum"
        } else {
            "class Plane = PFPlaneSum"
        };
        assert!(!base.msl.contains(parameter));
        assert!(!base.msl.contains("pf_volume_taps("));
        assert!(t.msl.contains(parameter));
        for src in [&base.msl, &t.msl] {
            assert!(!src.contains("PF_RGB_WORDS"));
        }
        assert_eq!(t.optimizations.len(), sites);
        assert!(t.optimizations.iter().all(|o| o.pass == "rgb_words"));
        let guard = format!("if ((pf_image & 255u) == 26u) return {filter}<PFRgbSum<36>");
        assert_eq!(t.msl.matches(&guard).count(), sites);
        assert_eq!(t.msl.matches(&format!("return {filter}(")).count(), sites);
        t.optimizations.clear();
        t.msl.clear();
        base.msl.clear();
        assert_eq!(t, base);

        let mut ir = imported(code);
        ir.disable_optimizations = true;
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        assert!(link_access(&mut ir, Some(&rs), &mut plan, Some(RGB_WORDS))
            .unwrap()
            .is_empty());
        assert!(!plan.rgb_words);
    }
    assert_eq!(shapes(RGB_WORDS), shapes(Passes::NONE));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn offline_rgb_with_and_without_direct_zero_lod() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (code, outputs) in [(LAYERS, 3), (CUBES, 1)] {
            let rs = image_root(outputs);
            let req = CompileRequest::new(code, Some(&rs), &opts);
            for direct_zero_lod in [false, true] {
                let passes = Passes {
                    direct_zero_lod,
                    ..RGB_WORDS
                };
                let t = translate_with_passes(&req, passes).unwrap();
                assert!(t.msl.contains("PFRgbSum<36>"));
                assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
            }
        }
    }
}

const ZERO_LOD: Passes = Passes {
    direct_zero_lod: true,
    ..Passes::NONE
};

#[test]
fn direct_zero_lod_is_local_to_explicit_compute_samples() {
    let opts = CompileOptions::default();
    let rs = image_root(3);
    let req = CompileRequest::new(LAYERS, Some(&rs), &opts);
    let base = translate_unoptimized(&req).unwrap();
    let t = translate_with_passes(&req, ZERO_LOD).unwrap();
    assert_eq!(t.access, base.access);
    assert_eq!(t.reflection, base.reflection);
    assert_eq!(t.optimizations.len(), 1);
    assert_eq!(t.optimizations[0].pass, "direct_zero_lod");
    assert_eq!(t.msl.matches("level(0.0f)").count(), 1);
    let id = t.optimizations[0].value.unwrap();
    let call = format!("v{id} = pf_direct_slow{id}(");
    assert!(t.msl.contains(&call));
    let def = format!("static __attribute__((noinline)) float4 pf_direct_slow{id}(");
    let (_, full) = t.msl.split_once(&def).unwrap();
    assert!(full.contains("pf_word != 0u && (pf_word >> 24) != 0x4eu"));
    assert!(full.contains("return pf_level_color(0u, false, pf_mapped_color("));
    assert!(full.contains("= pf_packed_filter("));
    assert!(t.msl.contains("= pf_filter_lod("));
    assert!(!t.msl.contains("[=]()"));
    assert!(!base.msl.contains(&call));
    assert_eq!(
        translate(&req)
            .unwrap()
            .optimizations
            .iter()
            .any(|c| c.pass == "direct_zero_lod"),
        cfg!(feature = "experimental-sample-lod")
    );

    let mut ir = imported(LAYERS);
    ir.disable_optimizations = true;
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    assert!(link_access(&mut ir, Some(&rs), &mut plan, Some(ZERO_LOD))
        .unwrap()
        .is_empty());
    assert_eq!(plan.direct_zero_lod, None);
}

#[test]
fn keep_repeated_samples_inline_and_leave_fragment_derivatives_alone() {
    let opts = CompileOptions::default();
    for statics in [false, true] {
        let rs = sampler_root(statics);
        let req = CompileRequest::new(SAMPLERS, Some(&rs), &opts);
        assert_eq!(
            translate_with_passes(&req, ZERO_LOD).unwrap(),
            translate_unoptimized(&req).unwrap()
        );
    }
    assert_eq!(shapes(ZERO_LOD), shapes(Passes::NONE));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode macOS, iOS and Simulator Metal toolchains"]
fn offline_direct_zero_lod() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = image_root(3);
    let req = CompileRequest::new(LAYERS, Some(&rs), &opts);
    let t = translate_with_passes(&req, ZERO_LOD).unwrap();
    assert!(t.optimizations.iter().any(|c| c.pass == "direct_zero_lod"));
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
    }
}
