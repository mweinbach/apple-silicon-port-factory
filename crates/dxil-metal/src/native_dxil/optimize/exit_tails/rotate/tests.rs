use super::*;
use crate::native_dxil::{decode, emit, stream};
use crate::{bitcode, dxbc};

fn binary(code: u32) -> Op {
    Op::Binary { code, flags: 0 }
}
fn cmp(predicate: u32) -> Op {
    Op::Compare {
        predicate,
        flags: 0,
    }
}
fn i(block: usize, result: Id, op: Op, args: &[Id]) -> Inst {
    Inst {
        loc: Location {
            block,
            instruction: result,
        },
        result: Some(result),
        op,
        args: args.to_vec(),
    }
}

// One arbitrary coordinate, a wrapping offset, two independent index
// projections, one unrelated bypass and a depth test. Mix the PHI orders
// intentionally. The imported profile supplies only compute metadata.
fn graph() -> Shader {
    let c = dxbc::Container::parse(include_bytes!("../../../fixtures/control.dxil")).unwrap();
    let b = bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    let profile = decode::import(&stream::module(b).unwrap(), &c, c.program().unwrap()).unwrap();
    let branch = |cond, yes, no| Exit::Branch { cond, yes, no };
    let floor = || Op::Dx {
        opcode: 27,
        callee: 7,
    };
    let project = |b, f, lo, hi, scaled| {
        vec![
            i(b, f, binary(8), &[lo, 1]),
            i(b, f + 1, binary(10), &[f, 2]),
            i(b, f + 2, Op::Cast(5), &[f + 1]),
            i(b, f + 3, binary(0), &[scaled, 4]),
            i(b, f + 4, binary(0), &[f + 3, f + 2]),
            i(b, f + 5, binary(8), &[hi, 1]),
            i(b, f + 6, binary(10), &[f + 5, 2]),
            i(b, f + 7, Op::Cast(5), &[f + 6]),
            i(b, f + 8, binary(0), &[f + 4, f + 7]),
        ]
    };
    let mut early = vec![i(5, 27, binary(0), &[20, 10])];
    early.extend(project(5, 28, 27, 27, 22));
    let mut ordinary = vec![
        i(8, 41, Op::Phi(vec![7, 1]), &[39, 17]),
        i(8, 42, Op::Phi(vec![1, 7]), &[9, 40]),
        i(8, 43, binary(10), &[42, 3]),
        i(8, 44, binary(0), &[43, 10]),
        i(8, 45, binary(0), &[42, 10]),
        i(8, 46, binary(2), &[41, 5]),
    ];
    ordinary.extend(project(8, 47, 45, 44, 46));
    Shader {
        wave: profile.wave,
        threads: profile.threads,
        values: (0..=56)
            .map(|n| Value {
                ty: match n {
                    7 => Ty::Other,
                    13..=15 | 18 | 21 | 26 | 38 => BOOL,
                    4..=6
                    | 11
                    | 12
                    | 16
                    | 17
                    | 19
                    | 22..=24
                    | 30..=32
                    | 35
                    | 36
                    | 39
                    | 41
                    | 46
                    | 49..=51
                    | 54..=56 => FLOAT,
                    _ => UINT,
                },
                data: match n {
                    0 | 6 => Data::Zero,
                    1 => Data::Bits(1),
                    2 => Data::Bits(15),
                    3 => Data::Bits(i32::MAX as u64),
                    4 => Data::Bits(u64::from(0.5f32.to_bits())),
                    5 => Data::Bits(u64::from(3f32.to_bits())),
                    7 => Data::Function("dx.op.unary.f32".into()),
                    8 => Data::Bits(9),
                    _ => Data::Result,
                },
            })
            .collect(),
        blocks: vec![
            Block {
                code: vec![
                    i(0, 9, binary(0), &[1, 1]),
                    i(0, 10, binary(0), &[1, 2]),
                    i(0, 11, binary(0), &[4, 4]),
                    i(0, 12, Op::Cast(5), &[2]),
                    i(0, 13, cmp(3), &[11, 6]),
                    i(0, 14, cmp(4), &[11, 12]),
                    i(0, 15, binary(10), &[13, 14]),
                ],
                exit: branch(15, 1, 9),
            },
            Block {
                code: vec![
                    i(1, 16, floor(), &[11]),
                    i(1, 17, binary(1), &[11, 16]),
                    i(1, 18, cmp(40), &[9, 0]),
                ],
                exit: branch(18, 8, 2),
            },
            Block {
                code: vec![],
                exit: Exit::Jump(3),
            },
            Block {
                code: vec![
                    i(3, 19, Op::Phi(vec![2, 6]), &[17, 24]),
                    i(3, 20, Op::Phi(vec![6, 2]), &[37, 9]),
                    i(3, 21, cmp(10), &[11, 6]),
                ],
                exit: branch(21, 4, 7),
            },
            Block {
                code: vec![
                    i(4, 22, binary(2), &[19, 5]),
                    i(4, 23, floor(), &[22]),
                    i(4, 24, binary(1), &[22, 23]),
                    i(4, 25, Op::Cast(3), &[23]),
                    i(4, 26, cmp(32), &[20, 25]),
                ],
                exit: branch(26, 5, 6),
            },
            Block {
                code: early,
                exit: Exit::Jump(9),
            },
            Block {
                code: vec![i(6, 37, binary(0), &[20, 1]), i(6, 38, cmp(40), &[37, 0])],
                exit: branch(38, 7, 3),
            },
            Block {
                code: vec![
                    i(7, 39, Op::Phi(vec![6, 3]), &[24, 19]),
                    i(7, 40, Op::Phi(vec![3, 6]), &[20, 37]),
                ],
                exit: Exit::Jump(8),
            },
            Block {
                code: ordinary,
                exit: Exit::Jump(9),
            },
            Block {
                code: vec![i(9, 56, Op::Phi(vec![5, 0, 8]), &[36, 6, 55])],
                exit: Exit::Return,
            },
        ],
        ..Default::default()
    }
}

