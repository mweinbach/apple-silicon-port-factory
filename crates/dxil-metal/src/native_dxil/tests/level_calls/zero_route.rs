use super::*;
use crate::native_dxil::ir::Op;

const GATED: Passes = Passes {
    level_calls: true,
    level_zero_route: true,
    ..Passes::NONE
};
const TEST: &str =
    "(pf_sampler_limits == 0u) | ((t.meta == 0ul) & ((smp.meta & ((1ul << 44) - 1ul)) == 0ul))";

#[test]
fn reuse_only_the_existing_zero_level_hardware_fetch() {
    assert!(!Passes::NONE.level_zero_route);
    assert_eq!(
        Passes::default().level_zero_route,
        cfg!(feature = "experimental-level-zero-route")
    );
    let opts = CompileOptions::default();
    let root = sample_run::layout();
    for (code, project) in [(shared_zero::CODE, false), (RGB_PLANES, true)] {
        let req = CompileRequest::new(code, Some(&root), &opts);
        let passes = Passes {
            sample_components: project,
            rgb_words: true,
            ..GATED
        };
        let before = translate_with_passes(
            &req,
            Passes {
                level_zero_route: false,
                ..passes
            },
        )
        .unwrap();
        let mut tr = translate_with_passes(&req, passes).unwrap();
        assert_eq!(tr.msl.matches(TEST).count(), 1);
        let body = tr
            .msl
            .split_once(" pf_compute_level")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        let null = body.find("if (is_null_texture(t.tex))").unwrap();
        let table = body.find("->slots[pf_slot];").unwrap();
        let guard = body.find(TEST).unwrap();
        let fetch = body
            .find("level(as_type<float>(0x00000000u) + pf_bias)")
            .unwrap();
        assert!(null < table && table < guard && guard < fetch);
        assert!(body.contains("pf_packed_filter("));
        assert_eq!(
            tr.optimizations
                .iter()
                .filter(|x| x.pass == "level_zero_route")
                .count(),
            4
        );
        tr.optimizations.retain(|x| x.pass != "level_zero_route");
        tr.msl = tr.msl.replace(TEST, "pf_sampler_limits == 0u");
        // Includes the offset lookup, nonzero level, descriptors and fallback.
        assert_eq!(tr, before);
        for flags in [
            Passes {
                level_calls: false,
                ..passes
            },
            Passes {
                share_zero_lod: true,
                ..passes
            },
        ] {
            let x = translate_with_passes(&req, flags).unwrap();
            assert!(!x.msl.contains(TEST));
            assert!(!x.optimizations.iter().any(|x| x.pass == "level_zero_route"));
        }
    }
    let root = layout();
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    let cube = translate_with_passes(&req, GATED).unwrap();
    assert!(cube.msl.contains(" pf_compute_level"));
    assert!(!cube.msl.contains(TEST));
    assert!(!cube
        .optimizations
        .iter()
        .any(|x| x.pass == "level_zero_route"));
}

#[test]
fn negative_zero_is_not_a_literal_positive_zero_group() {
    let root = sample_run::layout();
    let mut ir = imported(shared_zero::CODE);
    let negative_zero = ir.values.len();
    ir.values.push(ir::Value {
        ty: ir::FLOAT,
        data: ir::Data::Bits(0x8000_0000),
    });
    for i in ir.blocks.iter_mut().flat_map(|b| &mut b.code) {
        if matches!(i.op, Op::Dx { opcode: 62, .. })
            && optimize::bits(&ir.values, i.args[9]) == Some(0)
        {
            i.args[9] = negative_zero;
        }
    }
    let mut plan = verify::prepare(&mut ir, Some(&root)).unwrap();
    link_access(&mut ir, Some(&root), &mut plan, Some(GATED)).unwrap();
    let mut changes = Vec::new();
    plan_emission(
        &mut ir,
        &mut plan,
        ShaderStage::Compute,
        false,
        GATED,
        &mut changes,
    );
    let text = emit::source(&ir, &plan, "negative_zero").unwrap();
    assert!(text.contains(" pf_compute_level") && text.contains("0x80000000u"));
    assert!(!text.contains(TEST));
    assert!(!changes.iter().any(|c| c.pass == "level_zero_route"));
}

#[test]
fn reject_a_changed_level_in_a_nonleader_call() {
    let root = sample_run::layout();
    let mut ir = imported(shared_zero::CODE);
    let mut plan = verify::prepare(&mut ir, Some(&root)).unwrap();
    link_access(&mut ir, Some(&root), &mut plan, Some(GATED)).unwrap();
    plan_emission(
        &mut ir,
        &mut plan,
        ShaderStage::Compute,
        false,
        GATED,
        &mut Vec::new(),
    );
    let ok = emit::source(&ir, &plan, "initial").unwrap();
    assert!(ok.contains(TEST));
    let one = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| {
            matches!(i.op, Op::Dx { opcode: 62, .. })
                && optimize::bits(&ir.values, i.args[9]) == Some(1f32.to_bits())
        })
        .unwrap()
        .args[9];
    let site = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .filter(|i| i.result.is_some_and(|id| plan.level_calls.contains(id)))
        .nth(1)
        .unwrap();
    site.args[9] = one;
    assert!(emit::source(&ir, &plan, "stale").is_err());
}

#[test]
#[ignore = "requires the offline Apple Metal toolchain"]
fn compile_guarded_level_zero_routes() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let root = sample_run::layout();
    for (code, project) in [(shared_zero::CODE, false), (RGB_PLANES, true)] {
        let req = CompileRequest::new(code, Some(&root), &opts);
        let tr = translate_with_passes(
            &req,
            Passes {
                sample_components: project,
                rgb_words: true,
                ..GATED
            },
        )
        .unwrap();
        assert!(tr.msl.contains(TEST));
        for target in [
            MetalTarget::macos(26, 0),
            MetalTarget::ios(26, 0),
            MetalTarget::ios_simulator(26, 0),
        ] {
            let lib = MetalToolchain::discover(target)
                .unwrap()
                .compile(&tr.msl)
                .unwrap();
            assert!(lib.starts_with(b"MTLB"));
        }
    }
}
