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
        group: 0,
        offset: 8,
        index: 3,
        word: 3,
        predicate: if zero {
            inactive::Predicate::Zero
        } else {
            inactive::Predicate::Nonzero
        },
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
        assert!(t.msl.contains("pf_args[0].unused"));
        assert!(t.msl.find("if (!valid) return;").unwrap() < t.msl.find("t.tex.read(").unwrap());
    }
}

#[test]
fn only_the_fixed_cbv_can_authorize_a_complete_physical_view() {
    let mut rows = inactive::source(DXIL, &layout()).unwrap();
    let g = inactive::contract(&rows).unwrap()[0];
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
    assert_eq!(inactive::contract(&rows).unwrap(), [g]);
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

const INDEPENDENT: &[u8] = include_bytes!("../fixtures/independent.dxil");

#[test]
fn independent_arms_check_the_same_loaded_bits_before_effects() {
    use inactive::{Guard, Predicate};
    let rs = layout();
    let options = CompileOptions::default();
    let req = CompileRequest::new(INDEPENDENT, Some(&rs), &options);
    let original = inactive::source(INDEPENDENT, &rs).unwrap();
    let links = linked(&original);
    assert_eq!(links.len(), 2);
    let (tex, g) = links[0];
    assert_eq!(tex, 5);
    assert_eq!(
        g,
        Guard {
            group: g.group,
            offset: 8,
            index: 3,
            word: 5,
            predicate: Predicate::FloatZero
        }
    );
    for w in [0, 0x8000_0000] {
        assert!(g.accepts(w));
    }
    for w in [
        1,
        0x8000_0001,
        0x7f80_0000,
        0xff80_0000,
        0x7fc0_1234,
        1f32.to_bits(),
    ] {
        assert!(!g.accepts(w));
    }
    let (buffer, h) = links[1];
    assert_eq!(buffer, 6);
    assert_eq!(
        h,
        Guard {
            group: h.group,
            word: 3,
            predicate: Predicate::Zero,
            ..g
        }
    );
    assert_ne!(g.group, h.group);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        let rows = linked(&t.access);
        assert_eq!(rows.len(), 2);
        for ((reg, g), &(expected, h)) in rows.into_iter().zip(&links) {
            assert_eq!(reg, expected);
            assert_eq!(
                g,
                Guard {
                    group: g.group,
                    ..h
                }
            );
            assert!(t.msl.contains(&format!("pf_args[{}].unused", g.group)));
        }
        // The comparison follows the loop. The already executed CBV load
        // supplies its raw word to both the guard and the actual vector.
        let test = t.msl.find("bits & 0x7fffffffu").unwrap();
        assert!(test < t.msl.find("as_type<float>(pf_word1)").unwrap());
        assert!(test < t.msl.find("t.tex.read(").unwrap());
        assert!(t.msl.contains("!= as_type<float>(0x00000000u)") || t.msl.contains("!= 0.0f"));
    }
}

#[test]
fn float_proof_requires_an_exact_zero_literal_and_the_correct_edge() {
    for op in [1, 6, 9, 14] {
        let mut ir = imported(INDEPENDENT);
        let branch = ir
            .blocks
            .iter()
            .position(|b| {
                b.code
                    .iter()
                    .any(|i| matches!(i.op, Op::Compare { predicate: 14, .. }))
            })
            .unwrap();
        let b = &mut ir.blocks[branch];
        let cmp = b
            .code
            .iter_mut()
            .find(|i| matches!(i.op, Op::Compare { predicate: 14, .. }))
            .unwrap();
        let Op::Compare { predicate, .. } = &mut cmp.op else {
            unreachable!()
        };
        *predicate = op;
        cmp.args.swap(0, 1);
        let literal = cmp.args[0];
        if matches!(op, 1 | 9) {
            let Exit::Branch { yes, no, .. } = &mut b.exit else {
                unreachable!()
            };
            std::mem::swap(yes, no);
        }
        ir.values[literal].data = ir::Data::Bits(0x8000_0000);
        assert_eq!(rows(&ir).len(), 2);
        for bits in [1, 0x3f80_0000, 0x7fc0_0000] {
            ir.values[literal].data = ir::Data::Bits(bits);
            assert!(rows(&ir).iter().all(|(r, _)| *r != 5));
        }
        ir.values[literal].data = ir::Data::Zero;
        let Exit::Branch { yes, no, .. } = &mut ir.blocks[branch].exit else {
            unreachable!()
        };
        std::mem::swap(yes, no);
        assert!(rows(&ir).iter().all(|(r, _)| *r != 5));
    }
}

