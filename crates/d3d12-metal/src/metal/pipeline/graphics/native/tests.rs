use super::*;
use crate::state::BlendDesc;
use dxil_metal::{
    FragmentComponent, FragmentDepth, FragmentOutputs, FragmentTarget, ShaderReflection,
    VertexAttribute,
};

fn element(name: &str, index: u32, format: u32, slot: u32) -> InputElement {
    InputElement {
        semantic_name: name.into(),
        semantic_index: index,
        format,
        input_slot: slot,
        aligned_byte_offset: u32::MAX,
        input_slot_class: 0,
        instance_data_step_rate: 0,
    }
}

fn desc() -> GraphicsDesc<'static> {
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    GraphicsDesc {
        vs: include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/linked.vs.dxil")),
        ps: Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/linked.ps.dxil"
        ))),
        blend,
        sample_mask: u32::MAX,
        raster: Default::default(),
        depth_stencil: Default::default(),
        input_layout: vec![
            element("position", 0, 16, 2),
            element("Color", 1, 28, 2),
            element("TEXCOORD", 2, 16, 5),
        ],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![2],
        dsv_format: 0,
        sample_count: 1,
    }
}

#[test]
fn append_tracks_each_slot_and_the_next_formats_alignment() {
    let mut layout = [
        element("A", 0, 61, 0), // R8_UNORM
        element("B", 0, 61, 1),
        element("A", 1, 61, 0),
        element("C", 0, 56, 1), // R16_UNORM
        element("D", 0, 16, 0),
    ];
    let mut limits = Limits::default();
    resolve_layout(&mut layout, &mut limits).unwrap();
    limits.finish(()).unwrap();
    assert_eq!(layout.map(|e| e.aligned_byte_offset), [0, 0, 1, 2, 4]);
}

#[test]
fn dxbc_float2_can_supply_xyz_without_widening_the_fetch() {
    use ShaderProducer::{NativeDxbc, NativeDxil};
    let check = |producer, format, component_type, mask| {
        let vs = Stage {
            bytes: &[],
            producer,
            raster_ordered: false,
            inputs: vec![Param {
                semantic_name: "Position",
                semantic_index: 0,
                system_value_type: 0,
                component_type,
                register: 0,
                mask,
                read_write_mask: mask,
                stream: 0,
                min_precision: 0,
            }],
            outputs: vec![],
        };
        let mut limits = Limits::default();
        let attrs = vertex_inputs(&[element("POSITION", 0, format, 0)], &vs, &mut limits).unwrap();
        limits.finish(attrs[0].1.format)
    };
    assert_eq!(check(NativeDxbc, 16, FLOAT, 7).unwrap(), 16);
    for producer in [NativeDxbc, NativeDxil] {
        assert_eq!(check(producer, 16, FLOAT, 15).unwrap(), 16);
        assert_eq!(check(producer, 6, FLOAT, 15).unwrap(), 6);
    }
    for result in [
        check(NativeDxil, 16, FLOAT, 7),
        check(NativeDxbc, 16, UINT, 7),
        check(NativeDxbc, 17, UINT, 7),   // R32G32_UINT
        check(NativeDxbc, 18, SINT, 7),   // R32G32_SINT
        check(NativeDxbc, 49, FLOAT, 7),  // R8G8_UNORM
        check(NativeDxbc, 51, FLOAT, 7),  // R8G8_SNORM
        check(NativeDxbc, 34, FLOAT, 7),  // R16G16_FLOAT
        check(NativeDxbc, 16, FLOAT, 11), // xyw
    ] {
        assert!(matches!(result, Err(NativeGraphicsError::Unsupported(_))));
    }
}

#[test]
fn layout_and_state_declines_are_distinct_from_invalid_recipes() {
    let valid = desc();
    preflight_native_graphics(&valid).unwrap();
    let mut masked = desc();
    masked.sample_mask = 0;
    preflight_native_graphics(&masked).unwrap();
    let check = |mutate: fn(&mut GraphicsDesc<'static>)| {
        let mut d = desc();
        mutate(&mut d);
        preflight_native_graphics(&d).unwrap_err()
    };
    for e in [
        check(|d| d.input_layout[0].input_slot = 24),
        check(|d| d.input_layout[0].format = 17), // integer data for a float input
        check(|d| d.blend.AlphaToCoverageEnable = 1),
        check(|d| {
            d.blend.RenderTarget[0].LogicOpEnable = 1;
            d.blend.RenderTarget[0].LogicOp = 6;
        }),
        check(|d| d.topology_type = 1),
    ] {
        assert!(matches!(dxil_metal::Error::from(e), dxil_metal::Error::Unsupported(_)));
    }
    for e in [
        check(|d| d.input_layout[0].input_slot = 32),
        check(|d| d.input_layout[0].aligned_byte_offset = 2044),
        check(|d| d.input_layout[0].aligned_byte_offset = 2),
        check(|d| d.input_layout[0].instance_data_step_rate = 1),
        check(|d| d.input_layout[1].input_slot_class = 1),
        check(|d| d.input_layout[0].semantic_index = 10),
        check(|d| d.input_layout.push(d.input_layout[0].clone())),
        check(|d| d.rtv_formats[0] = 4),
        check(|d| d.rtv_formats[0] = 57), // R16_UINT cannot preserve a float32 word
        check(|d| d.sample_count = 3),
        check(|d| d.blend.RenderTarget[0].RenderTargetWriteMask = 16),
        check(|d| d.ps = Some(d.vs)),
        check(|d| {
            d.blend.AlphaToCoverageEnable = 1;
            d.input_layout.clear();
        }),
    ] {
        assert!(matches!(dxil_metal::Error::from(e), dxil_metal::Error::InvalidInput(_)));
    }
}

