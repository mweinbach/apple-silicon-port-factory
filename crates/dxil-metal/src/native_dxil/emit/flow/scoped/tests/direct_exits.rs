use super::*;

mod carried;

fn branch(yes: usize, no: usize) -> Exit {
    Exit::Branch { cond: 0, yes, no }
}

fn shader(exits: Vec<Exit>) -> Shader {
    let mut ir = guarded_graph(exits);
    let (container, profile, _, _, module) =
        crate::native_dxil::checked_module(include_bytes!("../../../../fixtures/waves.dxil"), None)
            .unwrap();
    ir.wave = crate::native_dxil::decode::import(&module, &container, profile)
        .unwrap()
        .wave;
    ir.values.extend(
        [
            Data::Bits(1),
            Data::Bits(9),
            Data::Result,
            Data::Result,
            Data::Result,
        ]
        .into_iter()
        .map(|data| Value { ty: UINT, data }),
    );
    ir
}

fn retry() -> Shader {
    shader(vec![
        branch(1, 4),
        branch(2, 3),
        Exit::Jump(1),
        Exit::Jump(4),
        Exit::Return,
    ])
}

fn inst(block: usize, result: Option<usize>, op: Op, args: &[usize]) -> Inst {
    Inst {
        loc: Location {
            block,
            instruction: 0,
        },
        result,
        op,
        args: args.to_vec(),
    }
}

fn plain(text: &str) -> String {
    text.lines().map(str::trim).collect::<Vec<_>>().join("\n")
}

#[test]
fn copies_before_each_direct_transfer_include_parallel_backedge_swaps() {
    let mut ir = retry();
    ir.blocks[1].code = vec![
        inst(1, Some(3), Op::Phi(vec![0, 2]), &[1, 4]),
        inst(1, Some(4), Op::Phi(vec![2, 0]), &[3, 2]),
    ];
    ir.blocks[3]
        .code
        .push(inst(3, Some(5), Op::Phi(vec![1]), &[3]));
    cfg::verify(&ir).unwrap();
    let old = render_mode(&ir, GuardMode::NestedBranches);
    let new = plain(&render_mode(&ir, GuardMode::DirectExits));
    assert!(old.contains("} while (block_id == 1u);"));
    assert!(!new.contains("} while (block_id == 1u);"));
    assert_eq!(new.matches("for (;;) {").count(), 1);
    assert!(new.contains("const auto next3 = v4;\nconst auto next4 = v3;\nv3 = next3;\nv4 = next4;\nblock_id = 1u;\ncontinue;"),"{new}");
    assert!(
        new.contains("const auto next5 = v3;\nv5 = next5;\nblock_id = 3u;\nbreak;"),
        "{new}"
    );
    assert_eq!(new.matches("break;").count(), 1);
    assert_eq!(new.matches("continue;").count(), 1);
}

#[test]
fn private_multi_exit_keeps_outer_schedule_and_all_bypass_targets() {
    let mut ir = shader(vec![
        Exit::Jump(1),
        branch(2, 7),
        branch(3, 5),
        branch(4, 2),
        Exit::Jump(6),
        Exit::Jump(6),
        branch(1, 7),
        Exit::Return,
    ]);
    ir.blocks[4]
        .code
        .push(inst(4, Some(3), Op::Binary { code: 0, flags: 0 }, &[1, 2]));
    let text = plain(&render_mode(&ir, GuardMode::DirectExits));
    assert_eq!(text.matches("for (;;) {").count(), 1, "{text}");
    assert!(text.contains("} while (block_id == 1u);"));
    assert!(
        text.contains("visit_4();\nblock_id = 6u;\nbreak;"),
        "{text}"
    );
    assert!(text.contains("block_id = 5u;\nbreak;"), "{text}");
    assert!(text.contains("block_id = 2u;\ncontinue;"), "{text}");
    assert_eq!(text.matches("break;").count(), 2);
    assert!(!text.contains("block_id = 4u;\nbreak;"));
}

