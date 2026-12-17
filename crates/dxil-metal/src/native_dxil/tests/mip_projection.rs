use super::*;
use ir::{Inst, Op, Shader};
use mip::{Guard, Level};

const VARIABLE: &[u8] = include_bytes!("../fixtures/mip.dxil");
const LOOP: &[u8] = include_bytes!("../fixtures/mip_loop.dxil");
const FIXED: &[u8] = include_bytes!("../fixtures/mip_fixed.dxil");

fn layout(table_cbv: bool) -> std::sync::Arc<RootSignature> {
    root(vec![
        if table_cbv {
            Param::DescriptorTable(vec![range(Class::Cbv, 1, 1, 0)])
        } else {
            Param::Descriptor(
                RootDescriptorKind::Cbv,
                RootDescriptor {
                    shader_register: 1,
                    register_space: 0,
                    flags: 2,
                },
            )
        },
        Param::DescriptorTable(vec![range(Class::Srv, 2, 1, 1), range(Class::Uav, 1, 1, 3)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 3, 1, 0)]),
    ])
}

#[test]
fn final_operand_controls_the_optional_entry() {
    let opts = CompileOptions::default();
    for (input, table_cbv, level) in [
        (VARIABLE, false, Some(Level::RootCbv { offset: 0, word: 6 })),
        (LOOP, false, Some(Level::RootCbv { offset: 0, word: 6 })),
        (VARIABLE, true, None),
        (FIXED, false, Some(Level::Fixed(1))),
    ] {
        let rs = layout(table_cbv);
        let req = CompileRequest::new(input, Some(&rs), &opts);
        // A variable operand can be zero at execution, and a projected
        // nonzero level can become zero. Neither is a source literal zero.
        let only = Passes {
            direct_zero_lod: true,
            ..Passes::NONE
        };
        assert_eq!(
            translate_with_passes(&req, only).unwrap(),
            translate_unoptimized(&req).unwrap()
        );
        for t in [
            translate(&req).unwrap(),
            translate_unoptimized(&req).unwrap(),
        ] {
            let actual = mip::contract(&t.access)
                .unwrap()
                .map(|(r, g)| (r.binding, g));
            assert_eq!(
                actual,
                level.map(|level| (
                    Binding::Table {
                        offset: 8,
                        index: 1
                    },
                    Guard {
                        level,
                        sampler: Binding::Table {
                            offset: 16,
                            index: 0
                        }
                    }
                ))
            );
            assert_eq!(t.msl.contains("struct PFMips"), level.is_some());
            if level.is_some() {
                assert!(t
                    .msl
                    .lines()
                    .any(|line| line.contains("level(pf_project ? 0.0f : ")
                        && line.contains(" + pf_bias)")));
                assert!(t
                    .msl
                    .lines()
                    .any(|line| line.contains("pf_requested = pf_project ? 0.0f : ")
                        && line.contains(" + pf_bias;")));
                assert!(
                    t.msl.find("if (!valid) return;").unwrap() < t.msl.find(".sample(").unwrap()
                );
                assert_eq!(
                    t.msl.contains("while (pf_level <"),
                    matches!(level, Some(Level::RootCbv { .. }))
                );
            }
        }
    }
}

fn sample(code: &mut [Inst]) -> &mut Inst {
    code.iter_mut()
        .find(|i| matches!(i.op, Op::Dx { opcode: 62, .. }))
        .unwrap()
}

fn guard(ir: &Shader) -> Option<Guard> {
    let mut plan = verify::check(ir, Some(&layout(false))).unwrap();
    mip::derive(ir, &mut plan);
    mip::contract(&plan.access).unwrap().map(|(_, g)| g)
}

#[test]
fn direct_sampling_needs_positive_zero_and_a_nonrepeating_site() {
    let rs = layout(false);
    let passes = Passes {
        direct_zero_lod: true,
        ..Passes::NONE
    };
    for (input, lod, eligible) in [
        (FIXED, 0.0f32, true),
        (FIXED, -0.0, false),
        (FIXED, f32::from_bits(1), false),
        (LOOP, 0.0, false),
    ] {
        let mut ir = imported(input);
        let id = ir.values.len();
        ir.values.push(ir::Value {
            ty: ir::Ty::Scalar(ir::Scalar::F32),
            data: ir::Data::Bits(lod.to_bits().into()),
        });
        let i = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode: 62, .. }))
            .unwrap();
        i.args[9] = id;
        let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        let changes = link_access(&mut ir, Some(&rs), &mut plan, Some(passes)).unwrap();
        assert_eq!(changes.len(), usize::from(eligible));
        assert_eq!(plan.direct_zero_lod.is_some(), eligible);
        if eligible {
            compute_guards(&ir, &mut plan);
            let (msl, _) = emit::source_with_gradients(&ir, &plan, "test", false).unwrap();
            let direct = msl.find("level(0.0f), int2(1, -1)").unwrap();
            assert!(msl.find("pf_project ? pf_mips->views[pf_level]").unwrap() < direct);
            assert!(msl.find("if (!is_null_texture(t.tex))").unwrap() < direct);
        }
    }
}