#[test]
fn link_checks_physical_packing_written_components_and_system_outputs() {
    let d = desc();
    let mut limits = Limits::default();
    let vs = stage(d.vs, ProgramKind::Vertex, &mut limits).unwrap();
    let ps = stage(d.ps.unwrap(), ProgramKind::Pixel, &mut limits).unwrap();
    let i = ps.inputs.iter().position(|p| p.matches("color", 1)).unwrap();
    let o = vs.outputs.iter().position(|p| p.matches("color", 1)).unwrap();
    let mut inputs = ps.inputs.clone();
    inputs[i].semantic_name = "cOLor";
    validate_link(&vs.outputs, &inputs, &mut limits).unwrap();
    limits.finish(()).unwrap();
    for change in 0..6 {
        let mut inputs = ps.inputs.clone();
        let mut outputs = vs.outputs.clone();
        match change {
            0 => inputs[i].register += 1,
            1 => inputs[i].component_type = UINT,
            2 => outputs[o].mask &= !1,
            3 => outputs[o].read_write_mask |= inputs[i].read_write_mask,
            _ => outputs.retain(|p| !position(p)),
        }
        assert!(validate_link(&outputs, &inputs, &mut Limits::default()).is_err(), "case {change}");
    }
}

fn metadata(stage: ShaderStage, info: StageInfo) -> CompiledShader {
    // Metadata only. No pipeline may load this object as a library.
    CompiledShader {
        producer: ShaderProducer::NativeDxil,
        native_bindings: None,
        stage,
        key: 0,
        function_name: "entry".into(),
        metallib: vec![],
        reflection: ShaderReflection {
            stage,
            function_name: "entry".into(),
            info,
            resources: vec![],
            json: String::new(),
            needs_function_constants: false,
            function_constants: vec![],
        },
    }
}

fn vertex() -> CompiledShader {
    let inputs = [("Position0", 0), ("COLOR1", 3), ("texcoord2", 19)]
        .into_iter()
        .map(|(name, attribute_index)| VertexAttribute { name: name.into(), attribute_index })
        .collect();
    metadata(
        ShaderStage::Vertex,
        StageInfo::Vertex {
            vertex_id_index: -1,
            instance_id_index: -1,
            vertex_output_size_in_bytes: 48,
            needs_draw_params: false,
            inputs,
        },
    )
}

fn pixel() -> CompiledShader {
    let mut outputs = FragmentOutputs::default();
    outputs.colors[0] =
        Some(FragmentTarget { component: FragmentComponent::Float, mask: 15, width: 4 });
    metadata(
        ShaderStage::Fragment,
        StageInfo::LinkedFragment { outputs, discards: false },
    )
}

fn validate_pair(
    d: &GraphicsDesc<'_>,
    vs: &CompiledShader,
    ps: Option<&CompiledShader>,
) -> Result<(), String> {
    let contract = inspect(d, &crate::state::blend_state(&d.blend)).unwrap();
    validate(d, contract, vs, ps).map(drop)
}

#[test]
fn cache_hits_must_still_match_the_full_native_contract() {
    let d = desc();
    validate_pair(&d, &vertex(), Some(&pixel())).unwrap();
    assert!(validate_pair(&d, &vertex(), None).is_err());
    for change in 0..11 {
        let mut vs = vertex();
        let mut ps = pixel();
        let StageInfo::Vertex { inputs, needs_draw_params, .. } = &mut vs.reflection.info else {
            unreachable!()
        };
        match change {
            0 => vs.producer = ShaderProducer::Msc,
            1 => ps.producer = ShaderProducer::NativeDxbc,
            2 => ps.producer = ShaderProducer::Msc,
            3 => ps.reflection.json = "{}".into(),
            4 => ps.reflection.function_name = "wrong".into(),
            5 => vs.reflection.needs_function_constants = true,
            6 => *needs_draw_params = true,
            7 => inputs[2].attribute_index = 20,
            8 => inputs[2].attribute_index = 3,
            9 => ps.native_bindings = Some(dxil_metal::native::NativeBindings::Dxbc(vec![])),
            _ => inputs[2].name = "TEXCOORD20".into(),
        }
        assert!(validate_pair(&d, &vs, Some(&ps)).is_err(), "case {change}");
    }
    let mut d = desc();
    d.ps = None;
    d.dsv_format = 40;
    d.rtv_formats.clear();
    validate_pair(&d, &vertex(), None).unwrap();
    assert!(validate_pair(&d, &vertex(), Some(&pixel())).is_err());
    d.raster.unsupported_conservative = true;
    assert!(validate_pair(&d, &vertex(), None).unwrap_err().contains("conservative"));
    d.raster.unsupported_conservative = false;
    d.depth_stencil.depth_bounds = true;
    assert!(validate_pair(&d, &vertex(), None).unwrap_err().contains("depth bounds"));
}