fn get(ir: &mut Shader, id: Id) -> &mut Inst {
    ir.blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| i.result == Some(id))
        .unwrap()
}

fn rotated(shared: bool) -> (Shader, Plan) {
    let mut ir = graph();
    let mut plan = verify::check(&ir, None).unwrap();
    assert!(GuardedFloors::derive(&ir, &plan, &mut vec![]).direct(25));
    let options = Passes {
        rotated_exits: true,
        shared_exit_tails: shared,
        branch_regions: shared,
        nested_branches: shared,
        direct_loop_exits: shared,
        carried_exits: shared,
        ..Passes::NONE
    };
    let log = run(&mut ir, None, &mut plan, options).unwrap();
    assert_eq!(log.iter().filter(|e| e.pass == "rotated_exits").count(), 1);
    assert_eq!(log.iter().any(|e| e.pass == "shared_exit_tails"), shared);
    assert_eq!(ir.blocks.len(), if shared { 10 } else { 9 });
    verify::check(&ir, None).unwrap();
    plan.guarded_floors = GuardedFloors::derive(&ir, &plan, &mut vec![]);
    assert!(plan.guarded_floors.direct(25));
    plan.rotated_exits
        .as_ref()
        .unwrap()
        .verify(&ir, &plan)
        .unwrap();
    emit::source(&ir, &plan, "rotated").unwrap();
    (ir, plan)
}

