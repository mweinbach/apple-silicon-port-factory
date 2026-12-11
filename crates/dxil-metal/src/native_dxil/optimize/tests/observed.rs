use super::super::observed::derive;
use super::*;

fn dx(id: Id, opcode: u32, args: &[Id]) -> Inst {
    inst(id, Op::Dx { opcode, callee: 0 }, args)
}
fn bin(id: Id, code: u32, a: Id, b: Id) -> Inst {
    inst(id, Op::Binary { code, flags: 0 }, &[a, b])
}
fn graph() -> Shader {
    // The three ordinary blocks are deliberately out of numerical order.
    let values = (0..16)
        .map(|i| Value {
            ty: match i {
                7 | 10 => BOOL,
                15 => UINT,
                _ => FLOAT,
            },
            data: match i {
                0 => Data::Bits(0),
                1 => Data::Bits(0x8000_0000),
                2 => Data::Bits(0x3f80_0000),
                _ => Data::Result,
            },
        })
        .collect();
    Shader {
        values,
        blocks: vec![
            Block {
                code: vec![bin(3, 0, 0, 2), bin(4, 1, 2, 1), dx(5, 35, &[3, 4])],
                exit: Exit::Jump(2),
            },
            Block {
                code: vec![bin(8, 2, 6, 2), dx(9, 7, &[8])],
                exit: Exit::Return,
            },
            Block {
                code: vec![
                    dx(6, 36, &[4, 5]),
                    inst(
                        7,
                        Op::Compare {
                            predicate: 5,
                            flags: 0,
                        },
                        &[6, 0],
                    ),
                    inst(
                        10,
                        Op::Compare {
                            predicate: 2,
                            flags: 0,
                        },
                        &[3, 0],
                    ),
                    inst(11, Op::Select, &[10, 3, 0]),
                    dx(12, 24, &[11]),
                ],
                exit: Exit::Jump(1),
            },
        ],
        ..Shader::default()
    }
}
fn analyze(ir: &Shader) -> Plan {
    let mut plan = Plan::new(&[], None, 0).unwrap();
    plan.ordered_saturate = true;
    derive(
        ir,
        &mut plan,
        Passes {
            observed_extrema: true,
            positive_roots: true,
            ..Passes::NONE
        },
        &mut vec![],
    )
    .unwrap();
    plan
}

#[test]
fn prove_all_consumers_including_cross_block_and_phi_uses() {
    let ok = analyze(&graph());
    assert_eq!(ok.numeric_extrema, [5, 6].into_iter().collect());
    assert_eq!(ok.positive_roots, [11].into_iter().collect());
    for escape in [
        inst(15, Op::Cast(11), &[8]),
        bin(13, 4, 2, 6),
        dx(13, 23, &[6]),
        inst(13, Op::Select, &[7, 8, 2]),
    ] {
        let mut ir = graph();
        ir.blocks[1].code.push(escape);
        assert!(analyze(&ir).numeric_extrema.is_empty());
    }
    let mut phi = graph();
    phi.blocks[1]
        .code
        .insert(0, inst(13, Op::Phi(vec![2]), &[6]));
    assert!(analyze(&phi).numeric_extrema.is_empty());
    let mut split = graph();
    split.blocks[1].code.push(inst(15, Op::Cast(11), &[5]));
    assert_eq!(analyze(&split).numeric_extrema, [6].into_iter().collect());
    let mut raw = graph();
    raw.blocks[0].code[2].args[0] = 2;
    assert!(analyze(&raw).numeric_extrema.is_empty());
}

#[test]
fn require_the_same_tested_value_exact_zero_and_only_square_roots() {
    for (arg, v) in [(1, 4), (2, 1)] {
        let mut ir = graph();
        ir.blocks[2].code[3].args[arg] = v;
        assert!(analyze(&ir).positive_roots.is_empty());
    }
    for p in [1, 3, 4, 5, 10, 11] {
        let mut ir = graph();
        ir.blocks[2].code[2].op = Op::Compare {
            predicate: p,
            flags: 0,
        };
        assert!(analyze(&ir).positive_roots.is_empty());
    }
    let mut extra = graph();
    extra.blocks[1].code.push(inst(15, Op::Cast(11), &[11]));
    assert!(analyze(&extra).positive_roots.is_empty());
    let mut raw = graph();
    raw.blocks[2].code[2].args[0] = 2;
    raw.blocks[2].code[3].args[1] = 2;
    assert!(analyze(&raw).positive_roots.is_empty());
}