fn move_last_to(code: &mut Vec<Inst>, index: usize) {
    let op = code.pop().unwrap();
    code.insert(index, op);
    for (instruction, op) in code.iter_mut().enumerate() {
        op.loc.instruction = instruction;
    }
}

#[test]
fn a_write_before_the_float_load_prevents_early_rejection() {
    let mut ir = imported(INDEPENDENT);
    let store = find(&ir, 140);
    let mut args = store.args.clone();
    let zero = test(&mut ir).args[1];
    args[1] = zero;
    args[3] = zero;
    append(&mut ir, 0, 140, args, None);
    let code = &mut ir.blocks[0].code;
    let i = code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 59, .. }))
        .unwrap();
    move_last_to(code, i);
    assert!(rows(&ir).is_empty());
}

#[test]
fn a_second_load_after_a_write_cannot_borrow_the_first_loads_proof() {
    let mut ir = imported(INDEPENDENT);
    let load = find(&ir, 59);
    let vector = load.result.unwrap();
    let args = load.args.clone();
    let extract = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, Op::Extract(1)) && i.args == [vector])
        .unwrap()
        .loc;
    let b = extract.block;
    let zero = test(&mut ir).args[1];
    let mut store = find(&ir, 140).args.clone();
    store[1] = zero;
    store[3] = zero;
    append(&mut ir, b, 140, store, None);
    move_last_to(&mut ir.blocks[b].code, extract.instruction);
    // The original load precedes the write and supplies the tested bits.
    assert_eq!(rows(&ir).len(), 2);

    let second = ir.values.len();
    ir.values.push(ir::Value {
        ty: ir.values[vector].ty,
        data: ir::Data::Result,
    });
    append(&mut ir, b, 59, args, Some(second));
    let code = &mut ir.blocks[b].code;
    code[extract.instruction + 1].args[0] = second;
    move_last_to(code, extract.instruction + 1);
    // Same address, different definition. The integer loop proof survives.
    let linked = rows(&ir);
    assert_eq!(linked.len(), 1);
    assert_eq!(linked[0].0, 6);
    assert_eq!(linked[0].1.predicate, inactive::Predicate::Zero);
}

const BYPASS: &[u8] = include_bytes!("../fixtures/inactive_bypass.dxil");

#[test]
fn divergent_store_uses_an_entry_check_only_for_requested_exclusions() {
    let rs = layout();
    let g = inactive::Guard {
        word: 5,
        ..expected(true)[0].1
    };
    let expected = [(5, g), (6, g)];
    assert_eq!(linked(&inactive::source(BYPASS, &rs).unwrap()), expected);
    let options = CompileOptions::default();
    let req = CompileRequest::new(BYPASS, Some(&rs), &options);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        assert_eq!(linked(&t.access), expected);
        let check = t.msl.find("if (!valid) return;").unwrap();
        assert!(check < t.msl.find("// block 0").unwrap());
        assert!(t.msl[..check].contains("if (pf_exclude0) {"));
        assert!(t.msl[..check].contains("pf_entry0 = pf_load(p, size, 20ul)"));
        assert!(t.msl[check..].contains("pf_exclude0 ? pf_entry0 : pf_load("));
        assert!(t.msl.contains("pf_args[0].unused"));
    }
}

#[test]
fn a_conditional_cbv_alone_cannot_authorize_an_entry_read() {
    let ir = imported(BYPASS);
    let mut plan = verify::check(&ir, Some(&layout())).unwrap();
    // The only unconditional read is no longer emitted.
    let first = find(&ir, 59).result.unwrap();
    plan.load_lanes.insert(first, 0);
    inactive::derive(&ir, &mut plan);
    assert!(linked(&plan.access).is_empty());
}
