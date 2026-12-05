use super::*;
use crate::{
    native_dxil::{checked_module, decode, ir::Shader, overwrite::derive, verify},
    DescriptorRange, RootParameter, RootParameterKind, RootSignature, RootSignatureDesc,
    RootSignatureVersion, ShaderStage,
};

#[test]
fn unproved_edges_or_different_graphs_keep_only_independent_coverage() {
    let bytes = include_bytes!("../../../../tests/fixtures/image_witness.cs.dxil");
    let ranges = [(Class::Srv, 2, 0), (Class::Uav, 2, 2), (Class::Cbv, 1, 4)]
        .into_iter()
        .map(|(range_type, num_descriptors, offset)| DescriptorRange {
            range_type,
            register_space: 0,
            base_shader_register: 0,
            num_descriptors,
            flags: 0,
            offset_in_descriptors_from_table_start: offset,
        })
        .collect();
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_0,
        flags: 0,
        parameters: vec![RootParameter {
            visibility: 0,
            kind: RootParameterKind::DescriptorTable(ranges),
        }],
        static_samplers: vec![],
    });
    let (c, profile, _, _, module) = checked_module(bytes, Some(ShaderStage::Compute)).unwrap();
    let proof = |change: fn(&mut Shader)| {
        let mut ir = decode::import(&module, &c, profile).unwrap();
        change(&mut ir);
        let plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
        derive(&ir, &plan).unwrap()
    };
    let base = proof(|_| {});
    assert!(!base.witness().is_empty());
    let reversed = proof(|ir| {
        let Exit::Branch { yes, no, .. } = &mut ir.blocks[0].exit else {
            panic!()
        };
        std::mem::swap(yes, no);
    });
    assert!(!reversed.witness().is_empty());
    assert_ne!(base.witness(), reversed.witness());
    let independent = base.agree(reversed).unwrap();
    assert!(independent.witness().is_empty());
    assert_eq!(
        independent
            .stores()
            .iter()
            .filter(|s| s.unconditional)
            .count(),
        1
    );

    let changes: [fn(&mut Shader); 5] = [
        |ir| {
            let one = (0..ir.values.len())
                .find(|&id| ir.ty(id) == Ok(UINT) && ir.uint(id) == Ok(1))
                .unwrap();
            load(ir).args[1] = one; // nonzero mip
        },
        |ir| {
            let one = (0..ir.values.len())
                .find(|&id| ir.ty(id) == Ok(UINT) && ir.uint(id) == Ok(1))
                .unwrap();
            let i = load(ir);
            i.args[5] = one;
            i.args[6] = i.args[1]; // (1, 0) offset
        },
        |ir| {
            let two = (0..ir.values.len())
                .find(|&id| ir.ty(id) == Ok(FLOAT) && ir.uint(id) == Ok(2f32.to_bits()))
                .unwrap();
            let i = ir
                .blocks
                .iter_mut()
                .flat_map(|b| &mut b.code)
                .find(|i| matches!(i.op, Op::Binary { code: 4, .. }))
                .unwrap();
            i.args[0] = two;
        },
        |ir| {
            let i = ir
                .blocks
                .iter_mut()
                .flat_map(|b| &mut b.code)
                .find(|i| matches!(i.op, Op::Binary { code: 2, .. }))
                .unwrap();
            i.op = Op::Binary { code: 0, flags: 0 }; // arbitrary denominator
        },
        |ir| {
            let i = ir
                .blocks
                .iter_mut()
                .flat_map(|b| &mut b.code)
                .find(|i| matches!(i.op, Op::Compare { .. }))
                .unwrap();
            i.op = Op::Compare {
                predicate: 7,
                flags: 0,
            };
        },
    ];
    for (n, change) in changes.into_iter().enumerate() {
        let p = proof(change);
        assert!(p.witness().is_empty(), "counterexample {n}");
        assert_eq!(p.stores(), independent.stores());
    }
}

fn load(ir: &mut Shader) -> &mut crate::native_dxil::ir::Inst {
    ir.blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 66, .. }))
        .unwrap()
}
