use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/level_calls.dxil");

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
            assert!(body.contains("pf_packed_filter("));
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
