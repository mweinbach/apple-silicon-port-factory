use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/sample_join.dxil");

#[test]
fn shares_only_explicit_samples_and_preserves_links() {
    let opts = CompileOptions::default();
    let root = image_root(1);
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    for passes in [
        Passes::NONE,
        Passes::default(),
        Passes {
            rgb_words: true,
            live_sampler: true,
            level_calls: true,
            level_zero_route: true,
            ..Passes::NONE
        },
        Passes {
            level_calls: true,
            ..Passes::NONE
        },
    ] {
        let base = inspect(
            &req,
            Passes {
                sample_join: false,
                ..passes
            },
        )
        .unwrap();
        let opt = inspect(
            &req,
            Passes {
                sample_join: true,
                ..passes
            },
        )
        .unwrap();
        assert_eq!(base.input_ir, opt.input_ir);
        assert_eq!(base.output_ir, opt.output_ir);
        let mut a = base.translation;
        let mut b = opt.translation;
        assert_eq!(a.msl.matches("threadgroup_barrier(").count(), 1);
        assert_eq!(b.msl.matches("threadgroup_barrier(").count(), 1);
        assert_eq!(a.msl.matches(" dx.op 62").count(), 2);
        assert_eq!(b.msl.matches(" dx.op 62").count(), 1, "{}", opt.output_ir);
        assert_eq!(b.msl.matches("slots[pf_slot").count(), 1);
        assert_eq!(b.msl.matches("if (pf_pending").count(), 1);
        assert_eq!(
            b.msl
                .lines()
                .filter(|s| s.contains("pf_pending") && s.contains(" = true;"))
                .count(),
            2
        );
        assert_eq!(b.optimizations.pop().unwrap().pass, "sample_join");
        // Without a join, the two original arms can share one
        // explicit-level filter. Joining leaves a single sample.
        let calls = if passes.level_calls { 2 } else { 0 };
        assert_eq!(a.msl.matches("= pf_compute_level").count(), calls);
        assert_eq!(a.msl.matches("float4 pf_compute_level").count(), calls / 2);
        assert!(!b.msl.contains("pf_compute_level"));
        // Each original arm has a fixed descriptor. The join selects a
        // texture per lane, so only the original two sites may specialize.
        let live = passes.live_sampler && passes.rgb_words;
        assert_eq!(a.msl.contains("bool live = false"), live);
        assert!(!b.msl.contains("bool live = false"));
        assert!(!b.optimizations.iter().any(|p| p.pass == "live_sampler"));
        let before = a.optimizations.len();
        a.optimizations.retain(|p| p.pass != "live_sampler");
        assert_eq!(before - a.optimizations.len(), if live { 2 } else { 0 });
        let before = a.optimizations.len();
        a.optimizations.retain(|p| p.pass != "level_calls");
        assert_eq!(before - a.optimizations.len(), calls);
        // Only the two original calls have a constant zero-level route.
        let routes = if passes.level_zero_route { calls } else { 0 };
        let before = a.optimizations.len();
        a.optimizations.retain(|p| p.pass != "level_zero_route");
        assert_eq!(before - a.optimizations.len(), routes);
        assert!(!b.optimizations.iter().any(|p| p.pass == "level_zero_route"));
        b.msl = a.msl.clone();
        assert_eq!(a, b);
    }
}

fn planned(mut edit: impl FnMut(&mut ir::Shader, &mut bindings::Plan, usize, usize)) -> usize {
    let root = image_root(1);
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
                .position(|i| matches!(i.op, ir::Op::Dx { opcode: 62, .. }))
                .map(|n| (b, n))
        })
        .unwrap();
    edit(&mut ir, &mut plan, b, n);
    let mut changes = Vec::new();
    emit::SampleJoins::derive(&ir, &plan, &mut changes, false);
    changes.len()
}

#[test]
fn changing_an_operand_or_a_phi_prevents_the_join() {
    assert_eq!(planned(|_, _, _, _| {}), 1);
    // Change one input at a time. Ignore later folding so this is a
    // direct test of the final scheduling proof, including def-use checks.
    for operand in [2, 3, 9] {
        assert_eq!(
            planned(|ir, _, b, n| {
                let args = &mut ir.blocks[b].code[n].args;
                args[operand] = args[if operand == 9 { 3 } else { 9 }];
            }),
            0
        );
    }
    assert_eq!(
        planned(|ir, _, b, n| {
            let i = &mut ir.blocks[b].code[n + 1];
            let ir::Op::Extract(lane) = &mut i.op else {
                panic!()
            };
            *lane ^= 1;
        }),
        0
    );
    assert_eq!(
        planned(|ir, _, b, n| {
            let ir::Exit::Jump(to) = ir.blocks[b].exit else {
                panic!()
            };
            let id = ir.blocks[b].code[n + 1].result.unwrap();
            let phi = &mut ir.blocks[to].code[1];
            let ir::Op::Phi(pred) = &phi.op else { panic!() };
            phi.args[pred.iter().position(|&p| p == b).unwrap()] = id;
        }),
        0
    );
}

#[test]
fn keep_side_effects_and_nonidentical_binding_contracts() {
    use ir::{Inst, Op};
    assert_eq!(
        planned(|ir, _, b, n| {
            // Copy the actual barrier intrinsic and its arguments. The
            // scheduler must decline before moving anything across it.
            let (callee, args) = ir
                .blocks
                .iter()
                .flat_map(|block| &block.code)
                .find_map(|i| match i.op {
                    Op::Dx { opcode: 80, callee } => Some((callee, i.args.clone())),
                    _ => None,
                })
                .unwrap();
            let loc = ir.blocks[b].code[n].loc;
            ir.blocks[b].code.push(Inst {
                op: Op::Dx { opcode: 80, callee },
                loc,
                result: None,
                args,
            });
        }),
        0
    );
    assert_eq!(planned(|ir, _, _, _| ir.disable_optimizations = true), 0);
    assert_eq!(
        planned(|_, plan, b, n| plan.memory.masked_sync = Some((b, n))),
        0
    );
    for k in 0..9 {
        assert_eq!(
            planned(|ir, plan, b, n| {
                let image = plan.handles[&ir.blocks[b].code[n].args[0]];
                let r = &mut plan.access[image];
                match k {
                    0 => r.index_value = Some(1),
                    1 => r.binding = Binding::Heap { index: 1 },
                    2 => r.count = Some(2),
                    3 => r.space += 1,
                    4 => r.guarded_texture = true,
                    5 => r.float16_filter = !r.float16_filter,
                    6 => r.nonuniform = true,
                    7 => {
                        r.binding = Binding::Table {
                            offset: 32,
                            index: 1,
                        }
                    }
                    _ => r.flags ^= 1,
                }
            }),
            0,
            "contract {k}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn offline_joined_samples() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let rs = image_root(1);
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for branch_regions in [false, true] {
            let p = Passes {
                sample_join: true,
                branch_regions,
                ..Default::default()
            };
            let t = translate_with_passes(&req, p).unwrap();
            assert_eq!(t.msl.matches(" dx.op 62").count(), 1);
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
