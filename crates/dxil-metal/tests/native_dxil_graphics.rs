//! Original DXIL through the public translator and, on a Metal host, a real
//! linked render pipeline. All committed inputs come from the adjacent HLSL.
use dxil_metal::{
    native_dxil::{self, Binding},
    *,
};

#[path = "native_dxil_graphics/capture.rs"]
mod capture;
#[path = "native_dxil_graphics/standalone.rs"]
mod standalone;
#[path = "native_dxil_graphics/standalone_ordered.rs"]
mod standalone_ordered;
#[cfg(all(target_os = "macos", feature = "metal"))]
#[path = "native_dxil_graphics/gpu.rs"]
mod gpu;

const VS: &[u8] = include_bytes!("fixtures/native_graphics.vs.dxil");
const PS: &[u8] = include_bytes!("fixtures/native_graphics.ps.dxil");
const EXTENDED_VS: &[u8] = include_bytes!("fixtures/native_graphics_system.vs.dxil");
const SPARSE_PS: &[u8] = include_bytes!("fixtures/native_graphics_system.ps.dxil");
const NO_COLOR_PS: &[u8] = include_bytes!("fixtures/native_graphics_system.empty.dxil");
const IMAGES: &[u8] = include_bytes!("fixtures/native_graphics_images.ps.dxil");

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
                address_u: 3,
                address_v: 3,
                address_w: 3,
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
    let original = native_dxil::translate_unoptimized(&request(VS)).unwrap();
    assert!(vs
        .optimizations
        .iter()
        .any(|change| change.pass == "narrow_reads"));
    assert_ne!(vs.msl, original.msl);
    assert_eq!(vs.reflection, original.reflection);
    assert_eq!(vs.access, original.access);
    assert_eq!(vs.source_entry, "VS");
    assert_eq!(ps.source_entry, "PS");
    assert!(ps.msl.contains("1.0f / pf_position.w"));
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
fn arrays_draw_offsets_and_sparse_outputs() {
    let opts = CompileOptions::default();
    let stage = |bytes| native_dxil::translate(&CompileRequest::new(bytes, None, &opts)).unwrap();
    let vs = stage(EXTENDED_VS);
    let ps = stage(SPARSE_PS);
    for attr in ["base_vertex", "base_instance"] {
        assert!(vs.msl.contains(&format!("[[{attr}]]")));
    }
    assert!(!vs.msl.contains("[[stage_in]]"));
    for index in [2, 3] {
        let name = format!("user(pf_coord_{index})");
        assert!(vs.msl.contains(&name));
        assert!(ps.msl.contains(&format!("{name}, centroid_perspective")));
    }
    for attr in [
        "user(pf_detail_0), sample_no_perspective",
        "sample_id",
        "sample_mask",
        "primitive_id",
        "depth(less)",
        "color(3)",
    ] {
        assert!(ps.msl.contains(&format!("[[{attr}]]")), "{attr}");
    }
    assert_eq!(
        ps.reflection.info,
        StageInfo::Fragment {
            num_render_targets: 1,
            rt_index_int: 8,
            discards: false,
        }
    );
    let empty = stage(NO_COLOR_PS);
    assert_eq!(
        empty.reflection.info,
        StageInfo::Fragment {
            num_render_targets: 0,
            rt_index_int: 0,
            discards: true,
        }
    );
    assert!(empty.msl.contains("[[early_fragment_tests]]"));
    assert!(empty.msl.contains("[[sample_id]]"));
    assert!(empty.msl.contains("fragment void"));
}

fn linked_sparse_options() -> CompileOptions {
    let mut colors = [None; 8];
    colors[3] = Some(FragmentTarget {
        component: FragmentComponent::Sint,
        mask: 2,
        width: 4,
    });
    CompileOptions {
        int_rt_mask: 8,
        native_fragment: Some(colors.into()),
        ..Default::default()
    }
}

