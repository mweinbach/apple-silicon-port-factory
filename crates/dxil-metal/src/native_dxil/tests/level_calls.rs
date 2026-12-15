use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/level_calls.dxil");

pub(super) const RED_CUBE: &[u8] = include_bytes!("../fixtures/sample_components.cube.dxil");
pub(super) const RGB_PLANES: &[u8] = include_bytes!("../fixtures/sample_components.dxil");

mod components;
mod ordinary;
mod zero_route;

pub(super) fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 2, 1), range(Class::Uav, 0, 1, 3)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 2, 3)]),
    ])
}

#[test]
fn cube_calls_keep_the_mip_sampler_slot_and_control_edge() {
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        for rgb_words in [false, true] {
            let tr = |level_calls| {
                translate_with_passes(
                    &req,
                    Passes {
                        level_calls,
                        rgb_words,
                        // The uniform footprint pass only applies to inline samples.
                        // Compare the same filtering policy on both sides here.
                        uniform_cube: false,
                        ..base
                    },
                )
                .unwrap()
            };
            let before = tr(false);
            let mut after = tr(true);
            assert_eq!(after, tr(true));
            let src = &after.msl;
            assert_eq!(before.msl.matches(" dx.op 62").count(), 3);
            assert_eq!(src.matches(" dx.op 62").count(), 3);
            assert_eq!(src.matches("float4 pf_compute_level").count(), 1);
            assert_eq!(src.matches("= pf_compute_level").count(), 3);
            assert_eq!(src.matches("(t, root, 3u, float3(").count(), 1);
            assert_eq!(src.matches("(t, root, 4u, float3(").count(), 2);
            let body = src
                .split_once("float4 pf_compute_level")
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            assert!(body.contains("float3 pf_pos, float pf_input_level"));
            let guard = body
                .find("if (is_null_texture(t.tex)) return float4(0);")
                .unwrap();
            let sampler = body.find("->slots[pf_slot];").unwrap();
            let sample = body.find("level(pf_input_level + pf_bias)").unwrap();
            assert!(guard < sampler && sampler < sample);
            assert!(body.contains("pf_requested = pf_input_level + pf_bias;"));
            assert!(body.contains(if base.ordered_levels && rgb_words {
                "pf_ordinary_levels("
            } else {
                "pf_packed_filter("
            }));
            assert_eq!(
                after
                    .optimizations
                    .iter()
                    .filter(|c| c.pass == "level_calls")
                    .count(),
                3
            );
            after.optimizations.retain(|c| c.pass != "level_calls");
            after.msl = before.msl.clone();
            assert_eq!(after, before);
        }
    }
    assert_eq!(
        translate(&req).unwrap().msl.contains("= pf_compute_level"),
        cfg!(feature = "experimental-compute-level-calls")
    );
}

#[test]
fn planes_preserve_the_offset_singleton_and_existing_zero_level_specialization() {
    let opts = CompileOptions::default();
    let rs = sample_run::layout();
    let req = CompileRequest::new(shared_zero::CODE, Some(&rs), &opts);
    let tr = |share_zero_lod, level_calls| {
        translate_with_passes(
            &req,
            Passes {
                share_zero_lod,
                level_calls,
                ..Passes::NONE
            },
        )
        .unwrap()
    };
    let t = tr(false, true);
    assert_eq!(t.msl.matches("= pf_compute_level").count(), 4);
    assert_eq!(t.msl.matches("float4 pf_compute_level").count(), 1);
    assert_eq!(t.msl.matches("if (!is_null_texture(t.tex))").count(), 2);
    assert!(t.msl.contains("int2(1, -1)"));
    assert!(t
        .msl
        .contains("level(as_type<float>(0x3f800000u) + pf_bias)"));
    assert!(!t.msl.contains("pf_input_level"));
    assert_eq!(tr(true, true), tr(true, false));
}

