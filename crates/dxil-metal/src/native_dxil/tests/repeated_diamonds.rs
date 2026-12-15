use super::*;
use ir::{Exit, Op, Shader};

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/diamonds.dxil");
pub(super) const PRECISE: &[u8] = include_bytes!("../fixtures/diamonds.precise.dxil");

fn run(ir: &mut Shader, enabled: bool) -> usize {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let mut plan = verify::prepare(ir, Some(&rs)).unwrap();
    let changes = optimize::run(
        ir,
        Some(&rs),
        &mut plan,
        Passes {
            repeated_diamonds: enabled,
            ..Passes::NONE
        },
    )
    .unwrap();
    verify::check(ir, Some(&rs)).unwrap();
    changes
        .iter()
        .filter(|c| c.pass == "repeated_diamonds")
        .count()
}

fn counts(ir: &Shader) -> [usize; 4] {
    let mut n = [0; 4];
    for b in &ir.blocks {
        n[0] += usize::from(matches!(b.exit, Exit::Branch { .. }));
        for i in &b.code {
            match &i.op {
                Op::Binary { code: 4, .. } => n[1] += 1,
                Op::Dx { opcode: 139, .. } => n[2] += 1,
                Op::Dx { opcode: 140, .. } => n[3] += 1,
                _ => {}
            }
        }
    }
    n
}

fn invert(ir: &mut Shader, i: usize) {
    let Exit::Branch { yes, no, .. } = &mut ir.blocks[i].exit else {
        panic!()
    };
    std::mem::swap(yes, no);
}

#[test]
fn share_ordered_values_across_both_outer_orientations() {
    for mask in 0..16 {
        let mut ir = imported(CODE);
        if mask & 1 != 0 {
            invert(&mut ir, 0)
        }
        if mask & 2 != 0 {
            invert(&mut ir, 1);
            invert(&mut ir, 7)
        }
        if mask & 4 != 0 {
            invert(&mut ir, 3);
            invert(&mut ir, 9)
        }
        if mask & 8 != 0 {
            for b in [3, 6, 7, 9, 12] {
                let i = &mut ir.blocks[b].code[0];
                let Op::Phi(edges) = &mut i.op else { panic!() };
                edges.reverse();
                i.args.reverse();
            }
        }
        assert_eq!(counts(&ir), [5, 2, 1, 1]);
        assert_eq!(run(&mut ir, true), 2, "mask {mask}");
        assert_eq!(counts(&ir), [3, 1, 1, 1]);
        assert_eq!(run(&mut ir, true), 0);
    }
}

#[test]
fn keep_optional_extract_behind_the_outer_condition() {
    let mut ir = imported(CODE);
    let load = ir.blocks[0]
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Dx { opcode: 139, .. }))
        .unwrap()
        .result
        .unwrap();
    let Exit::Branch { cond, .. } = ir.blocks[0].exit else {
        panic!()
    };
    let id = ir.values.len();
    for ty in [ir::UINT, ir::FLOAT] {
        ir.values.push(ir::Value {
            ty,
            data: ir::Data::Result,
        });
    }
    ir.blocks[1].code.insert(
        0,
        ir::Inst {
            loc: ir::Location {
                block: 1,
                instruction: 0,
            },
            result: Some(id),
            op: Op::Extract(3),
            args: vec![load],
        },
    );
    // Consume the prefix only after the second optional diamond.
    let tail = &mut ir.blocks[6].code;
    tail.insert(
        tail.len() - 1,
        ir::Inst {
            loc: ir::Location {
                block: 6,
                instruction: tail.len() - 1,
            },
            result: Some(id + 1),
            op: Op::Cast(11),
            args: vec![id],
        },
    );
    tail.last_mut().unwrap().args[1] = id + 1;
    assert_eq!(run(&mut ir, true), 2);
    let guard = ir
        .blocks
        .iter()
        .find_map(|b| match b.exit {
            Exit::Branch { cond: c, yes, .. } if c == cond => Some(yes),
            _ => None,
        })
        .unwrap();
    let code = &ir.blocks[guard].code;
    assert_eq!(code[0].result, Some(id));
    assert!(code.iter().any(|i| i.result == Some(id + 1)));
}

#[test]
fn lift_only_matching_independent_work_from_the_join() {
    for different in [false, true] {
        let mut ir = imported(CODE);
        let args = ir.blocks[4].code[0].args.clone();
        let first = ir.values.len();
        // The mandatory copy scheduled this addition before the divide
        // guard, while the optional copy scheduled it after the merge.
        for block in [6, 9] {
            let id = ir.values.len();
            ir.values.push(ir::Value {
                ty: ir::FLOAT,
                data: ir::Data::Result,
            });
            let mut args = args.clone();
            if different && block == 9 {
                args.reverse();
            }
            ir.blocks[block].code.insert(
                1,
                ir::Inst {
                    loc: ir::Location {
                        block,
                        instruction: 1,
                    },
                    result: Some(id),
                    op: Op::Binary { code: 0, flags: 1 },
                    args,
                },
            );
        }
        assert_eq!(run(&mut ir, true), if different { 1 } else { 2 });
        let retained = |id| {
            ir.blocks
                .iter()
                .flat_map(|b| &b.code)
                .any(|i| i.result == Some(id))
        };
        assert_eq!(retained(first), different);
        assert!(retained(first + 1));
    }
}

#[test]
fn require_identical_paths_inputs_flags_and_merges() {
    for test in 0..8 {
        let mut ir = imported(CODE);
        match test {
            0 => invert(&mut ir, 7),
            1 => ir.blocks[2].code[0].args.reverse(),
            2 => ir.blocks[2].code[0].op = Op::Binary { code: 1, flags: 0 },
            3 => {
                let arg = ir.blocks[0].code.last().unwrap().args[0];
                ir.blocks[1].code[0].args[0] = arg;
            }
            4 => {
                let before = ir.blocks[1].code[0].args[0];
                ir.blocks[9].code[0].args.fill(before);
            }
            5 => {
                // An otherwise matching comparison uses the delayed outer PHI.
                let v = ir.blocks[7].code[0].result.unwrap();
                ir.blocks[7].code[1].args[0] = v;
            }
            6 => {
                // A different denominator should stop only the second rewrite.
                let other = ir.blocks[4].code[0].args[0];
                ir.blocks[4].code[2].args[1] = other;
            }
            _ => invert(&mut ir, 9),
        }
        assert_eq!(run(&mut ir, true), usize::from(test >= 6), "test {test}");
        assert_eq!(counts(&ir)[1], 2);
    }
}

#[test]
fn leave_precise_and_fusion_schedules_alone() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for (code, fuse_products) in [(PRECISE, false), (CODE, true)] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let tr = |repeated_diamonds| {
            translate_with_passes(
                &req,
                Passes {
                    repeated_diamonds,
                    fuse_products,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        assert_eq!(tr(true), tr(false));
    }
    let mut ir = imported(CODE);
    assert_eq!(run(&mut ir, false), 0);
    assert_eq!(counts(&ir), [5, 2, 1, 1]);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn compile_repeated_diamonds_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (code, repeated_diamonds) in [(CODE, false), (CODE, true), (PRECISE, true)] {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            let t = translate_with_passes(
                &req,
                Passes {
                    repeated_diamonds,
                    ..Passes::NONE
                },
            )
            .unwrap();
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