#[test]
fn merge_private_and_shared_exits_preserving_each_edge() {
    for shared in [false, true] {
        let (ir, _) = rotated(shared);
        assert_eq!(ir.blocks[1].exit.targets(), [7, 2]);
        assert_eq!(ir.blocks[3].exit.targets(), [4, 6]);
        assert_eq!(ir.blocks[4].exit.targets(), [6, 5]);
        assert_eq!(ir.blocks[5].exit.targets(), [6, 3]);
        assert_eq!(local(&ir, 1, 22).unwrap().args, [17, 5]);
        assert_eq!(local(&ir, 5, 46).unwrap().args, [24, 5]);
        assert_eq!(local(&ir, 3, 19).unwrap().args, [22, 46]);
        assert_eq!(local(&ir, 4, 24).unwrap().args, [19, 23]);
        assert_eq!(local(&ir, 6, 39).unwrap().args, [46, 19, 19]);
        assert_eq!(local(&ir, 6, 40).unwrap().args, [20, 37, 20]);
        assert_eq!(local(&ir, 7, 41).unwrap().args, [39, 22]);
        assert_eq!(local(&ir, 7, 43).unwrap().args, [42, 3]);
        let code = ir.blocks.iter().flat_map(|b| &b.code);
        assert_eq!(code.clone().filter(|i| product(i).is_some()).count(), 2);
        assert!(!code.clone().any(|i| i.result == Some(27)));
        assert_eq!(code.filter(|i| matches!(i.op, Op::Dx { .. })).count(), 2);
    }
}

#[test]
fn do_not_touch_disabled_ineligible_or_contracting_graphs() {
    for mode in 0..9 {
        let mut ir = graph();
        let mut plan = verify::check(&ir, None).unwrap();
        let mut options = Passes {
            rotated_exits: true,
            ..Passes::NONE
        };
        match mode {
            0 => options.rotated_exits = false,
            1 => ir.disable_optimizations = true,
            2 => options.fuse_products = true,
            8 => options.ordered_products = true,
            3 => plan.memory.masked_sync = Some((0, 0)),
            4 => ir.wave = Default::default(),
            5 => {
                plan.mip_extents.insert(12, 19);
            }
            6 => {
                plan.mip_extents.insert(12, 46);
            }
            _ => {
                plan.mip_extents.insert(12, 27);
            }
        }
        let before = ir.dump();
        let log = run(&mut ir, None, &mut plan, options).unwrap();
        assert!(!log.iter().any(|e| e.pass == "rotated_exits"), "{mode}");
        assert_eq!(ir.dump(), before, "{mode}");
        assert!(plan.rotated_exits.is_none());
    }
}