#[test]
fn varying_computed_or_fractional_operands_keep_full_admission() {
    let mut ir = imported(VARIABLE);
    assert!(guard(&ir).is_some());
    // The array coordinate in this example varies with DispatchThreadID.
    let i = sample(&mut ir.blocks[0].code);
    i.args[9] = i.args[4];
    assert_eq!(guard(&ir), None);

    let mut ir = imported(FIXED);
    let i = sample(&mut ir.blocks[0].code);
    let lod = i.args[9];
    for x in [0.5f32, -1., 16., f32::INFINITY, f32::NAN, f32::from_bits(1)] {
        ir.values[lod].data = ir::Data::Bits(x.to_bits().into());
        assert_eq!(guard(&ir), None);
    }
}

#[test]
fn every_use_must_select_the_same_mip() {
    let mut ir = imported(VARIABLE);
    // A second checked use in another block is still part of the proof.
    let first = sample(&mut ir.blocks[0].code);
    let Op::Dx { opcode, callee } = first.op else {
        unreachable!()
    };
    let first_id = first.result.unwrap();
    let args = first.args.clone();
    let id = ir.values.len();
    ir.values.push(ir::Value {
        ty: ir.values[first_id].ty,
        data: ir::Data::Result,
    });
    ir.blocks[0].exit = ir::Exit::Jump(1);
    ir.blocks.push(ir::Block {
        code: vec![Inst {
            loc: ir::Location {
                block: 1,
                instruction: 0,
            },
            result: Some(id),
            op: Op::Dx { opcode, callee },
            args,
        }],
        exit: ir::Exit::Return,
    });
    assert!(guard(&ir).is_some());
    let other = sample(&mut ir.blocks[1].code);
    other.args[9] = other.args[4];
    assert_eq!(guard(&ir), None);
}

#[test]
fn prior_effects_keep_full_admission() {
    let mut ir = imported(VARIABLE);
    let code = &mut ir.blocks[0].code;
    let constant = sample(code).args[2];
    let store = code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 67, .. }))
        .unwrap();
    let mut write = code.remove(store);
    write.args[4..8].fill(constant);
    let at = code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 62, .. }))
        .unwrap();
    code.insert(at, write);
    for (instruction, i) in code.iter_mut().enumerate() {
        i.loc.instruction = instruction;
    }
    assert_eq!(guard(&ir), None);
}

#[test]
fn a_widened_rendezvous_requires_full_admission() {
    let input = include_bytes!("../fixtures/mip_bypass.dxil");
    let rs = layout(false);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(input, Some(&rs), &opts);
    for t in [
        translate(&req).unwrap(),
        translate_unoptimized(&req).unwrap(),
    ] {
        assert!(t
            .group_refinements
            .iter()
            .any(|r| matches!(r, GroupRefinement::PaddedBarrier { .. })));
        assert!(t.msl.contains("threadgroup_barrier("));
        assert_eq!(mip::contract(&t.access).unwrap(), None);
    }
}

#[test]
fn an_effect_reachable_without_sampling_disqualifies_the_loop() {
    let mut ir = imported(LOOP);
    assert!(guard(&ir).is_some());
    // Add a constant store at the common return. It is after the sample
    // on one path but reachable without any level check on the other.
    let find = |op| {
        ir.blocks
            .iter()
            .flat_map(|b| &b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode, .. } if opcode == op))
            .unwrap()
    };
    let store = find(67);
    let Op::Dx { opcode, callee } = store.op else {
        unreachable!()
    };
    let mut args = store.args.clone();
    args[3] = args[1]; // constant zero slice
    args[4..8].fill(find(62).args[2]); // constant float
    let block = ir
        .blocks
        .iter()
        .position(|b| matches!(b.exit, ir::Exit::Return))
        .unwrap();
    let instruction = ir.blocks[block].code.len();
    ir.blocks[block].code.push(Inst {
        loc: ir::Location { block, instruction },
        result: None,
        op: Op::Dx { opcode, callee },
        args,
    });
    assert_eq!(guard(&ir), None);
}