#[test]
fn incompatible_views_samplers_and_dynamic_indices_do_not_share_a_filter() {
    let rs = layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    link_access(&mut ir, Some(&rs), &mut plan, Some(Passes::NONE)).unwrap();
    compute_guards(&ir, &mut plan);
    let mut sites: Vec<_> = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter(|i| matches!(i.op, ir::Op::Dx { opcode: 62, .. }))
        .map(|i| (plan.handles[&i.args[0]], plan.handles[&i.args[1]]))
        .collect();
    sites.sort();
    assert_eq!(sites.len(), 3);
    let mut changes = Vec::new();
    ir.disable_optimizations = true;
    plan.level_calls = texture::LevelCalls::derive(&ir, &plan, &mut changes);
    assert!(changes.is_empty());
    ir.disable_optimizations = false;
    plan.level_calls = texture::LevelCalls::derive(&ir, &plan, &mut changes);
    assert_eq!(changes.len(), 3);
    heap_lod::contract(&plan.access).unwrap();
    let saved = plan.access.clone();
    for case in 0..7 {
        plan.access.clone_from(&saved);
        let (image, smp) = sites[0];
        match case {
            0 => plan.access[image].globally_coherent = true,
            1 => plan.access[smp].nonuniform = true,
            2 => {
                // Cube images in this plan have no per-view floor.
                // Add a real sampler row so the floor contract changes.
                assert!(plan.access[image].heap_lod_samplers.is_empty());
                plan.access[image].heap_lod_samplers = Box::new([smp as u32]);
                assert!(heap_lod::contract(&plan.access).is_err());
            }
            3 => plan.access[smp].index_value = Some(1),
            4 => plan.access[smp].comparison = true,
            5 => {
                let bindings::Binding::Table { offset, .. } = &mut plan.access[smp].binding else {
                    panic!("expected a sampler table");
                };
                *offset += 4;
            }
            _ => plan.access[image].float16_filter = false,
        }
        assert!(emit::source(&ir, &plan, "stale").is_err(), "case {case}");
        let mut changes = Vec::new();
        let _ = texture::LevelCalls::derive(&ir, &plan, &mut changes);
        assert!(changes.len() <= 2, "case {case}");
    }
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_level_calls_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    for (code, rs) in [(CODE, layout()), (shared_zero::CODE, sample_run::layout())] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let tr = translate_with_passes(
            &req,
            Passes {
                level_calls: true,
                share_zero_lod: false,
                rgb_words: true,
                ..Passes::default()
            },
        )
        .unwrap();
        assert!(tr.msl.contains("= pf_compute_level"));
        for target in [
            MetalTarget::macos(26, 0),
            MetalTarget::ios(26, 0),
            MetalTarget::ios_simulator(26, 0),
        ] {
            let tool = MetalToolchain::discover(target).unwrap();
            let lib = tool.compile(&tr.msl).unwrap();
            assert!(lib.starts_with(b"MTLB"));
        }
    }
}

#[test]
fn live_mip_checks_stay_inside_the_original_level_filter() {
    assert!(!Passes::NONE.live_sampler);
    assert_eq!(
        Passes::default().live_sampler,
        cfg!(feature = "experimental-live-sampler")
    );
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let tr = |live_sampler, rgb_words, level_calls| {
        translate_with_passes(
            &req,
            Passes {
                live_sampler,
                rgb_words,
                level_calls,
                ..Passes::NONE
            },
        )
        .unwrap()
    };
    for shared in [true, false] {
        assert_eq!(tr(true, false, shared), tr(false, false, shared));
        let control = tr(false, true, shared);
        assert!(!control.msl.contains("bool live = false"));
        let mut selected = tr(true, true, shared);
        let src = &selected.msl;
        assert_eq!(src.matches("bool live = false").count(), 1);
        assert!(src.contains("as_type<uint>(floor_lod) == 0u"));
        assert!(src.contains("(image & 255u) == 26u && (uint(spatial) & 3u) == 1u"));
        assert!(src.contains("(word & 0xff000fffu) == 0xa1000000u"));
        assert!(src.contains("word == 0xa3000000u"));
        assert!(src.contains("l = pf_max(0.0f, pf_min(upper, lod));"));
        assert_eq!(
            src.lines()
                .filter(|s| s.contains("= pf_packed_filter(") && s.ends_with("}, true);"))
                .count(),
            if shared { 1 } else { 3 }
        );
        for op in [
            ".read(",
            ".write(",
            ".sample(",
            "is_null_texture(",
            "pf_weighted(",
            "pf_level_color =",
            "pf_bias =",
        ] {
            assert_eq!(
                src.matches(op).count(),
                control.msl.matches(op).count(),
                "{op}"
            );
        }
        let before = selected.optimizations.len();
        selected.optimizations.retain(|c| c.pass != "live_sampler");
        assert_eq!(selected.optimizations.len() + 3, before);
        selected.msl = control.msl.clone();
        assert_eq!(selected, control);
    }
}

