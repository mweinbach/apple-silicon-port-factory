use super::*;
use crate::native_dxil::{bindings::Plan, optimize::Passes};

fn accumulators(body: Vec<Exit>) -> Shader {
    let latch = body.len() + 2;
    let exit = latch + 1;
    let mut edges = vec![branch(1, exit + 1), branch(exit, 2)];
    edges.extend(body);
    edges.extend([branch(1, exit), Exit::Jump(exit + 1), Exit::Return]);
    let mut ir = shader(edges);
    ir.values.push(Value {
        ty: UINT,
        data: Data::Result,
    });
    // Each back edge swaps the two old values. Neither the predecessor
    // order nor the destination order has to match at the common exit.
    ir.blocks[1].code = vec![
        inst(1, Some(3), Op::Phi(vec![0, latch]), &[1, 4]),
        inst(1, Some(4), Op::Phi(vec![latch, 0]), &[3, 2]),
    ];
    ir.blocks[exit].code = vec![
        inst(exit, Some(5), Op::Phi(vec![latch, 1]), &[3, 4]),
        inst(exit, Some(6), Op::Phi(vec![1, latch]), &[3, 4]),
    ];
    ir
}

fn render(ir: &Shader, plan: Option<&Plan>) -> String {
    let order = cfg::verify(ir).unwrap();
    let pred = cfg::predecessors(&ir.blocks).unwrap();
    let loops = cfg::natural_loops(&ir.blocks, &order, &pred).unwrap();
    let joins = cfg::joins(&ir.blocks, &pred);
    let blocks: Vec<_> = (0..ir.blocks.len())
        .map(|i| format!("visit_{i}();"))
        .collect();
    let mut out = String::new();
    write(
        &mut out,
        ir,
        &blocks,
        "return;",
        &order,
        &loops,
        &joins,
        GuardMode::NestedBranches,
        plan,
    )
    .unwrap();
    plain(&out)
}

#[test]
fn one_exit_snapshot_preserves_both_tests_and_parallel_swaps() {
    let mut ir = accumulators(vec![]);
    let p = Plan::new(&[], None, 0).unwrap();
    assert_eq!(
        Passes::default().carried_exits,
        cfg!(feature = "experimental-carried-exits")
    );
    for reverse in [false, true] {
        if reverse {
            ir.blocks[1].exit = branch(2, 3);
            ir.blocks[2].exit = branch(3, 1);
        }
        let old = render(&ir, None);
        let s = render(&ir, Some(&p));
        assert_eq!(old.matches("const auto next5 =").count(), 2);
        assert_eq!(s.matches("const auto next5 =").count(), 1, "{s}");
        assert!(
            s.contains("const auto next3 = v4;\nconst auto next4 = v3;\nv3 = next3;\nv4 = next4;"),
            "{s}"
        );
        assert!(s.contains("const auto next5 = v4;\nconst auto next6 = v3;\nv5 = next5;\nv6 = next6;\nblock_id = 3u;"),"{s}");
        let stop = if reverse {
            "if (true) break;"
        } else {
            "if (!true) break;"
        };
        assert!(s.find(stop).unwrap() < s.find("const auto next5").unwrap());
        assert_eq!(s.matches("break;").count(), 2);
        assert_eq!(s.matches("for (;;) {").count(), 1);
        assert!(s.find("for (;;) {").unwrap() > s.find("visit_0();").unwrap());
        for b in 0..5 {
            assert_eq!(s.matches(&format!("visit_{b}();")).count(), 1);
        }
    }
}

#[test]
fn allow_inner_cycles_and_switches_only_when_the_latch_break_is_local() {
    let p = Plan::new(&[], None, 0).unwrap();
    let ir = accumulators(vec![
        branch(3, 4),
        Exit::Jump(2),
        Exit::Switch {
            selector: 1,
            default: 5,
            cases: vec![(0, 6)],
        },
        Exit::Jump(7),
        Exit::Jump(7),
    ]);
    let s = render(&ir, Some(&p));
    assert_eq!(s.matches("const auto next5 =").count(), 1, "{s}");
    assert!(s.contains("} while (block_id == 2u);"));
    assert_eq!(s.matches("switch (").count(), 1);
    let ir = accumulators(vec![Exit::Switch {
        selector: 1,
        default: 3,
        cases: vec![(0, 3)],
    }]);
    assert_eq!(render(&ir, Some(&p)), render(&ir, None));
}

#[test]
fn refuse_escaping_values_unmatched_results_and_extra_transfers() {
    let mut p = Plan::new(&[], None, 0).unwrap();
    let same = |ir: &Shader| assert_eq!(render(ir, Some(&p)), render(ir, None));
    let mut ir = accumulators(vec![]);
    ir.blocks[3].code[0].args[0] = 4;
    same(&ir);
    let mut ir = accumulators(vec![]);
    ir.blocks[3].exit = Exit::Switch {
        selector: 3,
        default: 4,
        cases: vec![],
    };
    same(&ir);
    let mut ir = accumulators(vec![]);
    ir.values.push(Value {
        ty: UINT,
        data: Data::Result,
    });
    ir.blocks[3]
        .code
        .push(inst(3, Some(7), Op::Binary { code: 0, flags: 0 }, &[4, 5]));
    same(&ir);
    let mut ir = accumulators(vec![]);
    ir.values[1].data = Data::Undef;
    same(&ir);
    let mut ir = accumulators(vec![]);
    ir.disable_optimizations = true;
    same(&ir);
    let mut ir = accumulators(vec![branch(3, 5)]);
    same(&ir);
    ir.blocks[2].exit = branch(3, 1);
    for i in &mut ir.blocks[1].code {
        let Op::Phi(pred) = &mut i.op else {
            unreachable!()
        };
        pred.push(2);
        i.args.push(1);
    }
    same(&ir);
    let ir = accumulators(vec![]);
    p.mip_extents.insert(5, 4);
    assert_eq!(render(&ir, Some(&p)), render(&ir, None));
}

#[test]
fn reject_lane_sensitive_code_and_loop_barriers() {
    let p = Plan::new(&[], None, 0).unwrap();
    for opcode in [80, 110, 123, 135, 221, 244] {
        let mut ir = accumulators(vec![]);
        ir.blocks[2]
            .code
            .push(inst(2, None, Op::Dx { opcode, callee: 1 }, &[2]));
        assert_eq!(render(&ir, Some(&p)), render(&ir, None));
    }
    let mut ir = accumulators(vec![]);
    ir.blocks[0].code.push(inst(
        0,
        None,
        Op::Dx {
            opcode: 80,
            callee: 1,
        },
        &[2],
    ));
    assert!(render(&ir, Some(&p)).contains("for (;;) {"));
}
