use super::*;
use crate::native_dxil::{decode, stream};
use crate::{bitcode, dxbc};

fn inst(id: Id, block: usize, op: Op, args: &[Id]) -> Inst {
    Inst {
        loc: Location {
            block,
            instruction: id,
        },
        result: Some(id),
        op,
        args: args.to_vec(),
    }
}

fn graph(count: usize) -> Shader {
    let c = dxbc::Container::parse(include_bytes!("../../fixtures/control.dxil")).unwrap();
    let b = bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    let profile = decode::import(&stream::module(b).unwrap(), &c, c.program().unwrap()).unwrap();
    let cmp = |id, predicate| {
        inst(
            id,
            0,
            Op::Compare {
                predicate,
                flags: 0,
            },
            &[0, 1],
        )
    };
    let end = 2 + 2 * count;
    let mut blocks = vec![
        Block {
            code: vec![cmp(4, 2), cmp(5, 1)],
            exit: Exit::Jump(1),
        },
        Block {
            code: vec![inst(6, 1, Op::Phi(vec![0, end]), &[4, 5])],
            exit: Exit::Jump(2),
        },
        Block::default(),
    ];
    for n in 0..count {
        let from = 2 + 2 * n;
        let arm = from + 1;
        let to = from + 2;
        let sub = 7 + 3 * n;
        blocks[from].exit = Exit::Branch {
            cond: 6,
            yes: arm,
            no: to,
        };
        blocks.push(Block {
            code: vec![
                inst(sub, arm, Op::Binary { code: 1, flags: 0 }, &[0, 1]),
                inst(
                    sub + 1,
                    arm,
                    Op::Dx {
                        opcode: 7,
                        callee: 3,
                    },
                    &[sub],
                ),
            ],
            exit: Exit::Jump(to),
        });
        let (edges, args) = if n % 2 == 0 {
            (vec![from, arm], [2, sub + 1])
        } else {
            (vec![arm, from], [sub + 1, 2])
        };
        blocks.push(Block {
            code: vec![inst(sub + 2, to, Op::Phi(edges), &args)],
            exit: Exit::Return,
        });
    }
    blocks[end].exit = Exit::Branch {
        cond: 5,
        yes: 1,
        no: end + 1,
    };
    blocks.push(Block::default());
    Shader {
        wave: profile.wave,
        threads: profile.threads,
        blocks,
        values: (0..7 + 3 * count)
            .map(|n| Value {
                ty: match n {
                    3 => Ty::Other,
                    4..=6 => BOOL,
                    _ => FLOAT,
                },
                data: match n {
                    0 => Data::Bits(0x3f80_0000),
                    1 => Data::Bits(0x8000_0000),
                    2 => Data::Bits(0x7fc0_0001),
                    3 => Data::Function("dx.op.unary.f32".into()),
                    _ => Data::Result,
                },
            })
            .collect(),
        ..Default::default()
    }
}

fn passes() -> Passes {
    Passes {
        repeated_saturates: true,
        ..Passes::NONE
    }
}

#[test]
fn retain_one_same_iteration_selection_with_shuffled_inputs() {
    let mut ir = graph(3);
    let mut plan = verify::check(&ir, None).unwrap();
    let changes = run(&mut ir, None, &mut plan, passes()).unwrap();
    assert_eq!(
        changes
            .iter()
            .filter(|c| c.pass == "repeated_saturates")
            .count(),
        2
    );
    assert_eq!(ir.blocks.len(), 8);
    assert_eq!(ir.blocks[4].code[0].args, [2, 8]);
    assert_eq!(ir.blocks[5].code[0].args, [9]);
    assert_eq!(ir.blocks[6].code[0].args, [12]);
    assert_eq!(ir.blocks[6].exit.targets(), [1, 7]);
    assert_eq!(ir.blocks[1].code[0].args, [4, 5]);
    verify::check(&ir, None).unwrap();
    assert!(run(&mut ir, None, &mut plan, passes()).unwrap().is_empty());
}

#[test]
fn require_identical_arms_and_opt_in() {
    assert!(!Passes::NONE.repeated_saturates);
    assert_eq!(
        Passes::default().repeated_saturates,
        cfg!(feature = "experimental-repeated-saturates")
    );
    for case in 0..11 {
        let mut ir = graph(2);
        match case {
            0 => ir.blocks[6].code[0].args[1] = 1,
            1 => ir.blocks[5].code[0].op = Op::Binary { code: 1, flags: 1 },
            2 => ir.blocks[5].code[0].args.reverse(),
            3 => {
                ir.blocks[4].exit = Exit::Branch {
                    cond: 5,
                    yes: 5,
                    no: 6,
                }
            }
            4 => {
                ir.blocks[4].exit = Exit::Branch {
                    cond: 6,
                    yes: 6,
                    no: 5,
                }
            }
            5 => {
                ir.blocks[5].code[1].op = Op::Dx {
                    opcode: 6,
                    callee: 3,
                }
            }
            6 => {
                ir.values.push(Value {
                    ty: FLOAT,
                    data: Data::Result,
                });
                ir.blocks[6]
                    .code
                    .push(inst(13, 6, Op::Phi(vec![4, 5]), &[2, 11]));
            }
            7 => ir.disable_optimizations = true,
            8 => ir.wave = Default::default(),
            _ => (),
        }
        let original = ir.dump();
        let mut plan = verify::check(&ir, None).unwrap();
        if case == 9 {
            plan.memory.masked_sync = Some((0, 0));
        }
        let p = if case == 10 { Passes::NONE } else { passes() };
        assert!(run(&mut ir, None, &mut plan, p).unwrap().is_empty());
        assert_eq!(ir.dump(), original);
    }
}

#[test]
fn reject_rendezvous_reachable_only_through_a_backedge() {
    for opcode in [80, 83, 110, 122, 244] {
        // Eligibility only. The signatures here are intentionally synthetic.
        let mut ir = graph(2);
        ir.blocks[1]
            .code
            .push(inst(0, 1, Op::Dx { opcode, callee: 3 }, &[]));
        let original = ir.dump();
        assert!(!fold(&mut ir, &mut vec![]).unwrap());
        assert_eq!(ir.dump(), original);
    }
}

#[test]
fn never_share_undefined_inputs_or_cross_effects() {
    for case in 0..5 {
        let mut ir = graph(2);
        match case {
            0..=2 => ir.values[case].data = Data::Undef,
            3 => ir.blocks[4].code.push(inst(
                0,
                4,
                Op::Dx {
                    opcode: 69,
                    callee: 3,
                },
                &[],
            )),
            _ => {
                ir.blocks[5].code[0].op = Op::Binary { code: 0, flags: 0 };
            }
        }
        let original = ir.dump();
        let mut changes = Vec::new();
        assert!(!fold(&mut ir, &mut changes).unwrap());
        assert!(changes.is_empty());
        assert_eq!(ir.dump(), original);
    }
}
