use super::*;
use crate::native_dxil::{decode, stream};
use crate::{bitcode, dxbc};

fn inst(block: usize, result: usize, op: Op, args: &[Id]) -> Inst {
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

fn add() -> Op {
    Op::Binary { code: 0, flags: 0 }
}

// Two unrelated arms produce the same two scalar expressions. They share
// one boundary value on the right only. The third, bypassing edge must
// survive independently of the order of the incoming PHI arguments.
fn graph() -> Shader {
    let c = dxbc::Container::parse(include_bytes!("../../fixtures/control.dxil")).unwrap();
    let b = bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    let profile = decode::import(&stream::module(b).unwrap(), &c, c.program().unwrap()).unwrap();
    let branch = |cond, yes, no| Exit::Branch { cond, yes, no };
    let cmp = |b, result, predicate| {
        inst(
            b,
            result,
            Op::Compare {
                predicate,
                flags: 0,
            },
            &[0, 1],
        )
    };
    let shift = || Op::Binary { code: 8, flags: 0 };
    let mask = || Op::Binary { code: 10, flags: 0 };
    let arm = |b, first, low, high| Block {
        code: vec![
            inst(b, first, shift(), &[low, 1]),
            inst(b, first + 1, mask(), &[first, 2]),
            inst(b, first + 2, Op::Cast(5), &[first + 1]),
            inst(b, first + 3, add(), &[first + 2, 3]),
            inst(b, first + 4, shift(), &[high, 1]),
            inst(b, first + 5, mask(), &[first + 4, 2]),
            inst(b, first + 6, Op::Cast(5), &[first + 5]),
            inst(b, first + 7, add(), &[first + 6, 3]),
        ],
        exit: Exit::Jump(4),
    };
    Shader {
        wave: profile.wave,
        threads: profile.threads,
        values: (0..29)
            .map(|n| Value {
                ty: match n {
                    4 | 5 => BOOL,
                    3 | 11 | 12 | 15 | 16 | 19 | 20 | 23..=26 => FLOAT,
                    _ => UINT,
                },
                data: match n {
                    0 => Data::Zero,
                    1 => Data::Bits(1),
                    2 => Data::Bits(15),
                    3 => Data::Bits(u64::from(0.5f32.to_bits())),
                    27 => Data::Bits(9),
                    28 => Data::Bits(32),
                    _ => Data::Result,
                },
            })
            .collect(),
        blocks: vec![
            Block {
                code: vec![
                    cmp(0, 4, 33),
                    inst(0, 6, add(), &[1, 1]),
                    inst(0, 7, add(), &[2, 1]),
                    inst(0, 8, add(), &[2, 2]),
                ],
                exit: branch(4, 1, 4),
            },
            Block {
                code: vec![cmp(1, 5, 32)],
                exit: branch(5, 2, 3),
            },
            arm(2, 9, 6, 7),
            arm(3, 17, 8, 8),
            Block {
                code: vec![
                    inst(4, 25, Op::Phi(vec![3, 0, 2]), &[20, 3, 12]),
                    inst(4, 26, Op::Phi(vec![0, 2, 3]), &[3, 16, 24]),
                ],
                exit: Exit::Return,
            },
        ],
        ..Default::default()
    }
}

fn passes() -> Passes {
    Passes {
        shared_exit_tails: true,
        ..Passes::NONE
    }
}

#[test]
fn factor_only_the_two_matching_trees_and_reverify_the_third_edge() {
    let mut ir = graph();
    let mut plan = verify::check(&ir, None).unwrap();
    let edits = run(&mut ir, None, &mut plan, passes()).unwrap();
    assert_eq!(
        edits
            .iter()
            .filter(|v| v.pass == "shared_exit_tails")
            .count(),
        1
    );
    assert_eq!(ir.blocks.len(), 6);
    for arm in [2, 3] {
        assert!(ir.blocks[arm].code.is_empty());
        assert_eq!(ir.blocks[arm].exit.targets(), [5]);
    }
    let code = &ir.blocks[5].code;
    assert_eq!(code.len(), 10);
    assert!(matches!(&code[0].op,Op::Phi(p)if p==&[2,3]));
    assert_eq!(code[0].args, [6, 8]);
    assert_eq!(code[1].args, [7, 8]);
    assert_eq!(code[2].args, [29, 1]);
    assert_eq!(code[6].args, [30, 1]);
    assert_eq!(ir.blocks[5].exit.targets(), [4]);
    let join = &ir.blocks[4].code;
    assert!(matches!(&join[0].op,Op::Phi(p)if p==&[0,5]));
    assert!(matches!(&join[1].op,Op::Phi(p)if p==&[0,5]));
    assert_eq!(join[0].args, [3, 12]);
    assert_eq!(join[1].args, [3, 16]);
    verify::check(&ir, None).unwrap();
}

#[test]
fn disable_flags_masks_and_contraction_leave_the_graph_unchanged() {
    for mode in 0..5 {
        let mut ir = graph();
        let mut plan = verify::check(&ir, None).unwrap();
        let mut options = passes();
        match mode {
            0 => options.shared_exit_tails = false,
            1 => ir.disable_optimizations = true,
            2 => options.fuse_products = true,
            3 => plan.memory.masked_sync = Some((0, 0)),
            _ => ir.wave = Default::default(),
        }
        let edits = run(&mut ir, None, &mut plan, options).unwrap();
        assert!(!edits.iter().any(|e| e.pass == "shared_exit_tails"));
        assert_eq!(ir.blocks.len(), 5);
        assert_eq!(ir.blocks[2].code.len(), 8);
    }
}

#[test]
fn reject_reused_results_wrong_flags_effects_and_unsafe_operands() {
    // These eligibility probes deliberately include IR that would also
    // fail the upstream checker. No fabricated intrinsic is executed.
    for mode in 0..10 {
        let mut ir = graph();
        match mode {
            0 => ir.blocks[2].code[3].op = Op::Binary { code: 0, flags: 1 },
            1 => ir.blocks[2].code[3].op = Op::Binary { code: 1, flags: 0 },
            2 => ir.blocks[3].code[0].args[1] = 28,
            3 => ir.blocks[2].code[0].op = Op::Binary { code: 4, flags: 0 },
            4 => {
                ir.blocks[2].code[6].op = Op::Dx {
                    opcode: 139,
                    callee: 0,
                }
            }
            5 => ir.blocks[2].code[7].args[1] = 12,
            6 => ir.values[3].data = Data::Undef,
            7 => ir.blocks[4].code[1].args[2] = 20,
            8 => ir.blocks[3].code[1].args[1] = 1,
            _ => ir.blocks[3].code[7].args.reverse(),
        }
        let mut original = (0..ir.blocks.len()).collect();
        assert!(
            !fold(&mut ir, &mut original, &mut vec![]).unwrap(),
            "{mode}"
        );
        assert_eq!(ir.blocks.len(), 5);
        assert_eq!(original, [0, 1, 2, 3, 4]);
    }
}

#[test]
fn reject_derivative_wave_or_bypassed_barrier_even_outside_the_arms() {
    for (block, opcode, permitted) in [
        (0, 60, false),
        (4, 111, false),
        (1, 80, false),
        (0, 244, false),
        (0, 80, true),
    ] {
        let mut ir = graph();
        ir.blocks[block].code.push(Inst {
            loc: Location {
                block,
                instruction: 80,
            },
            result: None,
            op: Op::Dx { opcode, callee: 0 },
            args: vec![27],
        });
        let mut original = (0..ir.blocks.len()).collect();
        assert_eq!(
            fold(&mut ir, &mut original, &mut vec![]).unwrap(),
            permitted
        );
    }
}
