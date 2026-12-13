use super::*;

fn inst(id: Id, op: Op, args: &[Id]) -> Inst {
    Inst {
        loc: Location {
            block: 0,
            instruction: id,
        },
        op,
        args: args.to_vec(),
        result: Some(id),
    }
}

// IDs 0 and 1 are bool constants, 2 the predicate, 3 its identity phi,
// 4 the vote, 5 the result, 6 a distinct predicate.
fn graph(opcode: u32, code: u32) -> Shader {
    Shader {
        values: (0..7)
            .map(|i| Value {
                ty: BOOL,
                data: match i {
                    0 => Data::Zero,
                    1 => Data::Bits(1),
                    _ => Data::Result,
                },
            })
            .collect(),
        blocks: vec![
            Block {
                code: vec![],
                exit: Exit::Branch {
                    cond: 2,
                    yes: 1,
                    no: 2,
                },
            },
            Block {
                code: vec![],
                exit: Exit::Jump(2),
            },
            Block {
                code: vec![
                    inst(3, Op::Phi(vec![1, 0]), &[1, 0]),
                    inst(4, Op::Dx { opcode, callee: 0 }, &[2]),
                    inst(5, Op::Binary { code, flags: 0 }, &[3, 4]),
                ],
                exit: Exit::Return,
            },
        ],
        ..Default::default()
    }
}

fn pairs(ir: &Shader) -> BTreeMap<Id, Id> {
    let mut identities = BTreeMap::new();
    let mut jumps = vec![];
    branches(
        ir,
        &cfg::predecessors(&ir.blocks).unwrap(),
        &mut identities,
        &mut jumps,
    );
    assert!(jumps.is_empty());
    absorbed(ir, &identities)
}

#[test]
fn same_lane_and_polarity_are_required() {
    for (op, code) in [(114, 11), (113, 10)] {
        for direct in [true, false] {
            for reversed in [true, false] {
                let mut ir = graph(op, code);
                if direct {
                    ir.blocks[2].code[2].args[0] = 2;
                }
                if reversed {
                    ir.blocks[2].code[2].args.reverse();
                }
                assert_eq!(pairs(&ir), BTreeMap::from([(5, 2)]));
            }
        }
        let mut ir = graph(op, code);
        ir.blocks[0].exit = Exit::Branch {
            cond: 2,
            yes: 2,
            no: 1,
        };
        assert!(pairs(&ir).is_empty());
        ir.blocks[2].code[0].args.reverse();
        assert_eq!(pairs(&ir), BTreeMap::from([(5, 2)]));
        for edit in 0..9 {
            let mut ir = graph(op, code);
            match edit {
                0 => ir.blocks[2].code[0].args.reverse(),
                1 => ir.blocks[2].code[1].args[0] = 6,
                2 => ir.blocks[2].code[2].args[0] = 6,
                3 => ir.blocks[2].code[2].op = Op::Binary { code, flags: 1 },
                4 => ir.values[2].data = Data::Undef,
                5 => ir.values[5].ty = UINT,
                6 => ir.blocks[1].code.push(inst(
                    6,
                    Op::Dx {
                        opcode: 80,
                        callee: 0,
                    },
                    &[],
                )),
                7 => {
                    let vote = ir.blocks[2].code.remove(1);
                    ir.blocks[0].code.push(vote);
                }
                _ => ir.blocks.push(Block {
                    code: vec![],
                    exit: Exit::Jump(1),
                }),
            }
            assert!(pairs(&ir).is_empty(), "opcode={op} mutation={edit}");
        }
    }
    for (op, code) in [(113, 11), (114, 10), (115, 11), (113, 12)] {
        assert!(pairs(&graph(op, code)).is_empty());
    }
}

#[test]
fn only_bypass_an_empty_vote_arm_without_phi_observers() {
    for edit in 0..6 {
        let mut ir = graph(114, 11);
        ir.blocks[0].code.push(inst(
            2,
            Op::Dx {
                opcode: 115,
                callee: 0,
            },
            &[6],
        ));
        ir.blocks[2].code.clear();
        match edit {
            0 => {}
            1 => ir.blocks[2]
                .code
                .push(inst(3, Op::Phi(vec![0, 1]), &[0, 1])),
            2 => ir.blocks[1].code.push(inst(
                4,
                Op::Dx {
                    opcode: 80,
                    callee: 0,
                },
                &[],
            )),
            3 => {
                ir.blocks[0].code[0].op = Op::Dx {
                    opcode: 110,
                    callee: 0,
                }
            }
            4 => ir.blocks.push(Block {
                code: vec![],
                exit: Exit::Jump(2),
            }),
            _ => ir.blocks[1].exit = Exit::Jump(1),
        }
        let mut jumps = vec![];
        branches(
            &ir,
            &cfg::predecessors(&ir.blocks).unwrap(),
            &mut BTreeMap::new(),
            &mut jumps,
        );
        if edit == 0 {
            assert_eq!(jumps, [(0, 2)]);
        } else {
            assert!(jumps.is_empty(), "edit={edit}");
        }
    }
}
