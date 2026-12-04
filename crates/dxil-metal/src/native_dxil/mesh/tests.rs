use super::super::{decode, ir::*, stream, translate, verify, Error};
use crate::{
    bitcode, dxbc, CompileOptions, CompileRequest, RootSignature, RootSignatureDesc, ShaderStage,
    StageInfo,
};

const DIRECT: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh_direct.ms.dxil");

fn root() -> RootSignatureDesc {
    RootSignatureDesc::from_blob(DIRECT).unwrap()
}

fn imported() -> Shader {
    let c = dxbc::Container::parse(DIRECT).unwrap();
    let bits = bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    decode::import(&stream::module(bits).unwrap(), &c, c.program().unwrap()).unwrap()
}

#[test]
fn import_direct_mesh_with_a_stage_visible_root() {
    let mut desc = root();
    desc.parameters[0].visibility = 7;
    desc.flags |= 0x100; // deny amplification only
    let rs = RootSignature::new_deferred(desc.clone());
    let opts = CompileOptions {
        metal_function_name: Some("custom_mesh".into()),
        ..Default::default()
    };
    let t = translate(&CompileRequest::new(DIRECT, Some(&rs), &opts)).unwrap();
    assert_eq!(t.source_entry, "mainMSDirect");
    assert_eq!(t.reflection.function_name, "custom_mesh");
    assert_eq!(t.reflection.stage, ShaderStage::Mesh);
    assert_eq!(
        t.reflection.info,
        StageInfo::Mesh {
            threadgroup_size: [4, 1, 1],
            max_payload_size_in_bytes: 0,
            max_vertex_output_count: 4,
            max_primitive_output_count: 2,
            primitive_topology: 2,
        }
    );
    assert!(t.msl.contains("[[mesh]] void custom_mesh("));
    assert!(t.msl.contains("[[user(pf_color_0)]]"));
    assert!(t.msl.contains("pf_out.set_index("));
    assert!(t.msl.contains("pf_out.set_vertex("));
    for (flags, visibility) in [(0x200, 7), (0, 6)] {
        desc.flags = flags;
        desc.parameters[0].visibility = visibility;
        let denied = RootSignature::new_deferred(desc.clone());
        assert!(translate(&CompileRequest::new(DIRECT, Some(&denied), &opts)).is_err());
    }
}

#[test]
fn reject_conflicting_original_mesh_metadata() {
    let rs = RootSignature::new_deferred(root());
    for (chunk, relative) in [(*b"PSV0", 40), (*b"PSV0", 16), (*b"OSG1", 8 + 24)] {
        let table = dxbc::Container::parse(DIRECT).unwrap().part(chunk).unwrap();
        let i = table.as_ptr() as usize - DIRECT.as_ptr() as usize + relative;
        let mut bad = DIRECT.to_vec();
        bad[i] ^= 1;
        let err = translate(&CompileRequest::new(
            &bad,
            Some(&rs),
            &CompileOptions::default(),
        ))
        .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err:?}");
        assert!(err.to_string().contains("disagrees"), "{err:?}");
    }
}

#[test]
fn mesh_stores_require_counts_and_checked_operands() {
    let rs = RootSignature::new_deferred(root());
    let reject = |ir: &Shader, expected: &str| match verify::check(ir, Some(&rs)) {
        Err(Error::Invalid(s)) if s.contains(expected) => (),
        Err(e) => panic!("expected {expected}, got {e:?}"),
        Ok(_) => panic!("accepted bad mesh operation: {expected}"),
    };
    let mut ir = imported();
    for b in &mut ir.blocks {
        b.code
            .retain(|i| !matches!(i.op, Op::Dx { opcode: 168, .. }));
    }
    reject(&ir, "must dominate");
    let mut ir = imported();
    let set = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 168, .. }))
        .unwrap();
    ir.values[set.args[0]].data = Data::Bits(5);
    reject(&ir, "exceeds declared range");
    let mut ir = imported();
    let store = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 171, .. }))
        .unwrap();
    store.args.pop();
    reject(&ir, "expected dx.op.storeVertexOutput");
}
