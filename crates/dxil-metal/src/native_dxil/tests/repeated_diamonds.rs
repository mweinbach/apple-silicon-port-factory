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
