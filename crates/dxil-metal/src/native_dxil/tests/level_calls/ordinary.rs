use super::*;
use crate::runtime::DescriptorTableEntry as Slot;
use ir::{Data, Op, Value, UINT};
use texture::LevelCalls;

const PACKED: Passes = Passes {
    rgb_words: true,
    cube_centers: true,
    cube_weights: true,
    ..Passes::NONE
};

const ORDERED: &str =
    "pf_ordinary_levels(smp.spatial, pf_word, pf_image, pf_last, pf_requested, pf_level_color);";
const ORIGINAL: &str = "pf_packed_filter(smp.spatial, pf_word, pf_image, pf_last, 0.0f, pf_requested, false, 0.0f, pf_level_color, [&]() { return pf_mapped_color(pf_image, 0u); });";
const HELPER: &str = include_str!("../../texture/ordinary_levels.metal");

#[test]
fn explicit_selection_and_cube_extent_are_independent() {
    assert!(!Passes::NONE.ordered_levels && !Passes::NONE.cube_width);
    assert_eq!(
        Passes::default().ordered_levels,
        cfg!(feature = "experimental-ordered-levels")
    );
    assert_eq!(
        Passes::default().cube_width,
        cfg!(feature = "experimental-cube-width")
    );
    let opts = CompileOptions::default();
    for (bytes, root, calls) in [
        (CODE, layout(), 3),
        (sample_run::CODE, sample_run::layout(), 4),
        (shared_zero::CODE, sample_run::layout(), 0),
    ] {
        let req = CompileRequest::new(bytes, Some(&root), &opts);
        let tr = |passes| translate_with_passes(&req, passes).unwrap();
        assert_eq!(
            tr(Passes {
                ordered_levels: true,
                cube_width: true,
                ..Passes::NONE
            }),
            tr(Passes::NONE)
        );
        let cube = bytes == CODE;
        for shared in [false, true] {
            let flags = Passes {
                level_calls: shared,
                shared_cube_taps: shared,
                ..PACKED
            };
            let reference = tr(flags);
            let count = if shared && cube { 1 } else { calls };
            for (ordered_levels, cube_width) in [(false, true), (true, false), (true, true)] {
                let mut candidate = tr(Passes {
                    ordered_levels,
                    cube_width,
                    ..flags
                });
                let selectors = if ordered_levels { count } else { 0 };
                let extents = if cube_width && cube { count } else { 0 };
                assert_eq!(candidate.msl.matches(ORDERED).count(), selectors);
                assert_eq!(
                    candidate.msl.matches(HELPER).count(),
                    usize::from(selectors > 0)
                );
                assert_eq!(
                    candidate
                        .msl
                        .matches("uint pf_base_width = pf_tex.get_width(0u);")
                        .count(),
                    extents
                );
                assert_eq!(
                    candidate.msl.matches("max(1u, pf_base_width >> m)").count(),
                    extents
                );
                // Revert just the changed expressions. This compares every
                // guard, bias, point fallback, read, and interleaved effect.
                candidate.msl = candidate
                    .msl
                    .replace(HELPER, "")
                    .replace(ORDERED, ORIGINAL)
                    .replace("max(1u, pf_base_width >> m)", "pf_tex.get_width(m)")
                    .split_inclusive('\n')
                    .filter(|line| !line.contains("uint pf_base_width = "))
                    .collect();
                candidate
                    .optimizations
                    .retain(|o| !matches!(o.pass, "cube_width" | "ordered_levels"));
                assert_eq!(candidate, reference);
            }
        }
    }
}

#[test]
fn live_sampler_remains_available_for_other_sites_and_runs_keep_their_schedule() {
    let opts = CompileOptions::default();
    for (bytes, root, has_live) in [
        (CODE, layout(), false),
        (shared_zero::CODE, sample_run::layout(), true),
        (sample_run::CODE, sample_run::layout(), false),
    ] {
        let req = CompileRequest::new(bytes, Some(&root), &opts);
        let tr = |ordered_levels| {
            translate_with_passes(
                &req,
                Passes {
                    ordered_levels,
                    live_sampler: true,
                    sample_runs: true,
                    level_calls: true,
                    ..PACKED
                },
            )
            .unwrap()
        };
        let trial = tr(true);
        assert_eq!(trial.msl.contains("bool live = false"), has_live);
        if bytes == CODE {
            assert_eq!(trial.msl.matches(ORDERED).count(), 1);
            assert!(!trial.optimizations.iter().any(|o| o.pass == "live_sampler"));
            assert_eq!(
                trial
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "ordered_levels")
                    .count(),
                3
            );
            assert!(tr(false).msl.contains("bool live = false"));
        } else {
            assert_eq!(trial, tr(false));
        }
    }
}

