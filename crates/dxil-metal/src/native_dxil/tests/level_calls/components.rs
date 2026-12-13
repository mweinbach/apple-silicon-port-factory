use super::*;
use crate::native_dxil::{
    ir::Op,
    texture::{GradientColor, LevelCalls},
};

const BOTH: Passes = Passes {
    share_zero_lod: true,
    level_calls: true,
    rgb_words: true,
    sample_components: true,
    ..Passes::NONE
};

#[test]
fn return_the_union_of_observed_components_and_keep_full_outputs_intact() {
    assert!(!Passes::NONE.sample_components);
    assert_eq!(
        Passes::default().sample_components,
        cfg!(feature = "experimental-sample-components")
    );
    let options = CompileOptions::default();
    for (bytes, rs, narrow, count, ty) in [
        (RED_CUBE, layout(), true, 3, "float pf_compute_level"),
        (CODE, layout(), false, 3, "float4 pf_compute_level"),
        (
            RGB_PLANES,
            sample_run::layout(),
            true,
            4,
            "float3 pf_zero_view",
        ),
        (
            shared_zero::CODE,
            sample_run::layout(),
            false,
            4,
            "float4 pf_zero_view",
        ),
    ] {
        let req = CompileRequest::new(bytes, Some(&rs), &options);
        let tr = |flags| translate_with_passes(&req, flags).unwrap();
        // With neither kind of shared call there is no ABI to change.
        assert_eq!(
            tr(Passes {
                sample_components: true,
                ..Passes::NONE
            }),
            tr(Passes::NONE)
        );
        for share_zero_lod in [false, true] {
            let flags = Passes {
                share_zero_lod,
                ..BOTH
            };
            let before = tr(Passes {
                sample_components: false,
                ..flags
            });
            let mut test = tr(flags);
            assert_eq!(test, tr(flags));
            let prefix = if count == 4 && !share_zero_lod {
                ty.replace("pf_zero_view", "pf_compute_level")
            } else {
                ty.to_owned()
            };
            assert_eq!(test.msl.matches(prefix.as_str()).count(), 1);
            if !narrow {
                assert_eq!(before, test);
                continue;
            }
            assert_eq!(
                test.optimizations
                    .iter()
                    .filter(|c| c.pass == "sample_components")
                    .count(),
                count
            );
            assert!(test.msl.contains(if count == 3 {
                "return pf_out.x;"
            } else {
                "return pf_out.xyz;"
            }));
            if count == 4 && share_zero_lod {
                assert!(test.msl.contains("level(0.0f), int2(0, 0)).xyz;"));
                assert!(test.msl.contains("int2(1, -1)"));
            } else {
                assert!(test.msl.contains(if count == 3 {
                    "if (is_null_texture(t.tex)) return float(0);"
                } else {
                    "if (is_null_texture(t.tex)) return float3(0);"
                }));
            }
            for token in [
                "is_null_texture(",
                ".sample(",
                ".read(",
                "->slots[",
                " dx.op 62",
            ] {
                assert_eq!(
                    test.msl.matches(token).count(),
                    before.msl.matches(token).count(),
                    "{token}"
                );
            }
            test.optimizations.retain(|c| c.pass != "sample_components");
            test.msl = before.msl.clone();
            assert_eq!(test, before);
        }
    }
}

#[test]
fn reject_stale_calls_and_conservative_uses_across_the_group() {
    let rs = layout();
    let mut ir = imported(RED_CUBE);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    link_access(&mut ir, Some(&rs), &mut plan, Some(BOTH)).unwrap();
    plan_emission(
        &mut ir,
        &mut plan,
        ShaderStage::Compute,
        false,
        BOTH,
        &mut vec![],
    );
    assert_eq!(plan.sample_components.len(), 3);
    assert!(plan
        .sample_components
        .values()
        .all(|&v| v == GradientColor::Red));
    LevelCalls::verify_components(&ir, &plan).unwrap();
    let id = *plan.sample_components.keys().next_back().unwrap();
    plan.sample_components.remove(&id);
    assert!(LevelCalls::verify_components(&ir, &plan).is_err());
    plan.sample_components.insert(id, GradientColor::Red);
    ir.disable_optimizations = true;
    assert!(LevelCalls::verify_components(&ir, &plan).is_err());
    ir.disable_optimizations = false;
    let original = plan.sample_components.clone();
    for (op, expected) in [
        (Op::Extract(1), Some(GradientColor::Rg)),
        (Op::Extract(2), Some(GradientColor::Rgb)),
        (Op::Extract(3), None),
        (Op::Extract(4), None),
        (Op::Phi(vec![0]), None),
    ] {
        plan.sample_components.clone_from(&original);
        ir.blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| i.args == [id])
            .unwrap()
            .op = op;
        assert!(LevelCalls::verify_components(&ir, &plan).is_err());
        plan.sample_components.clear();
        LevelCalls::plan_components(&ir, &mut plan, &mut vec![]);
        if let Some(color) = expected {
            assert_eq!(plan.sample_components.len(), 3);
            assert!(plan.sample_components.values().all(|&v| v == color));
        } else {
            assert!(plan.sample_components.is_empty());
        }
    }
    ir.blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| i.args == [id])
        .unwrap()
        .op = Op::Extract(0);
    ir.blocks[0].exit = ir::Exit::Branch {
        cond: id,
        yes: 0,
        no: 0,
    };
    plan.sample_components.clear();
    LevelCalls::plan_components(&ir, &mut plan, &mut vec![]);
    assert!(plan.sample_components.is_empty());
}

#[test]
#[ignore = "requires the offline Metal toolchain"]
fn compile_common_prefixes_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    for (bytes, root, share_zero_lod) in [
        (RED_CUBE, layout(), false),
        (RGB_PLANES, sample_run::layout(), false),
        (RGB_PLANES, sample_run::layout(), true),
    ] {
        let req = CompileRequest::new(bytes, Some(&root), &opts);
        let tr = translate_with_passes(
            &req,
            Passes {
                share_zero_lod,
                ..BOTH
            },
        )
        .unwrap();
        assert!(tr
            .optimizations
            .iter()
            .any(|c| c.pass == "sample_components"));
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
