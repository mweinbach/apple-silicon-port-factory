//! Original DXIL through the public translator and, on a Metal host, a real
//! linked render pipeline. All committed inputs come from the adjacent HLSL.
use dxil_metal::{
    native_dxil::{self, Binding},
    *,
};

#[path = "native_dxil_graphics/capture.rs"]
mod capture;

const VS: &[u8] = include_bytes!("fixtures/native_graphics.vs.dxil");
const PS: &[u8] = include_bytes!("fixtures/native_graphics.ps.dxil");

fn root_desc() -> RootSignatureDesc {
    let constants = |visibility| RootParameter {
        kind: RootParameterKind::Constants {
            shader_register: 0,
            register_space: 1,
            num_32bit_values: 4,
        },
        visibility,
    };
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: root_signature::flags::ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        parameters: vec![
            constants(1),
            RootParameter {
                visibility: 5,
                kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                    range_type: DescriptorRangeType::Srv,
                    num_descriptors: 2,
                    base_shader_register: 2,
                    register_space: 1,
                    flags: 0,
                    offset_in_descriptors_from_table_start: 1,
                }]),
            },
            constants(5),
        ],
        static_samplers: vec![
            StaticSampler {
                visibility: 1,
                shader_register: 2,
                register_space: 1,
                ..Default::default()
            },
            StaticSampler {
                visibility: 5,
                shader_register: 2,
                register_space: 1,
                filter: 0,
                mip_lod_bias: 1.0,
                ..Default::default()
            },
        ],
    }
}

#[test]
fn linked_signatures_and_visible_bindings() {
    let root = RootSignature::new_deferred(root_desc());
    let opts = CompileOptions::default();
    let request = |bytes| CompileRequest::new(bytes, Some(&root), &opts);
    let vs = native_dxil::translate(&request(VS)).unwrap();
    let ps = native_dxil::translate(&request(PS)).unwrap();
    assert_eq!(vs.source_entry, "VS");
    assert_eq!(ps.source_entry, "PS");
    assert_eq!(vs.reflection.stage, ShaderStage::Vertex);
    assert_eq!(ps.reflection.stage, ShaderStage::Fragment);
    assert_eq!(vs.reflection.function_name, "port_vertex");
    assert_eq!(ps.reflection.function_name, "port_fragment");
    assert_eq!(
        vs.reflection.info,
        StageInfo::Vertex {
            instance_id_index: -1,
            vertex_id_index: -1,
            vertex_output_size_in_bytes: 48,
            needs_draw_params: false,
            inputs: ["POSITION0", "DATA3", "TAG0"]
                .iter()
                .enumerate()
                .map(|(i, name)| VertexAttribute {
                    name: name.to_string(),
                    attribute_index: i as u8
                })
                .collect(),
        }
    );
    assert_eq!(
        ps.reflection.info,
        StageInfo::Fragment {
            num_render_targets: 3,
            rt_index_int: 2,
            discards: true
        }
    );
    for (t, bytes) in [(&vs, VS), (&ps, PS)] {
        assert!(t.reflection.json.is_empty());
        assert!(
            !t.reflection.needs_function_constants && t.reflection.function_constants.is_empty()
        );
        assert!(t.access.iter().all(|a| a.read && !a.write));
        assert!(t.msl.contains("[[buffer(2)]]"));
        assert!(t.msl.contains("user(pf_texcoord_1)"));
        assert!(t.msl.contains("user(pf_draw_0)"));
        let native = translate_native(
            &request(bytes)
                .stage(t.reflection.stage)
                .entry_point(&t.source_entry),
        )
        .unwrap();
        assert_eq!(native.producer, ShaderProducer::NativeDxil);
        assert_eq!(native.msl, t.msl);
        assert_eq!(native.reflection, t.reflection);
    }
    assert_eq!(
        vs.access[0].binding,
        Binding::Constants {
            offset: root.layout().parameters[0].offset,
            words: 4
        }
    );
    assert_eq!(
        ps.access[0].binding,
        Binding::Table {
            offset: root.layout().parameters[1].offset,
            index: 2
        }
    );
    assert!(ps.access[0].sampled && !ps.access[0].texel_load);
    assert_eq!(
        ps.access[1].binding,
        Binding::Constants {
            offset: root.layout().parameters[2].offset,
            words: 4
        }
    );
    assert_eq!(
        ps.access[2].binding,
        Binding::StaticSampler {
            offset: root.layout().static_samplers.unwrap().offset,
            index: 1
        }
    );
    assert!(vs.msl.contains("[[attribute(11)]]") && vs.msl.contains("[[attribute(13)]]"));
    assert!(ps
        .msl
        .contains("user(pf_texcoord_1), center_no_perspective"));
    assert!(ps.msl.contains("user(pf_texcoord_3), center_perspective"));
    assert!(ps.msl.contains("user(pf_draw_0), flat"));
}

