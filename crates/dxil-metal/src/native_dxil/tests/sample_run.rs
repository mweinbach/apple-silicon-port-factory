use super::*;

mod interior;
mod planes;
mod projected;
mod unscaled;
mod terms;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/sample_run.dxil");
pub(super) fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 4, 2), range(Class::Uav, 0, 1, 6)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 1, 0)]),
    ])
}

#[test]
fn hardware_volume_requires_inline_zero_and_all_three_clamp_axes() {
    let root = layout();
    for (bytes, runs, protected, expected) in [
        (CODE, false, false, 4),
        (CODE, true, false, 0),
        (CODE, false, true, 0),
        (shared_zero::CODE, false, false, 0),
    ] {
        let opts = CompileOptions {
            compatibility_flags: if protected {
                crate::compat::DISABLE_NAN_INF_OPTIMIZATION
            } else {
                0
            },
            ..Default::default()
        };
        let req = CompileRequest::new(bytes, Some(&root), &opts);
        let tr = |hardware_volume_zero| {
            translate_with_passes(
                &req,
                Passes {
                    hardware_volume_zero,
                    sample_runs: runs,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = tr(false);
        let mut after = tr(true);
        let count = after.optimizations.len();
        after
            .optimizations
            .retain(|o| o.pass != "hardware_volume_zero");
        assert_eq!(count - after.optimizations.len(), expected);
        assert_eq!(
            after.msl.matches("(smp.spatial & 2047ul) == 1ul").count(),
            expected
        );
        if expected != 0 {
            after.msl.clone_from(&before.msl);
        }
        assert_eq!(after, before);
    }
}

#[test]
fn limits_the_loop_to_verified_table_slots() {
    let opts = CompileOptions::default();
    let root = layout();
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    for base in [Passes::NONE, Passes::default()] {
        for rgb_words in [false, true] {
            let tr = |sample_runs| {
                inspect(
                    &req,
                    Passes {
                        sample_runs,
                        rgb_words,
                        ..base
                    },
                )
                .unwrap()
            };
            let before = tr(false);
            let after = tr(true);
            let mut original = before.translation;
            let mut run = after.translation;
            assert_eq!(original.msl.matches(" dx.op 62").count(), 4);
            assert_eq!(
                run.msl.matches(" dx.op 62").count(),
                1,
                "{}",
                after.output_ir
            );
            assert_eq!(run.msl.matches("threadgroup_barrier(").count(), 1);
            assert!(run.msl.contains("slots[2u + pf_i]"));
            assert_eq!(run.msl.contains("pf_batch"), rgb_words);
            assert!(run.msl.contains("float4 pf_colors[4]"));
            assert_eq!(
                run.optimizations
                    .iter()
                    .filter(|o| o.pass == "sample_runs")
                    .count(),
                3
            );
            // The run has its own live sampler guard. The individual
            // ungrouped volume sites alone can take the ordinary selector.
            let count = original.optimizations.len();
            original
                .optimizations
                .retain(|o| o.pass != "ordered_levels");
            assert_eq!(
                count - original.optimizations.len(),
                if rgb_words && base.ordered_levels {
                    4
                } else {
                    0
                }
            );
            assert!(!run.optimizations.iter().any(|o| o.pass == "ordered_levels"));
            let count = original.optimizations.len();
            original
                .optimizations
                .retain(|o| o.pass != "hardware_volume_zero");
            assert_eq!(
                count - original.optimizations.len(),
                if base.hardware_volume_zero { 4 } else { 0 }
            );
            run.optimizations.retain(|o| o.pass != "sample_runs");
            run.msl = original.msl.clone();
            assert_eq!(run, original);
        }
    }
}

#[test]
fn weight_specialization_requires_an_explicit_unsigned_volume_path() {
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for sample_runs in [false, true] {
        for rgb_words in [false, true] {
            let tr = |volume_weights| {
                translate_with_passes(
                    &req,
                    Passes {
                        sample_runs,
                        rgb_words,
                        volume_weights,
                        ..Passes::NONE
                    },
                )
                .unwrap()
            };
            let before = tr(false);
            let mut after = tr(true);
            assert_eq!(after.msl.contains("uint4 smallest ="), rgb_words);
            assert_eq!(
                after
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "volume_weights")
                    .count(),
                if rgb_words { 4 } else { 0 }
            );
            if rgb_words {
                assert!(after.msl.contains("min(e + 9u, 142u)"));
                assert!(after.msl.contains("pf_packed_add(sum, t111,"));
                assert_eq!(
                    after.msl.matches("as_type<uint4>(t111 + offset)").count(),
                    1
                );
                after.msl = before.msl.clone();
                after.optimizations.retain(|o| o.pass != "volume_weights");
            }
            assert_eq!(after, before);
        }
    }
}

#[test]
fn fused_volume_planes_need_both_checked_accumulator_passes() {
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let header = include_str!("../texture/volume_weights.metal");
    let (start, rest) = header.split_once("#if defined(PF_VOLUME_FMA)\n").unwrap();
    let (fused, end) = rest.split_once("#endif\n").unwrap();
    assert_eq!(fused.matches(" = fma(").count(), 6);
    assert!(fused.contains("return fma(b - a, fz, a);"));
    assert!(fused.contains("min(e + allowance, 142u)"));
    let ordinary = include_str!(concat!(env!("OUT_DIR"), "/volume_weights.metal")).to_string();
    let special = include_str!(concat!(env!("OUT_DIR"), "/volume_weights_fma.metal")).to_string();
    assert!(start.contains("PF_VOLUME_INTERIOR"));
    let planes = end
        .strip_prefix("#endif\n#if defined(PF_VOLUME_PLANES)\n")
        .unwrap();
    let (heads, arms) = planes.split_once("#if defined(PF_VOLUME_TERMS)\n").unwrap();
    let (_, prefix) = heads.rsplit_once("#else\n").unwrap();
    let (options, suffix) = arms.split_once("#endif\n#endif\n").unwrap();
    let (_, ordinary_terms) = options.split_once("#else\n").unwrap();
    assert!(ordinary.ends_with(&format!("{prefix}{ordinary_terms}{suffix}")));
    assert_eq!(special.replace(fused, ""), ordinary);
    for rgb_words in [false, true] {
        for volume_weights in [false, true] {
            let tr = |volume_fma| {
                translate_with_passes(
                    &req,
                    Passes {
                        rgb_words,
                        volume_weights,
                        volume_fma,
                        ..Passes::NONE
                    },
                )
                .unwrap()
            };
            let before = tr(false);
            let mut after = tr(true);
            let enabled = rgb_words && volume_weights;
            assert!(!before.msl.contains(fused));
            assert_eq!(after.msl.contains(fused), enabled);
            if enabled {
                assert_eq!(before.msl.matches(&ordinary).count(), 1);
                assert_eq!(after.msl.matches(&special).count(), 1);
                assert_eq!(
                    after
                        .optimizations
                        .iter()
                        .filter(|o| o.pass == "volume_fma")
                        .count(),
                    4
                );
                after.msl = after.msl.replace(&special, &ordinary);
                after.optimizations.retain(|o| o.pass != "volume_fma");
            }
            assert_eq!(after, before);
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn compile_fused_volume_planes_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for sample_runs in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    rgb_words: true,
                    volume_weights: true,
                    volume_fma: true,
                    sample_runs,
                    ..Passes::NONE
                },
            )
            .unwrap();
            assert!(t.msl.contains("return fma(b - a, fz, a);"));
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}

fn planned(edit: impl FnOnce(&mut ir::Shader, &mut bindings::Plan, usize, usize)) -> usize {
    let root = layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&root)).unwrap();
    link_access(&mut ir, Some(&root), &mut plan, Some(Passes::NONE)).unwrap();
    compute_guards(&ir, &mut plan);
    let (b, n) = ir
        .blocks
        .iter()
        .enumerate()
        .find_map(|(b, block)| {
            block
                .code
                .iter()
                .enumerate()
                .filter(|(_, i)| matches!(i.op, ir::Op::Dx { opcode: 62, .. }))
                .nth(1)
                .map(|(n, _)| (b, n))
        })
        .unwrap();
    edit(&mut ir, &mut plan, b, n);
    let mut changes = Vec::new();
    emit::SampleRuns::derive(&ir, &plan, &mut changes);
    changes.len()
}

