use super::*;
use ir::{Exit, Op, Shader};

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/octahedron.dxil");
pub(super) const PRECISE: &[u8] = include_bytes!("../fixtures/octahedron.precise.dxil");

fn run(ir: &mut Shader, enabled: bool) -> usize {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let mut plan = verify::prepare(ir, Some(&rs)).unwrap();
    let changes = optimize::run(
        ir,
        Some(&rs),
        &mut plan,
        Passes {
            octahedral_coordinates: enabled,
            ..Passes::NONE
        },
    )
    .unwrap();
    verify::check(ir, Some(&rs)).unwrap();
    changes
        .iter()
        .filter(|c| c.pass == "octahedral_coordinates")
        .count()
}

#[test]
fn fold_only_checked_signed_minima() {
    assert!(!Passes::NONE.octahedral_coordinates);
    assert_eq!(
        Passes::default().octahedral_coordinates,
        cfg!(feature = "experimental-octahedral-coordinates")
    );
    for order in 0..4 {
        let mut ir = imported(CODE);
        for (j, phi) in ir.blocks[2].code[..2].iter_mut().enumerate() {
            let Op::Phi(edges) = &mut phi.op else {
                panic!()
            };
            if order & (1 << j) != 0 {
                phi.args.reverse();
                edges.reverse();
            }
        }
        assert_eq!(run(&mut ir, true), 1);
        assert_eq!(ir.blocks.len(), 2);
        assert!(matches!(ir.blocks[0].exit, Exit::Jump(1)));
        assert_eq!(
            ir.blocks[0]
                .code
                .iter()
                .filter(|i| matches!(i.op, Op::Dx { opcode: 36, .. }))
                .count(),
            2
        );
        assert!(!ir
            .blocks
            .iter()
            .flat_map(|b| &b.code)
            .any(|i| matches!(i.op, Op::Select | Op::Phi(_))));
        assert_eq!(run(&mut ir, true), 0);
    }

    // Bounds alone do not imply exact subtraction for arbitrary floats.
    let x = f32::from_bits(0x3e800001);
    let y = 0.75f32;
    assert_eq!((1. - x) - y, 0.);
    assert_ne!(x.min(1. - y), x);
    // Contraction can put a legal endpoint outside the admitted interval.
    let scale = f32::from_bits(0x3a000801);
    let split = 4095.0f32 * scale - 1.;
    let fused = 4095.0f32.mul_add(scale, -1.);
    assert_eq!(split, 1.);
    assert!(fused > 1.);
    assert_eq!((-(1. - fused)).to_bits(), 0x34000000);
    assert_eq!((1. - fused).copysign(-1.).to_bits(), 0xb4000000);
}

#[test]
fn reject_unproven_bounds_edges_and_signs() {
    for test in 0..12 {
        let mut ir = imported(CODE);
        assert_eq!(ir.blocks[1].code.len(), 7);
        let and = ir.blocks[0]
            .code
            .iter()
            .position(|i| matches!(i.op, Op::Binary { code: 10, .. }))
            .unwrap();
        let scale = ir.blocks[0].code[and + 2].args[1];
        let mask = ir.blocks[0].code[and].args[1];
        match test {
            0 => ir.values[mask].data = ir::Data::Bits(2048),
            1 => ir.values[scale].data = ir::Data::Bits(0x3a801003),
            2 => ir.values[scale].data = ir::Data::Bits(0x7f800000),
            3 => ir.values[scale].data = ir::Data::Bits(0xba801002),
            4 => ir.blocks[0].code[and + 2].op = Op::Binary { code: 2, flags: 0 },
            5 => ir.blocks[0].code[and].op = Op::Binary { code: 11, flags: 0 },
            6 => ir.blocks[1].code[1].args.swap(1, 2),
            7 => ir.blocks[1].code[4].args.reverse(),
            8 => ir.blocks[1].code[6].args[0] = ir.blocks[1].code[1].result.unwrap(),
            9 => ir.blocks[2].code[1].args[0] = ir.blocks[2].code[0].args[0],
            10 => {
                ir.blocks[0].code.last_mut().unwrap().op = Op::Compare {
                    predicate: 5,
                    flags: 0,
                }
            }
            _ => {
                ir.blocks[2].code[2].op = match ir.blocks[2].code[2].op {
                    Op::Dx { opcode: 36, callee } => Op::Dx { opcode: 35, callee },
                    _ => panic!(),
                }
            }
        }
        assert_eq!(run(&mut ir, true), 0, "variant {test}");
        assert_eq!(ir.blocks.len(), 3);
    }
}

#[test]
fn keep_precise_and_contracted_coordinates_separate() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for (code, fuse_products) in [(PRECISE, false), (CODE, true)] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let tr = |octahedral_coordinates| {
            translate_with_passes(
                &req,
                Passes {
                    octahedral_coordinates,
                    fuse_products,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        assert_eq!(tr(true), tr(false));
    }
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let folded = Passes {
        octahedral_coordinates: true,
        ..Passes::NONE
    };
    let ordered = Passes {
        ordered_products: true,
        ..folded
    };
    assert_eq!(
        translate_with_passes(&req, folded).unwrap(),
        translate_with_passes(&req, ordered).unwrap()
    );
    let mut ir = imported(CODE);
    assert_eq!(run(&mut ir, false), 0);
    assert_eq!(ir.blocks.len(), 3);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and Simulator Metal 4 SDKs"]
fn compile_octahedral_coordinates_for_apple_targets() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (code, octahedral_coordinates) in [(CODE, false), (CODE, true), (PRECISE, true)] {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            let t = translate_with_passes(
                &req,
                Passes {
                    octahedral_coordinates,
                    ..Passes::NONE
                },
            )
            .unwrap();
            assert!(tools.compile(&t.msl).unwrap().starts_with(b"MTLB"));
        }
    }
}