#[test]
fn shared_mip_guards_reject_stale_or_varying_callers() {
    let rs = layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    link_access(
        &mut ir,
        Some(&rs),
        &mut plan,
        Some(Passes {
            rgb_words: true,
            ..Passes::NONE
        }),
    )
    .unwrap();
    compute_guards(&ir, &mut plan);
    plan.level_calls = texture::LevelCalls::derive(&ir, &plan, &mut Vec::new());
    let sites = texture::LevelCalls::live_samplers(&ir, &plan);
    assert_eq!(sites.len(), 3);
    let image = plan.handles[&sites[2].args[0]];
    let sampler = plan.handles[&sites[2].args[1]];
    plan.live_samplers
        .extend(sites.iter().map(|i| i.result.unwrap()));
    texture::LevelCalls::verify_live_samplers(&ir, &plan).unwrap();
    let saved = plan.access.clone();
    for case in 0..11 {
        plan.access.clone_from(&saved);
        match case {
            0 => plan.access[image].globally_coherent = true,
            1 => plan.access[image].nonuniform = true,
            2 => plan.access[sampler].index_value = Some(1),
            3 => plan.access[sampler].comparison = true,
            4 => plan.access[image].comparison = true,
            5 => plan.access[image].float16_filter = false,
            6 => plan.access[image].raster_ordered = true,
            7 => plan.access[sampler].count = Some(2),
            8 => plan.access[image].atomic = true,
            9 => plan.access[image].write = true,
            10 => plan.rgb_words = false,
            _ => unreachable!(),
        }
        assert!(
            texture::LevelCalls::live_samplers(&ir, &plan).is_empty(),
            "{case}"
        );
        assert!(
            texture::LevelCalls::verify_live_samplers(&ir, &plan).is_err(),
            "{case}"
        );
    }
    plan.rgb_words = true;
    plan.access = saved;
    texture::LevelCalls::verify_live_samplers(&ir, &plan).unwrap();
    ir.disable_optimizations = true;
    assert!(texture::LevelCalls::verify_live_samplers(&ir, &plan).is_err());
}

#[test]
fn compact_mips_keep_the_upper_endpoint_for_unordered_requests() {
    // Enumerate every unsigned 6.6 upper limit. The checked interval
    // intersects the view after applying the input LOD in the reference.
    for high in 0u32..4096 {
        let hi = high as f32 / 64.0;
        for last in [0.0f32, 1.0, 2.0, 5.0, 10.0, 14.0] {
            let upper = hi.min(last);
            let bits = upper.to_bits();
            for lod in [
                f32::NAN,
                -f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                -1.0,
                -0.0,
                0.0,
                0.5,
                1.0,
                1.25,
                last,
                hi,
                upper,
                f32::from_bits(bits.saturating_sub(1)),
                f32::from_bits(bits + 1),
            ] {
                let clamp = |max: f32| {
                    let w = if lod.is_nan() || max < lod { max } else { lod };
                    if w <= 0.0 {
                        0.0
                    } else {
                        w
                    }
                };
                let original = clamp(hi).min(last);
                let active = clamp(upper);
                assert_eq!(active.to_bits(), original.to_bits());
                assert_eq!(active as u32, original.floor() as u32);
                assert_eq!(
                    (active - (active as u32) as f32).to_bits(),
                    original.fract().to_bits()
                );
            }
        }
    }
}

