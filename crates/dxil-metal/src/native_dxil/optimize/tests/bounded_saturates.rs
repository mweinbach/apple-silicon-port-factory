use super::*;

fn sat(id: Id, x: Id) -> Inst {
    inst(
        id,
        Op::Dx {
            opcode: 7,
            callee: 0,
        },
        &[x],
    )
}

fn guard() -> Shader {
    let values = (0..9)
        .map(|id| Value {
            ty: if matches!(id, 3..=6) { BOOL } else { FLOAT },
            data: if id == 0 {
                Data::Bits(1.0f32.to_bits().into())
            } else {
                Data::Result
            },
        })
        .collect();
    let cmp = |id, x| {
        inst(
            id,
            Op::Compare {
                predicate: 3,
                flags: 31,
            },
            &[x, 0],
        )
    };
    Shader {
        values,
        blocks: vec![
            Block {
                code: vec![
                    cmp(3, 1),
                    cmp(4, 2),
                    inst(5, Op::Binary { code: 11, flags: 0 }, &[3, 4]),
                    inst(6, Op::Select, &[3, 3, 5]),
                ],
                exit: Exit::Branch {
                    cond: 6,
                    yes: 1,
                    no: 2,
                },
            },
            Block::default(),
            Block {
                code: vec![sat(7, 1), sat(8, 2)],
                exit: Exit::Return,
            },
        ],
        ..Shader::default()
    }
}
fn count(ir: &Shader) -> usize {
    let mut plan = Plan::new(&[], None, 0).unwrap();
    bounded::upper_bounds(ir, &mut plan, &mut vec![]).unwrap();
    plan.bounded_saturates.len()
}
#[test]
fn only_the_proved_false_edge_carries_bounds() {
    assert_eq!(count(&guard()), 2);
    let mut split = guard();
    split.blocks[1].exit = Exit::Jump(2);
    assert_eq!(count(&split), 0);
    let mut same = guard();
    same.blocks[0].exit = Exit::Branch {
        cond: 6,
        yes: 2,
        no: 2,
    };
    assert_eq!(count(&same), 0);
    let mut other = guard();
    other.blocks[0].code[3].args[1] = 4;
    assert_eq!(count(&other), 0);
    let mut and = guard();
    and.blocks[0].code[2].op = Op::Binary { code: 10, flags: 0 };
    assert_eq!(count(&and), 1);
    let mut wrong = guard();
    wrong.values[0].data = Data::Bits(0x3f80_0001);
    assert_eq!(count(&wrong), 0);
    let mut reversed = guard();
    reversed.blocks[0].code[1].args.reverse();
    assert_eq!(count(&reversed), 1);
    let mut backedge = guard();
    backedge.blocks[2].exit = Exit::Branch {
        cond: 5,
        yes: 2,
        no: 1,
    };
    assert_eq!(count(&backedge), 0);
}
fn falling(k: i32) -> Shader {
    let values = (0..11)
        .map(|id| Value {
            ty: FLOAT,
            data: match id {
                1 => Data::Bits(((127 + k) as u64) << 23),
                2 => Data::Bits(0x8000_0000 | (((127 - k) as u64) << 23)),
                3 => Data::Bits(1.0f32.to_bits().into()),
                _ => Data::Result,
            },
        })
        .collect();
    let math = |id, code, a, b| inst(id, Op::Binary { code, flags: 31 }, &[a, b]);
    Shader {
        values,
        blocks: vec![Block {
            code: vec![
                math(4, 2, 0, 1),
                sat(5, 4),
                math(6, 0, 0, 2),
                math(7, 2, 6, 1),
                sat(8, 7),
                math(9, 1, 3, 8),
                sat(10, 9),
            ],
            exit: Exit::Return,
        }],
        ..Shader::default()
    }
}
fn rewritten(mut ir: Shader) -> bool {
    let mut edits = vec![];
    bounded::ramps(&mut ir, &mut edits);
    let changed = matches!(ir.blocks[0].code[6].op, Op::Select);
    assert_eq!(edits.len(), usize::from(changed));
    changed
}
#[test]
fn ramp_needs_both_exact_powers_and_private_intermediates() {
    for k in -101..=101 {
        assert_eq!(rewritten(falling(k)), (-100..=100).contains(&k));
    }
    for word in [0, 0x7f80_0000, 0x4000_0001, 0xc000_0000] {
        let mut ir = falling(1);
        ir.values[1].data = Data::Bits(word);
        assert!(!rewritten(ir));
    }
    for word in [0x3f00_0000, 0xbeff_ffff, 0xbf00_0001] {
        let mut ir = falling(1);
        ir.values[2].data = Data::Bits(word);
        assert!(!rewritten(ir));
    }
    for reused in 6..=9 {
        let mut ir = falling(1);
        ir.values.push(Value {
            ty: FLOAT,
            data: Data::Result,
        });
        ir.blocks[0].code.push(sat(11, reused));
        assert!(!rewritten(ir));
    }
    let mut no_product = falling(1);
    no_product.blocks[0].code[0].args[0] = 3;
    assert!(!rewritten(no_product));
    let mut unknown = falling(1);
    unknown.values[0].data = Data::Undef;
    assert!(!rewritten(unknown));
    let mut non_fast = falling(1);
    non_fast.blocks[0].code[2].op = Op::Binary { code: 0, flags: 0 };
    assert!(!rewritten(non_fast));
}

#[test]
fn a_nonterminal_use_blocks_all_upstream_intrinsics() {
    let mut ir = guard();
    // A single-use chain through abs, saturation and two bitcasts.
    // Arrange the blocks out of order to catch a one-way SSA scan.
    for ty in [FLOAT, FLOAT, UINT, FLOAT, FLOAT] {
        ir.values.push(Value {
            ty,
            data: Data::Result,
        });
    }
    ir.blocks[2].code.extend([
        inst(
            9,
            Op::Dx {
                opcode: 6,
                callee: 0,
            },
            &[7],
        ),
        sat(10, 9),
        inst(11, Op::Cast(11), &[10]),
        inst(12, Op::Cast(11), &[11]),
    ]);
    ir.blocks[2].exit = Exit::Jump(1);
    ir.blocks[0].exit = Exit::Jump(2);
    let store = Inst {
        result: None,
        ..inst(
            0,
            Op::Dx {
                opcode: 5,
                callee: 0,
            },
            &[0, 0, 0, 12],
        )
    };
    ir.blocks[1].code = vec![store];
    let initial = bounded::composed(&ir);
    assert!([7, 8, 9, 10, 11, 12].into_iter().all(|i| !initial[i]));
    ir.blocks[1]
        .code
        .push(inst(13, Op::Binary { code: 1, flags: 0 }, &[0, 12]));
    let exposed = bounded::composed(&ir);
    assert!([7, 9, 10, 11, 12].into_iter().all(|i| exposed[i]));
    assert!(!exposed[8]);
}