#[test]
fn old_validator_and_no_input_layout() {
    let bytes = include_bytes!("fixtures/entry_v2.vs.dxil");
    let opts = CompileOptions {
        metal_function_name: Some("renamed".into()),
        ..Default::default()
    };
    let t = native_dxil::translate(&CompileRequest::new(bytes, None, &opts)).unwrap();
    assert_eq!(t.source_entry, "mainVS");
    assert_eq!(t.reflection.function_name, "renamed");
    assert!(
        matches!(t.reflection.info, StageInfo::Vertex { ref inputs, needs_draw_params: false, .. } if inputs.is_empty())
    );
    assert!(!t.msl.contains("stage_in"));
    assert!(t.msl.contains("[[vertex_id]]") && t.msl.contains("[[base_vertex]]"));
}

#[test]
fn reject_ambiguous_or_denied_roots_and_unrepresentable_state() {
    let opts = CompileOptions::default();
    for bad in 0..4 {
        let mut desc = root_desc();
        match bad {
            0 => desc.parameters[0].visibility = 0,
            1 => desc.flags |= 0x20, // DENY_PIXEL_SHADER_ROOT_ACCESS
            2 => desc.static_samplers[1].visibility = 1,
            _ => desc.parameters[1].visibility = 1,
        }
        let root = RootSignature::new_deferred(desc);
        let err = native_dxil::translate(&CompileRequest::new(PS, Some(&root), &opts)).unwrap_err();
        assert!(!err.is_unsupported(), "{err}");
    }
    let root = RootSignature::new_deferred(root_desc());
    for opts in [
        CompileOptions {
            sample_mask: Some(3),
            ..Default::default()
        },
        CompileOptions {
            geometry_tessellation_emulation: true,
            ..Default::default()
        },
        CompileOptions {
            dual_source_blending: Tristate::ForceEnabled,
            ..Default::default()
        },
        CompileOptions {
            stage_in_mode: StageInMode::SeparateFunction,
            ..Default::default()
        },
        CompileOptions {
            int_rt_mask: 1,
            ..Default::default()
        },
    ] {
        assert!(
            native_dxil::translate(&CompileRequest::new(PS, Some(&root), &opts))
                .unwrap_err()
                .is_unsupported()
        );
    }
    assert!(!native_dxil::translate(
        &CompileRequest::new(PS, Some(&root), &opts).stage(ShaderStage::Vertex)
    )
    .unwrap_err()
    .is_unsupported());
}

#[test]
fn reject_signature_disagreement_and_duplicate_chunks() {
    let opts = CompileOptions::default();
    let root = RootSignature::new_deferred(root_desc());
    let c = dxbc::Container::parse(VS).unwrap();
    let mut parts: Vec<_> = c.parts.iter().map(|p| (p.fourcc, p.data)).collect();
    let mut signature = c.part(*b"ISG1").unwrap().to_owned();
    signature[8 + 24] = 3; // POSITION mask contradicts float4.
    for duplicate in [false, true] {
        if !duplicate {
            parts.iter_mut().find(|p| p.0 == *b"ISG1").unwrap().1 = &signature;
        } else {
            parts.push((*b"ISG1", &signature));
        }
        let bytes = dxbc::build_container(&parts);
        let err =
            native_dxil::translate(&CompileRequest::new(&bytes, Some(&root), &opts)).unwrap_err();
        assert!(!err.is_unsupported(), "{err}");
    }
}