#[test]
fn static_sampler_slots_retain_live_bias_and_mip_guards() {
    let opts = CompileOptions::default();
    let mut desc = layout().desc().clone();
    desc.parameters.pop();
    for shader_register in [1, 0] {
        desc.static_samplers.push(StaticSampler {
            shader_register,
            filter: 0x15,
            mip_lod_bias: if shader_register == 0 { 0.25 } else { -0.25 },
            ..Default::default()
        });
    }
    let rs = RootSignature::new_deferred(desc);
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let tr = |live_sampler| {
        translate_with_passes(
            &req,
            Passes {
                live_sampler,
                rgb_words: true,
                level_calls: true,
                ..Passes::NONE
            },
        )
        .unwrap()
    };
    let generic = tr(false);
    let live = tr(true);
    assert_eq!(generic.access, live.access);
    assert_eq!(
        live.access
            .iter()
            .filter(|a| matches!(a.binding, Binding::StaticSampler { .. }))
            .count(),
        2
    );
    assert_eq!(
        live.optimizations
            .iter()
            .filter(|o| o.pass == "live_sampler")
            .count(),
        3
    );
    assert!(live
        .msl
        .contains("pf_requested = pf_input_level + pf_bias;"));
    assert!(live.msl.contains("bool live = false"));
    assert_eq!(live.msl.matches("= pf_compute_level").count(), 3);
    assert_eq!(live.msl.matches("}, true);").count(), 1);
}

#[test]
fn one_varying_zero_level_caller_rejects_its_whole_group() {
    let root = sample_run::layout();
    let mut ir = imported(shared_zero::CODE);
    let mut plan = verify::prepare(&mut ir, Some(&root)).unwrap();
    link_access(
        &mut ir,
        Some(&root),
        &mut plan,
        Some(Passes {
            rgb_words: true,
            ..Passes::NONE
        }),
    )
    .unwrap();
    compute_guards(&ir, &mut plan);
    optimize::share_zero_lod(&ir, &mut plan, &mut Vec::new());
    assert_eq!(plan.shared_zero_lod.len(), 4);
    let sites = texture::LevelCalls::live_samplers(&ir, &plan);
    assert_eq!(sites.len(), 6);
    plan.live_samplers
        .extend(sites.iter().map(|i| i.result.unwrap()));
    let row = sites
        .iter()
        .map(|i| plan.handles[&i.args[0]])
        .find(|&r| plan.access[r].register == 2)
        .unwrap();
    plan.access[row].nonuniform = true;
    assert!(texture::LevelCalls::verify_live_samplers(&ir, &plan).is_err());
    let remaining = texture::LevelCalls::live_samplers(&ir, &plan);
    assert_eq!(remaining.len(), 2);
    assert!(remaining
        .iter()
        .all(|i| !plan.shared_zero_lod.contains_key(&i.result.unwrap())));

    // A live header can also contain calls relying on its default false
    // argument. Keep the shared helper generic and specialize the two
    // unmatched sites at their original lookups.
    plan.live_samplers = remaining.iter().map(|i| i.result.unwrap()).collect();
    let src = emit::source(&ir, &plan, "mixed_guard").unwrap();
    let calls: Vec<_> = src
        .lines()
        .filter(|line| line.contains("= pf_packed_filter("))
        .collect();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls.iter().filter(|s| s.ends_with("}, true);")).count(), 2);
    assert_eq!(calls.iter().filter(|s| s.ends_with("});")).count(), 1);
}
