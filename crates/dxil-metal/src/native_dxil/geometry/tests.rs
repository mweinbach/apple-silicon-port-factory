use super::*;
use crate::{
    dxbc,
    native_dxil::{decode, stream as bitstream, translate, verify},
    CompileOptions, RootParameter, RootParameterKind, RootSignature, RootSignatureDesc,
    RootSignatureVersion, StageInfo,
};

const VS: &[u8] = include_bytes!("../../../tests/fixtures/geometry/VS.dxil");
const GS: &[u8] = include_bytes!("../../../tests/fixtures/geometry/Triangles.dxil");
const MULTIPLE: &[u8] = include_bytes!("../../../tests/fixtures/geometry/Multiple.dxil");

fn root(visibility: u32) -> std::sync::Arc<RootSignature> {
    RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![RootParameter {
            visibility,
            kind: RootParameterKind::Constants {
                shader_register: 1,
                register_space: 0,
                num_32bit_values: 1,
            },
        }],
        static_samplers: vec![],
        flags: 1,
    })
}

fn imported() -> Shader {
    let c = dxbc::Container::parse(GS).unwrap();
    let bc = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    decode::import(&bitstream::module(bc).unwrap(), &c, c.program().unwrap()).unwrap()
}

#[test]
fn output_vertex_budget_includes_every_instance() {
    State::parse_fields(1, 32, 1, 1, 32).unwrap();
    let e = State::parse_fields(1, 33, 1, 1, 32).unwrap_err();
    assert!(!e.is_unsupported() && e.to_string().contains("1024"));
}

#[test]
fn direct_heaps_require_root_flags_and_an_entry_that_forwards_them() {
    use crate::root_signature::flags;
    let vs = include_bytes!("../../../tests/fixtures/geometry/HeapValues.dxil");
    let gs = include_bytes!("../../../tests/fixtures/geometry/HeapAdjacent.dxil");
    let write = include_bytes!("../../../tests/fixtures/geometry/HeapWrite.dxil");
    let signature = |flags| {
        RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![],
            static_samplers: vec![],
            flags,
        })
    };
    let resource = flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED;
    let both = signature(resource | flags::SAMPLER_HEAP_DIRECTLY_INDEXED);
    let object = CompileOptions {
        geometry_tessellation_emulation: true,
        metal_function_name: Some(OBJECT_ENTRY.into()),
        ..Default::default()
    };
    let mesh = CompileOptions::default();
    let v = CompileRequest::new(vs, Some(&both), &object);
    let g = CompileRequest::new(gs, Some(&both), &mesh);
    let vmsl = translate(&v).unwrap().msl;
    assert!(vmsl.contains("pf_resources [[buffer(0)]]"));
    assert!(!vmsl.contains("pf_samplers [[buffer(1)]]"));
    let gmsl = translate(&g).unwrap().msl;
    assert!(gmsl.contains("pf_resources [[buffer(0)]]"));
    assert!(gmsl.contains("pf_samplers [[buffer(1)]]"));
    for e in [
        vertex_helper(&v).unwrap_err(),
        geometry_helper(&g).unwrap_err(),
    ] {
        assert!(
            e.is_unsupported() && e.to_string().contains("direct heaps"),
            "{e}"
        );
    }
    assert!(translate(&CompileRequest::new(vs, Some(&signature(0)), &object)).is_err());
    assert!(translate(&CompileRequest::new(gs, Some(&signature(resource)), &mesh)).is_err());
    let e = translate(&CompileRequest::new(write, Some(&both), &object)).unwrap_err();
    assert!(e.is_unsupported() && e.to_string().contains("UAV"), "{e}");
}

#[test]
fn original_stages_and_helper_contracts() {
    let root = root(4);
    let opts = CompileOptions::default();
    let vs = CompileRequest::new(VS, Some(&root), &opts);
    let gs = CompileRequest::new(GS, Some(&root), &opts);
    let vertex = vertex_helper(&vs).unwrap();
    assert_eq!(vertex.reflection.function_name, "pf_run_vertex");
    assert!(!vertex.msl.contains("[[object,"));
    assert!(matches!(
        vertex.reflection.info,
        StageInfo::Vertex {
            vertex_output_size_in_bytes: 512,
            needs_draw_params: true,
            ..
        }
    ));
    let helper = geometry_helper(&gs).unwrap();
    assert_eq!(helper.reflection.function_name, "pf_run_geometry");
    assert!(helper.access[0].read && !helper.access[0].write);
    assert!(matches!(
        helper.reflection.info,
        StageInfo::Geometry {
            input_primitive: 3,
            instance_count: 2,
            max_payload_size_in_bytes: PAYLOAD_BYTES,
            ..
        }
    ));
    assert!(helper.reflection.json.is_empty() && !helper.reflection.needs_function_constants);
    let object = CompileOptions {
        geometry_tessellation_emulation: true,
        metal_function_name: Some(OBJECT_ENTRY.into()),
        ..Default::default()
    };
    assert!(translate(&CompileRequest {
        options: &object,
        ..vs
    })
    .unwrap()
    .msl
    .contains("[[object,"));
    let mesh = translate(&gs).unwrap();
    assert!(mesh.msl.contains("[[mesh,"));
    assert!(mesh.msl.contains("user(pf_data_0)"));
    assert!(mesh.msl.contains("pf_stream.strip = 0u;"));
    assert!(mesh.msl.contains("pf_input[min("));
    assert!(vertex_helper(&gs).is_err());
    assert!(geometry_helper(&vs).is_err());
}

