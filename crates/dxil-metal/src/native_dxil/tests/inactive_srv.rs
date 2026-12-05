use super::*;
use ir::{Exit, Inst, Op, Shader};

const DXIL: &[u8] = include_bytes!("../fixtures/inactive.dxil");

fn layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 5, 2, 1), range(Class::Uav, 0, 1, 4)]),
        Param::DescriptorTable(vec![range(Class::Cbv, 2, 1, 3)]),
    ])
}

fn rows(ir: &Shader) -> Vec<(u32, inactive::Guard)> {
    let mut plan = verify::check(ir, Some(&layout())).unwrap();
    inactive::derive(ir, &mut plan);
    linked(&plan.access)
}

fn linked(access: &[ResourceAccess]) -> Vec<(u32, inactive::Guard)> {
    let mut rows = access
        .iter()
        .filter_map(|a| a.inactive.map(|g| (a.register, g)))
        .collect::<Vec<_>>();
    rows.sort_by_key(|r| r.0);
    rows
}

fn expected(zero: bool) -> Vec<(u32, inactive::Guard)> {
    let g = inactive::Guard {
        offset: 8,
        index: 3,
        word: 3,
        zero,
    };
    vec![(5, g), (6, g)]
}

#[test]
fn original_and_emitted_edges_exclude_only_the_two_loop_reads() {
    let rs = layout();
    assert_eq!(
        linked(&inactive::source(DXIL, &rs).unwrap()),
        expected(true)
    );
    let options = CompileOptions::default();
    let req = CompileRequest::new(DXIL, Some(&rs), &options);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        assert_eq!(linked(&t.access), expected(true));
        assert!(t.msl.contains("pf_args->unused"));
        assert!(t.msl.find("if (!valid) return;").unwrap() < t.msl.find("t.tex.read(").unwrap());
    }
}

#[test]
fn only_the_fixed_cbv_can_authorize_a_complete_physical_view() {
    let mut rows = inactive::source(DXIL, &layout()).unwrap();
    let g = inactive::contract(&rows).unwrap().unwrap();
    let mut alias = rows
        .iter()
        .find(|a| g.source_bytes(a).is_some())
        .unwrap()
        .clone();
    assert_eq!(g.source_bytes(&alias), Some(16));
    assert!(g.covered_by(256, 256, 16));
    for (start, size, declared) in [(4, 256, 16), (256, 16, 16), (256, 256, 260), (256, 256, 12)] {
        assert!(!g.covered_by(start, size, declared));
    }
    rows.push(alias.clone());
    assert!(inactive::contract(&rows).is_err());
    rows.pop();
    // Another selection can reach the same slot. Visiting it must never
    // replace the result for the actual source, in either row order.
    alias.count = Some(2);
    alias.index_value = Some(1);
    assert_eq!(g.source_bytes(&alias), None);
    rows.push(alias);
    assert_eq!(inactive::contract(&rows).unwrap(), Some(g));
    let i = rows
        .iter()
        .position(|a| matches!(a.kind, ResourceKind::Structured { .. }))
        .unwrap();
    for stride in [0, 6, 2052] {
        rows[i].kind = ResourceKind::Structured { stride };
        assert!(inactive::contract(&rows).is_err());
    }
}

fn find(ir: &Shader, op: u32) -> &Inst {
    ir.blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op,Op::Dx{opcode,..} if opcode==op))
        .unwrap()
}

fn test(ir: &mut Shader) -> &mut Inst {
    ir.blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| {
            matches!(
                i.op,
                Op::Compare {
                    predicate: 32 | 33,
                    ..
                }
            )
        })
        .unwrap()
}

#[test]
fn opposite_edge_and_operand_order_follow_the_actual_comparison() {
    let mut ir = imported(DXIL);
    test(&mut ir).args.swap(0, 1);
    assert_eq!(rows(&ir), expected(true));
    let Op::Compare { predicate, .. } = &mut test(&mut ir).op else {
        unreachable!()
    };
    *predicate = 33;
    assert_eq!(rows(&ir), expected(false));
    let tid = find(&ir, 93).result.unwrap();
    test(&mut ir).args[1] = tid;
    assert!(rows(&ir).is_empty());
}

fn append(ir: &mut Shader, block: usize, op: u32, args: Vec<usize>, result: Option<usize>) {
    let Op::Dx { opcode, callee } = find(ir, op).op else {
        unreachable!()
    };
    let instruction = ir.blocks[block].code.len();
    ir.blocks[block].code.push(Inst {
        loc: ir::Location { block, instruction },
        result,
        op: Op::Dx { opcode, callee },
        args,
    });
}

#[test]
fn another_reachable_handle_use_keeps_its_row_ordinary() {
    let mut ir = imported(DXIL);
    let read = find(&ir, 66);
    let args = read.args.clone();
    let ty = ir.values[read.result.unwrap()].ty;
    let id = ir.values.len();
    ir.values.push(ir::Value {
        ty,
        data: ir::Data::Result,
    });
    // A second texture load at the merge is reachable even on the edge
    // skipping the loop. The structured read remains inside the loop.
    let b = find(&ir, 140).loc.block;
    append(&mut ir, b, 66, args, Some(id));
    assert_eq!(rows(&ir), expected(true)[1..]);
}

#[test]
fn an_effect_before_the_check_or_on_a_skipped_path_forbids_exclusion() {
    for early in [false, true] {
        let mut ir = imported(DXIL);
        let zero = test(&mut ir).args[1];
        assert_eq!(ir.uint(zero).unwrap(), 0);
        let mut args = find(&ir, 140).args.clone();
        args[1] = zero;
        args[3] = zero;
        let b = if early {
            0
        } else {
            ir.blocks
                .iter()
                .position(|b| matches!(b.exit, Exit::Return))
                .unwrap()
        };
        append(&mut ir, b, 140, args, None);
        assert!(rows(&ir).is_empty());
    }
}
