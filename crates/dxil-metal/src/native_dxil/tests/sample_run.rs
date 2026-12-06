use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/sample_run.dxil");
pub(super) fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 4, 2), range(Class::Uav, 0, 1, 6)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 1, 0)]),
    ])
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
            let original = before.translation;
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
