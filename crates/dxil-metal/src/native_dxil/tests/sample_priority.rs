use super::*;

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/sample_priority.dxil");

pub(super) fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 5, 2), range(Class::Uav, 0, 1, 7)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 1, 0)]),
    ])
}

#[test]
fn prioritize_only_complete_ordered_joins() {
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        for (branch_regions, sample_join) in [(false, true), (true, false), (true, true)] {
            let passes = Passes {
                branch_regions,
                sample_join,
                sample_priority: false,
                ..base
            };
            let before = inspect(&req, passes).unwrap();
            let after = inspect(
                &req,
                Passes {
                    sample_priority: true,
                    ..passes
                },
            )
            .unwrap();
            assert_eq!(before.input_ir, after.input_ir);
            assert_eq!(before.output_ir, after.output_ir);
            let a = before.translation;
            let mut b = after.translation;
            if !sample_join || !branch_regions {
                assert_eq!(a, b);
                continue;
            }
            assert_eq!(b.msl.matches("threadgroup_barrier(").count(), 1);
            assert_eq!(b.msl.matches(" dx.op 62").count(), 1);
            assert_eq!(b.msl.matches("slots[pf_slot").count(), 1);
            assert_eq!(b.msl.matches("const uint pf_match").count(), 1);
            assert_eq!(b.msl.matches(" = 2u + ctz(pf_match").count(), 1);
            assert_eq!(b.msl.matches("if (pf_pending").count(), 1);
            let rank = b.msl.lines().find(|l| l.contains("ctz(pf_match")).unwrap();
            assert!(rank.ends_with(" | 8u);"));
            let (_, body) = b.msl.split_once("if (pf_pending").unwrap();
            assert!(body.contains("slots[pf_slot"));
            assert!(!a.msl.contains("pf_match"));
            assert_eq!(
                b.optimizations
                    .iter()
                    .filter(|p| p.pass == "sample_priority")
                    .count(),
                1
            );
            b.optimizations.retain(|p| p.pass != "sample_priority");
            b.msl = a.msl.clone();
            assert_eq!(a, b);
        }
    }
}

// Start with verified, linked DXIL. Mutate one scheduling premise at a
// time without asking the importer to accept a malformed program.
fn planned(edit: impl FnOnce(&mut ir::Shader, &mut bindings::Plan, usize)) -> bool {
    let rs = layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    link_access(&mut ir, Some(&rs), &mut plan, Some(Passes::NONE)).unwrap();
    compute_guards(&ir, &mut plan);
    let test = ir
        .blocks
        .iter()
        .position(|b| {
            b.code.len() == 1 && matches!(b.code[0].op, ir::Op::Compare { predicate: 1, .. })
        })
        .unwrap();
    edit(&mut ir, &mut plan, test);
    let mut changes = vec![];
    emit::SampleJoins::derive(&ir, &plan, &mut changes, true);
    changes.iter().any(|p| p.pass == "sample_priority")
}

#[test]
fn retain_control_flow_for_extra_edges_work_or_different_slots() {
    use ir::{Exit, Inst, Op};
    assert!(planned(|_, _, _| {}));
    assert!(!planned(|ir, _, b| {
        let Exit::Branch { yes, no, .. } = &mut ir.blocks[b].exit else {
            panic!()
        };
        std::mem::swap(yes, no);
    }));
    assert!(!planned(|ir, _, b| {
        ir.blocks[0].exit = Exit::Jump(b);
    }));
    assert!(!planned(|ir, _, b| {
        let (callee, args) = ir
            .blocks
            .iter()
            .flat_map(|b| &b.code)
            .find_map(|i| match i.op {
                Op::Dx { opcode: 80, callee } => Some((callee, i.args.clone())),
                _ => None,
            })
            .unwrap();
        let loc = ir.blocks[b].code[0].loc;
        ir.blocks[b].code.insert(
            0,
            Inst {
                op: Op::Dx { opcode: 80, callee },
                loc,
                result: None,
                args,
            },
        );
    }));
    assert!(!planned(|ir, _, b| {
        let Op::Compare { predicate, .. } = &mut ir.blocks[b].code[0].op else {
            panic!()
        };
        *predicate = 2;
    }));
    assert!(!planned(|ir, _, b| {
        let coord = ir
            .blocks
            .iter()
            .flat_map(|b| &b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode: 62, .. }))
            .unwrap()
            .args[2];
        ir.blocks[b].code[0].args[0] = coord;
    }));
    for slot in [0, 1, 7, u32::MAX] {
        assert!(!planned(|ir, p, b| {
            let Exit::Branch { yes, .. } = ir.blocks[b].exit else {
                panic!()
            };
            let i = ir.blocks[yes]
                .code
                .iter()
                .find(|i| matches!(i.op, Op::Dx { opcode: 62, .. }))
                .unwrap();
            let image = p.handles[&i.args[0]];
            let Binding::Table { index, .. } = &mut p.access[image].binding else {
                panic!()
            };
            *index = slot;
        }));
    }
    assert!(!planned(|_, p, b| p.memory.masked_sync = Some((b, 0))));
    assert!(!planned(|ir, _, _| ir.disable_optimizations = true));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn offline_sample_priority() {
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
        for sample_priority in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    branch_regions: true,
                    sample_join: true,
                    sample_priority,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(t.msl.contains("pf_match"), sample_priority);
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