#[test]
fn linked_sparse_exports_keep_depth_coverage_and_exact_signed_lanes() {
    let mut opts = linked_sparse_options();
    let mut colors = opts.native_fragment.unwrap().colors;
    let compile =
        |opts: &CompileOptions| native_dxil::translate(&CompileRequest::new(SPARSE_PS, None, opts));
    let ps = compile(&opts).unwrap();
    assert_eq!(
        ps.reflection.info,
        StageInfo::LinkedFragment {
            outputs: FragmentOutputs {
                colors,
                depth: FragmentDepth::LessEqual,
                coverage: true,
                ..Default::default()
            },
            discards: false,
        }
    );
    let field = ps.msl.lines().find(|l| l.contains("[[color(3)]]")).unwrap();
    assert!(field.contains("int4 "), "{field}");
    assert!(ps.msl.contains("[[depth(less)]]"));
    assert!(ps.msl.contains("[[sample_mask]]"));

    // The same sparse output can be entirely unused. The system outputs stay.
    opts.int_rt_mask = 0;
    opts.native_fragment = Some([None; 8].into());
    let ps = compile(&opts).unwrap();
    assert!(!ps.msl.contains("[[color("));
    assert_eq!(
        ps.reflection.info,
        StageInfo::LinkedFragment {
            outputs: FragmentOutputs {
                colors: [None; 8],
                depth: FragmentDepth::LessEqual,
                coverage: true,
                ..Default::default()
            },
            discards: false,
        }
    );

    opts.int_rt_mask = 8;
    for (component, mask) in [(FragmentComponent::Uint, 1), (FragmentComponent::Sint, 4)] {
        colors[3] = Some(FragmentTarget {
            component,
            mask,
            width: 4,
        });
        opts.native_fragment = Some(colors.into());
        assert!(matches!(
            compile(&opts),
            Err(native_dxil::Error::Unsupported(_))
        ));
    }
    opts.int_rt_mask = 0;
    assert!(matches!(
        compile(&opts),
        Err(native_dxil::Error::Invalid(_))
    ));
    assert!(matches!(
        native_dxil::translate(&CompileRequest::new(EXTENDED_VS, None, &opts)),
        Err(native_dxil::Error::Invalid(_))
    ));
}

#[test]
fn dropping_all_colors_keeps_the_fragment_and_its_discard() {
    let root = RootSignature::new_deferred(root_desc());
    let opts = CompileOptions {
        native_fragment: Some([None; 8].into()),
        ..Default::default()
    };
    let ps = native_dxil::translate(&CompileRequest::new(PS, Some(&root), &opts)).unwrap();
    assert_eq!(
        ps.reflection.info,
        StageInfo::LinkedFragment {
            outputs: FragmentOutputs::default(),
            discards: true,
        }
    );
    assert!(ps.msl.contains("fragment void") && ps.msl.contains("discard_fragment()"));
    assert!(!ps.msl.contains("[[color(") && !ps.msl.contains("pf_out."));
}

#[test]
fn reject_contradictory_sample_frequency() {
    let c = dxbc::Container::parse(NO_COLOR_PS).unwrap();
    let mut psv = c.part(dxbc::FOURCC_PSV0).unwrap().to_owned();
    assert_eq!(psv[5], 1); // SV_SampleIndex remains declared even without a load.
    psv[5] = 0;
    let parts: Vec<_> = c
        .parts
        .iter()
        .map(|p| {
            (
                p.fourcc,
                if p.fourcc == dxbc::FOURCC_PSV0 {
                    psv.as_slice()
                } else {
                    p.data
                },
            )
        })
        .collect();
    let bytes = dxbc::build_container(&parts);
    let opts = CompileOptions::default();
    let err = native_dxil::translate(&CompileRequest::new(&bytes, None, &opts)).unwrap_err();
    assert!(
        !err.is_unsupported() && err.to_string().contains("sample frequency"),
        "{err}"
    );
}

#[test]
fn implicit_sampling_uses_the_shared_view_contract() {
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(IMAGES).unwrap());
    let opts = CompileOptions::default();
    let t = native_dxil::translate(&CompileRequest::new(IMAGES, Some(&root), &opts)).unwrap();
    assert_eq!(t.access.len(), 5);
    assert!(t.access.iter().all(|r| r.read && !r.write && !r.texel_load));
    assert_eq!(t.access.iter().filter(|r| r.sampled).count(), 4);
    for ty in [
        "texture2d_array",
        "texture3d",
        "texturecube",
        "texturecube_array",
    ] {
        assert!(
            t.msl.contains(&format!("{ty}<float, access::sample>")),
            "{ty}"
        );
    }
    assert!(t.msl.contains("int3(1, 0, -1)"));
    assert!(t.access.iter().any(|r| r.instruction_clamp == Some(true)));
    assert!(t.msl.contains("pf_empty") && t.msl.contains("calculate_unclamped_lod"));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the macOS, iOS and iOS Simulator Metal 4 toolchains"]