#[test]
fn reject_semantic_counterexamples_on_verified_inputs() {
    for mode in 0..18 {
        let mut ir = graph();
        match mode {
            0 => get(&mut ir, 18).op = cmp(36), // unsigned
            1 => get(&mut ir, 38).args[0] = 20, // tests previous index
            2 => get(&mut ir, 38).args[1] = 1,
            3 => get(&mut ir, 19).args[0] = 11, // bypass differs
            4 => get(&mut ir, 39).args[0] = 22, // child differs
            5 => get(&mut ir, 40).args[1] = 20,
            6 => get(&mut ir, 46).args[1] = 4,
            7 => get(&mut ir, 22).op = Op::Binary { code: 2, flags: 1 },
            8 => get(&mut ir, 43).args[1] = 2,
            9 => get(&mut ir, 45).args[1] = 1,
            10 => get(&mut ir, 27).args.reverse(),
            11 => get(&mut ir, 24).args[0] = 19, // unscaled escape
            12 => get(&mut ir, 36).op = binary(1), // mismatched projection
            13 => get(&mut ir, 44).op = Op::Binary { code: 0, flags: 1 }, // wrapping required
            14 => ir.values[5].data = Data::Bits(u64::from(f32::INFINITY.to_bits())),
            15 => ir.values[5].data = Data::Zero,
            16 => {
                ir.blocks[1].exit = Exit::Branch {
                    cond: 18,
                    yes: 2,
                    no: 8,
                }
            }
            _ => {
                ir.blocks[6].exit = Exit::Branch {
                    cond: 38,
                    yes: 3,
                    no: 7,
                }
            }
        }
        let mut plan = verify::check(&ir, None).unwrap();
        let log = run(
            &mut ir,
            None,
            &mut plan,
            Passes {
                rotated_exits: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert!(!log.iter().any(|e| e.pass == "rotated_exits"), "{mode}");
        assert_eq!(ir.blocks.len(), 10, "{mode}");
    }
}

#[test]
fn reject_new_side_exit_wave_or_barrier_before_mutation() {
    // Malformed extensions here exercise the recognizer only.
    for mode in 0..6 {
        let mut ir = graph();
        let plan = verify::check(&ir, None).unwrap();
        match mode {
            0 => {
                get(&mut ir, 23).op = Op::Dx {
                    opcode: 80,
                    callee: 7,
                }
            }
            1 => {
                get(&mut ir, 23).op = Op::Dx {
                    opcode: 119,
                    callee: 7,
                }
            }
            2 => {
                get(&mut ir, 23).op = Op::Dx {
                    opcode: 244,
                    callee: 7,
                }
            }
            3 => {
                get(&mut ir, 23).op = Op::Dx {
                    opcode: 60,
                    callee: 7,
                }
            }
            4 => {
                ir.blocks[2].exit = Exit::Branch {
                    cond: 18,
                    yes: 9,
                    no: 3,
                }
            }
            _ => ir.values[17].data = Data::Undef,
        }
        assert!(
            fold(&mut ir, &plan, &mut vec![]).unwrap().is_none(),
            "{mode}"
        );
    }
}

#[test]
fn refuse_stale_representation_tag_and_floor_proofs_at_emission() {
    for mode in 0..10 {
        let (mut ir, mut plan) = rotated(mode % 2 == 0);
        match mode {
            0 => get(&mut ir, 18).op = cmp(36),
            1 => get(&mut ir, 38).args[0] = 20,
            2 => get(&mut ir, 39).args[2] = 46,
            3 => get(&mut ir, 43).args[1] = 2,
            4 => get(&mut ir, 46).args[1] = 4,
            5 => ir.values[5].data = Data::Bits(u64::from(2.0f32.to_bits())),
            6 => plan.memory.masked_sync = Some((0, 0)),
            7 => get(&mut ir, 23).args[0] = 11, // independently guarded, wrong product
            8 => get(&mut ir, 13).op = cmp(11), // unordered lower bound
            _ => get(&mut ir, 24).args[1] = 4,  // residual isn't x - floor(x)
        }
        if mode >= 8 {
            plan.rotated_exits
                .as_ref()
                .unwrap()
                .verify(&ir, &plan)
                .unwrap();
            assert!(!GuardedFloors::derive(&ir, &plan, &mut vec![]).direct(25));
        } else {
            assert!(
                plan.rotated_exits
                    .as_ref()
                    .unwrap()
                    .verify(&ir, &plan)
                    .is_err(),
                "{mode}"
            );
        }
        assert!(emit::source(&ir, &plan, "bad_rotation").is_err(), "{mode}");
    }
}

fn add_group_barrier(ir: &mut Shader, block: usize) {
    let callee = ir.values.len();
    ir.values.push(Value {
        ty: Ty::Other,
        data: Data::Function("dx.op.barrier".into()),
    });
    ir.blocks[block].code.push(Inst {
        loc: Location {
            block,
            instruction: callee,
        },
        result: None,
        op: Op::Dx { opcode: 80, callee },
        args: vec![8],
    });
}

#[test]
fn only_a_prior_postdominating_rendezvous_is_eligible() {
    let mut ir = graph();
    add_group_barrier(&mut ir, 0);
    let mut plan = verify::check(&ir, None).unwrap();
    let options = Passes {
        rotated_exits: true,
        branch_regions: true,
        ..Passes::NONE
    };
    run(&mut ir, None, &mut plan, options).unwrap();
    assert!(plan.rotated_exits.is_some());
    assert!(matches!(
        ir.blocks[0].code.last().unwrap().op,
        Op::Dx { opcode: 80, .. }
    ));
    let source = emit::source(&ir, &plan, "with_sync").unwrap();
    assert!(source.contains("threadgroup_barrier("));

    // Arrival through only one branch, a loop rendezvous, or a second
    // rendezvous invalidate the optimization independently of verification.
    for b in [1, 4, 9] {
        let mut ir = graph();
        let plan = verify::check(&ir, None).unwrap();
        if b == 9 {
            add_group_barrier(&mut ir, 0);
        }
        add_group_barrier(&mut ir, b);
        assert!(fold(&mut ir, &plan, &mut vec![]).unwrap().is_none(), "{b}");
    }
}
