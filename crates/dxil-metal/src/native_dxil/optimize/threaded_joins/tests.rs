use super::*;
use crate::native_dxil::{decode, stream};
use crate::{bitcode, dxbc};

fn inst(id: Id, op: Op, args: &[Id]) -> Inst {
    Inst {
        loc: Location {
            block: 0,
            instruction: id,
        },
        result: Some(id),
        op,
        args: args.to_vec(),
    }
}

// Use the real compute metadata from the adjacent authored fixture. The
// synthetic scalar graph below is independently verified before each run.
fn graph() -> Shader {
    let c = dxbc::Container::parse(include_bytes!("../../fixtures/control.dxil")).unwrap();
    let b = bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    let profile = decode::import(&stream::module(b).unwrap(), &c, c.program().unwrap()).unwrap();
    let cmp = |id, predicate| {
        inst(
            id,
            Op::Compare {
                predicate,
                flags: 0,
            },
            &[0, 1],
        )
    };
    let add = |id| inst(id, Op::Binary { code: 0, flags: 0 }, &[1, 1]);
    let branch = |cond, yes, no| Exit::Branch { cond, yes, no };
    let phi = |id, edges: &[usize], args: &[Id]| inst(id, Op::Phi(edges.to_vec()), args);
    Shader {
        wave: profile.wave,
        threads: profile.threads,
        values: (0..12)
            .map(|n| Value {
                ty: if matches!(n, 2 | 3) { BOOL } else { UINT },
                data: match n {
                    0 => Data::Zero,
                    1 => Data::Bits(1),
                    11 => Data::Bits(9),
                    _ => Data::Result,
                },
            })
            .collect(),
        blocks: vec![
            Block {
                code: vec![cmp(2, 33)],
                exit: branch(2, 1, 5),
            },
            Block {
                code: vec![cmp(3, 32)],
                exit: branch(3, 2, 3),
            },
            Block {
                code: vec![add(4)],
                exit: Exit::Jump(3),
            },
            Block {
                code: vec![phi(5, &[2, 1], &[4, 0]), phi(6, &[1, 2], &[1, 4])],
                exit: branch(3, 4, 5),
            },
            Block {
                code: vec![add(7)],
                exit: Exit::Jump(5),
            },
            Block {
                code: vec![
                    phi(8, &[0, 3, 4], &[0, 5, 5]),
                    phi(9, &[4, 3, 0], &[6, 6, 1]),
                    phi(10, &[4, 0, 3], &[7, 1, 0]),
                ],
                exit: Exit::Return,
            },
        ],
        ..Default::default()
    }
}

fn passes() -> Passes {
    Passes {
        threaded_joins: true,
        ..Passes::NONE
    }
}

#[test]
fn thread_each_phi_by_its_own_edge_and_keep_the_unrelated_entry() {
    for reverse in [false, true] {
        let mut ir = graph();
        if reverse {
            for b in [1, 3] {
                let Exit::Branch { yes, no, .. } = &mut ir.blocks[b].exit else {
                    unreachable!()
                };
                std::mem::swap(yes, no);
            }
        }
        let mut plan = verify::check(&ir, None).unwrap();
        let edits = run(&mut ir, None, &mut plan, passes()).unwrap();
        assert_eq!(
            edits.iter().filter(|c| c.pass == "threaded_joins").count(),
            1
        );
        assert_eq!(edits[0].block, 3);
        assert_eq!(ir.blocks.len(), 5);
        assert_eq!(
            ir.blocks[1].exit.targets(),
            if reverse { vec![4, 2] } else { vec![2, 4] }
        );
        assert_eq!(ir.blocks[2].exit.targets(), [3]);
        let edge = |n: usize, p| {
            let i = &ir.blocks[4].code[n];
            let Op::Phi(edges) = &i.op else {
                unreachable!()
            };
            i.args[edges.iter().position(|&b| b == p).unwrap()]
        };
        for (n, expected) in [[0, 0, 4], [1, 1, 4], [1, 0, 7]].into_iter().enumerate() {
            assert_eq!([edge(n, 0), edge(n, 1), edge(n, 3)], expected);
        }
        verify::check(&ir, None).unwrap();
        assert!(run(&mut ir, None, &mut plan, passes()).unwrap().is_empty());
    }
}

#[test]
fn gate_stage_source_mask_and_pass_without_rewriting() {
    assert!(!Passes::NONE.threaded_joins);
    assert_eq!(
        Passes::default().threaded_joins,
        cfg!(feature = "experimental-threaded-joins")
    );
    for edit in 0..4 {
        let mut ir = graph();
        if edit == 0 {
            ir.wave = Default::default();
        }
        ir.disable_optimizations = edit == 1;
        let mut plan = verify::check(&ir, None).unwrap();
        if edit == 2 {
            plan.memory.masked_sync = Some((0, 0));
        }
        let original = ir.dump();
        let opts = if edit == 3 { Passes::NONE } else { passes() };
        assert!(run(&mut ir, None, &mut plan, opts).unwrap().is_empty());
        assert_eq!(ir.dump(), original);
    }
}

#[test]
fn reject_other_predicates_escaping_copies_and_cycles() {
    for edit in 0..6 {
        let mut ir = graph();
        match edit {
            0 => {
                ir.blocks[3].exit = Exit::Branch {
                    cond: 2,
                    yes: 4,
                    no: 5,
                }
            }
            1 => {
                ir.blocks[3].exit = Exit::Branch {
                    cond: 3,
                    yes: 5,
                    no: 4,
                }
            }
            2 => ir.blocks[4].code[0].args[0] = 5,
            3 => {
                let op = ir.blocks[4].code.pop().unwrap();
                ir.blocks[3].code.push(op);
            }
            // A genuine loop or a cycle with an additional entry.
            _ => {
                if edit == 4 {
                    ir.blocks[0].exit = Exit::Jump(1);
                    for i in &mut ir.blocks[5].code {
                        let Op::Phi(edges) = &mut i.op else {
                            unreachable!()
                        };
                        let k = edges.iter().position(|&b| b == 0).unwrap();
                        edges.remove(k);
                        i.args.remove(k);
                    }
                }
                ir.blocks[5].exit = Exit::Branch {
                    cond: 2,
                    yes: 1,
                    no: 6,
                };
                ir.blocks.push(Block::default());
            }
        }
        let original = ir.dump();
        cfg::verify(&ir).unwrap();
        let mut changes = vec![];
        assert!(!fold(&mut ir, &[0, 1, 2, 3, 4, 5, 6], &mut changes).unwrap());
        assert!(changes.is_empty());
        assert_eq!(ir.dump(), original);
    }
}

#[test]
fn decline_convergence_unknown_effects_and_undefined_inputs() {
    // Probe eligibility directly. Fabricated DX signatures cannot pass the
    // real input validator, whose checks always precede this optional pass.
    for opcode in [60, 83, 110, 122, 80, 244, 67, 139, 999] {
        let mut ir = graph();
        ir.blocks[2].code[0].op = Op::Dx { opcode, callee: 0 };
        ir.blocks[2].code[0].args = vec![11];
        assert!(!fold(&mut ir, &[0, 1, 2, 3, 4, 5], &mut vec![]).unwrap());
    }
    let mut ir = graph();
    ir.values[0].data = Data::Undef;
    assert!(!fold(&mut ir, &[0, 1, 2, 3, 4, 5], &mut vec![]).unwrap());
}