#[test]
fn reject_wrong_visibility_multiple_streams_and_contradictory_psv() {
    let opts = CompileOptions::default();
    let wrong = root(1);
    let e = translate(&CompileRequest::new(GS, Some(&wrong), &opts)).unwrap_err();
    assert!(e.to_string().contains("visible bindings"), "{e}");
    let e = translate(&CompileRequest::new(MULTIPLE, None, &opts)).unwrap_err();
    assert!(
        e.is_unsupported() && e.to_string().contains("stream"),
        "{e}"
    );
    let c = dxbc::Container::parse(GS).unwrap();
    for at in [4, 8, 12, 16, 30] {
        let mut psv = c.part(dxbc::FOURCC_PSV0).unwrap().to_vec();
        psv[at] ^= 1;
        let parts: Vec<_> = c
            .parts
            .iter()
            .map(|p| {
                (
                    p.fourcc,
                    if p.fourcc == dxbc::FOURCC_PSV0 {
                        &psv[..]
                    } else {
                        p.data
                    },
                )
            })
            .collect();
        let bad = dxbc::build_container(&parts);
        let e = translate(&CompileRequest::new(&bad, None, &opts)).unwrap_err();
        assert!(
            !e.is_unsupported() && e.to_string().contains("PSV0 disagrees"),
            "{e}"
        );
    }
}

#[test]
fn emit_invalidates_every_output_and_checks_vertex_axis_and_intrinsic_type() {
    let root = root(4);
    let check = |ir: &Shader| verify::check(ir, Some(&root)).err().unwrap().to_string();
    let mut ir = imported();
    let block = ir
        .blocks
        .iter_mut()
        .find(|b| {
            b.code
                .iter()
                .any(|i| matches!(i.op, Op::Dx { opcode: 97, .. }))
        })
        .unwrap();
    let emit = block
        .code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 97, .. }))
        .unwrap();
    let store = block
        .code
        .iter()
        .take(emit)
        .rposition(|i| matches!(i.op, Op::Dx { opcode: 5, .. }))
        .unwrap();
    block.code.remove(store);
    assert!(check(&ir).contains("emit incomplete"));

    let mut ir = imported();
    let bad = ir.values.len();
    ir.values.push(Value {
        ty: UINT,
        data: Data::Bits(3),
    });
    let load = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 4, .. }))
        .unwrap();
    load.args[3] = bad;
    assert!(check(&ir).contains("vertex axis outside"));

    let mut ir = imported();
    for i in ir.blocks.iter_mut().flat_map(|b| &mut b.code) {
        if let Op::Dx {
            opcode: 100,
            callee,
        } = i.op
        {
            i.op = Op::Dx {
                opcode: 108,
                callee,
            };
        }
    }
    assert!(check(&ir).contains("expected dx.op.primitiveID"));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Xcode Metal toolchain"]
fn compose_vertex_and_geometry_helpers_for_an_independent_mesh_entry() {
    use crate::spirv_metal::{MetalTarget, MetalToolchain};
    let root = root(4);
    let opts = CompileOptions::default();
    let vs = vertex_helper(&CompileRequest::new(VS, Some(&root), &opts)).unwrap();
    let gs = geometry_helper(&CompileRequest::new(GS, Some(&root), &opts)).unwrap();
    let source = format!(
        "{}{}{}",
        vs.msl,
        gs.msl,
        r#"
[[mesh, max_total_threads_per_threadgroup(1)]]
void composed(constant uint* root [[buffer(2)]], constant PFVertexInputs& ia [[buffer(6)]],
              PFGeometryMesh output) {
    PFRegisters v[3];
    for (uint i=0; i<3; ++i) v[i] = pf_run_vertex(root, ia, i, 0u, 0u, 0u);
    pf_run_geometry(root, &v[0], 0u, 0u, output);
}
"#
    );
    let tools = MetalToolchain::discover(MetalTarget::macos(27, 0)).unwrap();
    tools.compile(&source).unwrap();
}