#[test]
fn keep_original_schedule_for_switches_extra_latches_and_nonlocal_effects() {
    let same = |ir: &Shader| {
        assert_eq!(
            render_mode(ir, GuardMode::DirectExits),
            render_mode(ir, GuardMode::NestedBranches)
        )
    };
    let mut ir = retry();
    ir.blocks[1].exit = Exit::Switch {
        selector: 1,
        default: 3,
        cases: vec![(1, 2)],
    };
    same(&ir);
    let mut ir = retry();
    ir.blocks[2].exit = branch(1, 1);
    same(&ir);
    let mut ir = retry();
    ir.disable_optimizations = true;
    same(&ir);
    ir.disable_optimizations = false;
    ir.wave = Default::default();
    same(&ir);
    for (b, opcode) in [
        (0, 110),
        (2, 111),
        (2, 80),
        (2, 244),
        (2, 1399),
        (2, 67),
        (4, 83),
        (3, 80),
    ] {
        let mut ir = retry();
        ir.blocks[b]
            .code
            .push(inst(b, None, Op::Dx { opcode, callee: 1 }, &[2]));
        same(&ir);
    }
}

#[test]
fn admit_only_an_unconditional_earlier_shared_barrier() {
    // These synthetic sites exercise scheduling after the normal DXIL
    // signature check. The real importer must still validate each call.
    let mut ir = retry();
    ir.blocks[0].code.push(inst(
        0,
        None,
        Op::Dx {
            opcode: 80,
            callee: 1,
        },
        &[2],
    ));
    ir.blocks[2].code.push(inst(
        2,
        Some(3),
        Op::Dx {
            opcode: 62,
            callee: 1,
        },
        &[],
    ));
    let text = render_mode(&ir, GuardMode::DirectExits);
    assert!(text.contains("for (;;) {"), "{text}");
    ir.blocks[0].code[0].args = vec![1];
    assert_eq!(
        render_mode(&ir, GuardMode::DirectExits),
        render_mode(&ir, GuardMode::NestedBranches)
    );
}

#[test]
fn opt_in_requires_nested_compute_without_a_masked_split() {
    use crate::native_dxil::{
        bindings::Plan,
        emit::ControlFlow,
        optimize::{run, Passes},
    };
    let mut ir = shader(vec![
        branch(1, 5),
        branch(2, 4),
        branch(1, 3),
        Exit::Jump(5),
        Exit::Jump(5),
        Exit::Return,
    ]);
    let blocks: Vec<_> = (0..ir.blocks.len())
        .map(|b| format!("visit_{b}();"))
        .collect();
    let render = |ir: &Shader, p: &Plan| {
        let mut s = String::new();
        let kind = super::super::super::write(
            &mut s,
            ir,
            &blocks,
            "return;",
            false,
            None,
            p,
            Default::default(),
            &mut vec![],
        )
        .unwrap();
        assert_eq!(kind, ControlFlow::Scoped);
        s
    };
    assert_eq!(
        Passes::default().direct_loop_exits,
        cfg!(feature = "experimental-direct-loop-exits")
    );
    let mut p = Plan::new(&[], None, 0).unwrap();
    let mut passes = Passes {
        branch_regions: true,
        nested_branches: true,
        ..Passes::NONE
    };
    run(&mut ir, None, &mut p, passes).unwrap();
    let old = render(&ir, &p);
    assert!(old.contains("} while (block_id == 1u);"));
    passes.direct_loop_exits = true;
    run(&mut ir, None, &mut p, passes).unwrap();
    assert!(render(&ir, &p).contains("for (;;) {"));
    p.memory.masked_sync = Some((0, 0));
    assert_eq!(old, render(&ir, &p));
    p.memory.masked_sync = None;
    passes.nested_branches = false;
    run(&mut ir, None, &mut p, passes).unwrap();
    assert!(!p.direct_loop_exits);
}