#[test]
fn preserves_intervening_memory_and_requires_equal_fixed_views() {
    use ir::{Inst, Op};
    assert_eq!(planned(|_, _, _, _| {}), 3);
    // A barrier between samples two and three leaves no eligible run.
    assert_eq!(
        planned(|ir, _, b, n| {
            let (callee, args) = ir
                .blocks
                .iter()
                .flat_map(|b| &b.code)
                .find_map(|i| match i.op {
                    Op::Dx { opcode: 80, callee } => Some((callee, i.args.clone())),
                    _ => None,
                })
                .unwrap();
            let loc = ir.blocks[b].code[n].loc;
            ir.blocks[b].code.insert(
                n + 1,
                Inst {
                    op: Op::Dx { opcode: 80, callee },
                    args,
                    loc,
                    result: None,
                },
            );
        }),
        0
    );
    for operand in [2, 3, 4, 6, 9] {
        assert_eq!(
            planned(|ir, _, b, n| {
                let a = &mut ir.blocks[b].code[n].args;
                a[operand] = a[if operand == 2 { 3 } else { 2 }];
            }),
            0
        );
    }
    for k in 0..9 {
        assert_eq!(
            planned(|ir, plan, b, n| {
                let image = plan.handles[&ir.blocks[b].code[n].args[0]];
                let r = &mut plan.access[image];
                match k {
                    0 => r.nonuniform = true,
                    1 => r.count = None,
                    2 => r.write = true,
                    3 => {
                        r.binding = Binding::Table {
                            offset: 0,
                            index: 6,
                        }
                    }
                    4 => r.float16_filter = false,
                    5 => r.guarded_texture = true,
                    6 => plan.memory.masked_sync = Some((b, n)),
                    7 => ir.disable_optimizations = true,
                    _ => {
                        r.binding = Binding::Table {
                            offset: 4,
                            index: 3,
                        }
                    }
                }
            }),
            0,
            "case {k}"
        );
    }
}