fn offline_graphics_targets() {
    use spirv_metal::{MetalTarget, MetalToolchain};
    let opts = CompileOptions::default();
    let linked = linked_sparse_options();
    let no_colors = CompileOptions { native_fragment: Some([None; 8].into()), ..Default::default() };
    let root = RootSignature::new_deferred(root_desc());
    let images = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(IMAGES).unwrap());
    let stages = [
        (VS, &root, &opts),
        (PS, &root, &opts),
        (EXTENDED_VS, &root, &opts),
        (SPARSE_PS, &root, &opts),
        (NO_COLOR_PS, &root, &opts),
        (IMAGES, &images, &opts),
        (SPARSE_PS, &root, &linked),
        (PS, &root, &no_colors),
    ];
    for target in [
        MetalTarget::macos(26, 0),
        MetalTarget::ios(26, 0),
        MetalTarget::ios_simulator(26, 0),
    ] {
        let tools = MetalToolchain::discover(target).unwrap();
        for (bytes, root, options) in stages {
            let t = native_dxil::translate(&CompileRequest::new(bytes, Some(root), options)).unwrap();
            let lib = tools
                .compile(&t.msl)
                .unwrap_or_else(|err| panic!("{target:?} {} {err}", t.source_entry));
            assert!(lib.starts_with(b"MTLB"));
        }
        eprintln!(
            "compiled {} graphics entries for {:?}",
            stages.len(),
            target.platform
        );
    }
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
    // Static sample_mask is supported on fragment shaders (emits `[[sample_mask]]`)
    // and rejected on vertex shaders.
    let masked_ps = CompileOptions {
        sample_mask: Some(3),
        ..Default::default()
    };
    let ps_t = native_dxil::translate(&CompileRequest::new(PS, Some(&root), &masked_ps))
        .expect("static sample_mask should translate on PS");
    assert!(
        ps_t.msl.contains("[[sample_mask]]") && ps_t.msl.contains("3u"),
        "expected static sample_mask emission in PS MSL"
    );
    assert!(
        native_dxil::translate(&CompileRequest::new(VS, Some(&root), &masked_ps))
            .unwrap_err()
            .is_unsupported()
    );
    for opts in [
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
            compatibility_flags: compat::FORCE_TEXTURE_ARRAY,
            ..Default::default()
        },
    ] {
        assert!(
            native_dxil::translate(&CompileRequest::new(PS, Some(&root), &opts))
                .unwrap_err()
                .is_unsupported(),
            "expected unsupported for {opts:?}"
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

#[test]
fn raster_position_inf_to_nan_is_unconditional_and_flag_accepted() {
    let root = RootSignature::new_deferred(root_desc());
    let plain_opts = CompileOptions::default();
    let flagged_opts = CompileOptions {
        compatibility_flags: compat::VERTEX_POSITION_INF_TO_NAN,
        ..Default::default()
    };
    for profile in [native_dxil::Profile::Strict, native_dxil::Profile::Compat] {
        let plain = native_dxil::translate_with_profile(
            &CompileRequest::new(VS, Some(&root), &plain_opts),
            profile,
            false,
        )
        .unwrap();
        let flagged = native_dxil::translate_with_profile(
            &CompileRequest::new(VS, Some(&root), &flagged_opts),
            profile,
            false,
        )
        .unwrap();
        assert_eq!(plain.msl, flagged.msl);
        assert!(plain.msl.contains("pf_pos_f32x4(pf_out."), "{}", plain.msl);
        assert!(plain.msl.contains("return pf_out;"));
        assert!(plain.msl.contains("0x7f800000u") && plain.msl.contains("0x7fc00000u"));
        let ps = native_dxil::translate_with_profile(
            &CompileRequest::new(PS, Some(&root), &flagged_opts),
            profile,
            false,
        )
        .unwrap();
        let ps_main = ps.msl.split("pf_fragment_main(").nth(1).unwrap();
        assert!(!ps_main.contains("pf_pos_f32x4("), "{ps_main}");
    }
    // Emulated VS->GS stage-0 vertex output stays raw (GS rasterizer sanitizes instead).
    let gs_vs_opts = CompileOptions {
        geometry_tessellation_emulation: true,
        stage_in_mode: StageInMode::SeparateFunction,
        input_topology: Some(InputTopology::Triangle),
        metal_function_name: Some(native_dxil::geometry::OBJECT_ENTRY.into()),
        ..Default::default()
    };
    let gs_vs = native_dxil::translate(&CompileRequest::new(VS, Some(&root), &gs_vs_opts)).unwrap();
    let gs_vs_body = gs_vs.msl.split("pf_run_vertex(").nth(1).unwrap();
    assert!(!gs_vs_body.contains("pf_pos_f32x4("), "{gs_vs_body}");
}