#[test]
fn sparse_integer_targets_require_exact_reflection() {
    let d = desc();
    let mut limits = Limits::default();
    let mut ps = stage(d.ps.unwrap(), ProgramKind::Pixel, &mut limits).unwrap();
    ps.outputs[0].semantic_index = 2;
    ps.outputs[0].register = 2;
    ps.outputs[0].component_type = UINT;
    let blend = crate::state::blend_state(&d.blend);
    let fragment =
        NativeFragment::new(Some(&ps), &d.blend, &blend, &[0, 0, 42], 0, 1, !0, &mut limits).unwrap();
    limits.finish(()).unwrap();
    let mut shader = pixel();
    assert!(fragment.validate(Some(&shader)).is_err());
    shader.reflection.info =
        StageInfo::Fragment { num_render_targets: 1, rt_index_int: 4, discards: false };
    assert!(fragment.validate(Some(&shader)).is_err(), "legacy counts cannot prove the link");
    let mut outputs = FragmentOutputs::default();
    outputs.colors[2] =
        Some(FragmentTarget { component: FragmentComponent::Uint, mask: 1, width: 1 });
    shader.reflection.info = StageInfo::LinkedFragment { outputs, discards: false };
    fragment.validate(Some(&shader)).unwrap();
    for change in 0..6 {
        let mut wrong = outputs;
        match change {
            0 => wrong.colors.swap(1, 2),
            1 => wrong.colors[2].as_mut().unwrap().component = FragmentComponent::Sint,
            2 => wrong.colors[2].as_mut().unwrap().width = 4,
            3 => wrong.depth = FragmentDepth::Any,
            4 => wrong.float_bits_to_uint = 4,
            _ => wrong.coverage = true,
        }
        shader.reflection.info = StageInfo::LinkedFragment { outputs: wrong, discards: false };
        assert!(fragment.validate(Some(&shader)).is_err(), "case {change}");
    }
}

#[test]
fn ordered_views_need_device_support_and_matching_fragment_bindings() {
    for (groups, tier2, family) in [
        (false, false, 9),
        (true, false, 9),
        (false, true, 9),
        (true, true, 0),
    ] {
        assert!(matches!(
            check_ordering_support(groups, tier2, family),
            Err(NativeGraphicsError::Unsupported(_))
        ));
    }
    check_ordering_support(true, true, 6).unwrap();

    let mut d = desc();
    d.vs = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ordered.vs.dxil"
    ));
    d.ps = Some(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ordered_Late.ps.dxil"
    )));
    d.input_layout.clear();
    d.rtv_formats.clear();
    d.dsv_format = 40;
    preflight_native_graphics(&d).unwrap();
    let missing = metadata(
        ShaderStage::Fragment,
        StageInfo::LinkedFragment {
            outputs: FragmentOutputs::default(),
            discards: true,
        },
    );
    let fragment = NativeFragment::for_graphics(&d).unwrap();
    assert!(fragment
        .validate(Some(&missing))
        .unwrap_err()
        .contains("raster order"));
    let err = preflight_native_fragment(d.ps, &d.blend, &[], 40, 1, !0).unwrap_err();
    assert!(matches!(err, NativeGraphicsError::Unsupported(s) if s.contains("primitive order")));
    d.sample_count = 4;
    assert!(matches!(preflight_native_graphics(&d),
        Err(NativeGraphicsError::Unsupported(s)) if s.contains("single-sample")));
    d.sample_count = 1;
    d.topology_type = 2;
    assert!(matches!(preflight_native_graphics(&d),
        Err(NativeGraphicsError::Unsupported(s)) if s.contains("triangles")));

    // Direct-only annotations need the same checks on a sealed hit even when
    // DXC omitted both broad ROV flags. The color is projected away here.
    d.topology_type = 3;
    d.ps = Some(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ordered_Heap.ps.dxil"
    )));
    let fragment = NativeFragment::for_graphics(&d).unwrap();
    assert!(fragment
        .validate(Some(&missing))
        .unwrap_err()
        .contains("raster order"));
}