#[test]
fn one_unproven_caller_disqualifies_the_entire_shared_cube() {
    let root = layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&root)).unwrap();
    let flags = Passes {
        ordered_levels: true,
        cube_width: true,
        level_calls: true,
        ..PACKED
    };
    link_access(&mut ir, Some(&root), &mut plan, Some(flags)).unwrap();
    plan_emission(
        &mut ir,
        &mut plan,
        ShaderStage::Compute,
        false,
        flags,
        &mut Vec::new(),
    );
    assert_eq!(plan.ordered_levels.len(), 3);
    assert_eq!(plan.cube_width, plan.ordered_levels);
    let i = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter(|i| matches!(i.op, Op::Dx { opcode: 62, .. }))
        .nth(1)
        .unwrap();
    let image = plan.handles[&i.args[0]];
    let sam = plan.handles[&i.args[1]];
    assert!(plan.level_calls.contains(i.result.unwrap()));
    let saved = plan.access.clone();
    for fault in 0..10 {
        plan.access.clone_from(&saved);
        match fault {
            0 => plan.access[image].heap_lod_samplers = Box::new([sam as u32]),
            1 => plan.access[image].fractional_lod = true,
            2 => plan.access[image].packed_samplers = None,
            3 => plan.access[image].packed_samplers = Some(Box::new([])),
            4 => plan.access[sam].instruction_clamp = Some(true),
            5 => plan.access[sam].instruction_clamp = None,
            6 => plan.access[sam].nonuniform = true,
            7 => plan.access[image].count = Some(2),
            8 => plan.access[image].kind = ResourceKind::Texture3d { component: 9 },
            _ => plan.access[image].float16_filter = false,
        }
        assert!(
            LevelCalls::verify_ordinary(&ir, &plan).is_err(),
            "fault {fault}"
        );
        let mut changes = Vec::new();
        LevelCalls::plan_ordinary(&ir, &mut plan, flags, &mut changes);
        assert!(changes.is_empty(), "fault {fault}");
    }
    plan.access = saved;
    LevelCalls::verify_ordinary(&ir, &plan).unwrap();
    ir.disable_optimizations = true;
    assert!(emit::source(&ir, &plan, "stale").is_err());
}

#[test]
fn joined_volume_requires_identical_operands_and_live_links_on_every_arm() {
    // A scheduling fixture. Retain sample_join's real CFG and handles,
    // give both images a third coordinate, and exercise the post-link proof.
    let root = image_root(1);
    let mut ir = imported(sample_join::CODE);
    let mut plan = verify::prepare(&mut ir, Some(&root)).unwrap();
    link_access(&mut ir, Some(&root), &mut plan, Some(PACKED)).unwrap();
    for a in &mut plan.access {
        match a.kind {
            ResourceKind::Texture2d { component: 9 } => {
                a.kind = ResourceKind::Texture3d { component: 9 }
            }
            ResourceKind::Sampler => a.sampler_lod = SamplerLod::DimensionAware,
            _ => {}
        }
    }
    for i in ir.blocks.iter_mut().flat_map(|b| &mut b.code) {
        if matches!(i.op, Op::Dx { opcode: 62, .. }) {
            i.args[4] = i.args[2];
            i.args[8] = i.args[6];
        }
    }
    let flags = Passes {
        sample_join: true,
        ordered_levels: true,
        cube_width: true,
        ..PACKED
    };
    plan_emission(
        &mut ir,
        &mut plan,
        ShaderStage::Compute,
        false,
        flags,
        &mut Vec::new(),
    );
    assert_eq!(plan.ordered_levels.len(), 1);
    assert!(plan.cube_width.is_empty());
    let msl = emit::source(&ir, &plan, "volume").unwrap();
    assert_eq!(msl.matches(ORDERED).count(), 1);
    let pending = msl.find("if (pf_pending").unwrap();
    let slot = msl.find("slots[pf_slot").unwrap();
    assert!(pending < slot && slot < msl.find(ORDERED).unwrap());
    let (b, n) = ir
        .blocks
        .iter()
        .enumerate()
        .find_map(|(b, block)| {
            block.code.iter().enumerate().find_map(|(n, i)| {
                (matches!(i.op, Op::Dx { opcode: 62, .. })
                    && !plan.ordered_levels.contains(&i.result.unwrap()))
                .then_some((b, n))
            })
        })
        .unwrap();
    let row = plan.handles[&ir.blocks[b].code[n].args[0]];
    let saved = plan.access[row].packed_samplers.take();
    assert!(LevelCalls::verify_ordinary(&ir, &plan).is_err());
    plan.access[row].packed_samplers = saved;
    let original = ir.blocks[b].code[n].args.clone();
    ir.blocks[b].code[n].args[9] = original[2];
    assert!(LevelCalls::verify_ordinary(&ir, &plan).is_err());
    ir.blocks[b].code[n].args = original;
    let id = ir.values.len();
    ir.values.push(Value {
        ty: UINT,
        data: Data::Bits(1),
    });
    ir.blocks[b].code[n].args[6] = id;
    assert!(LevelCalls::verify_ordinary(&ir, &plan).is_err());
}

#[test]
fn live_descriptor_checks_reject_nonfinite_encodings_and_a_positive_view_floor() {
    let opts = CompileOptions::default();
    let root = layout();
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    let tr = translate_with_passes(
        &req,
        Passes {
            ordered_levels: true,
            cube_width: true,
            ..PACKED
        },
    )
    .unwrap();
    let state = tr
        .access
        .iter()
        .find(|r| r.kind == ResourceKind::Sampler)
        .unwrap();
    let image = tr
        .access
        .iter()
        .find(|r| matches!(r.kind, ResourceKind::TextureCube { .. }))
        .unwrap();
    image.check_descriptor(&Slot::NULL).unwrap();
    assert!(image.check_descriptor(&Slot::texture(1, 0.25, 0)).is_err());
    let exact = |lo: f32, hi: f32| Slot {
        gpu_va: 1,
        texture_view_id: 2 | (u64::from(lo.to_bits()) << 16) | (u64::from(hi.to_bits()) << 48),
        metadata: u64::from(0x4ea3_0000 | (hi.to_bits() >> 16)) << 32,
    };
    state.check_descriptor(&exact(-0.0, 0.5)).unwrap();
    assert!(state.check_descriptor(&exact(0.5, -0.0)).is_err());
    for bad in [
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
        f32::from_bits(0xffc0_0042),
    ] {
        assert!(state.check_descriptor(&exact(bad, 1.0)).is_err());
        assert!(state.check_descriptor(&exact(0.0, bad)).is_err());
        assert!(state.check_descriptor(&Slot::sampler(1, bad)).is_err());
    }
}
