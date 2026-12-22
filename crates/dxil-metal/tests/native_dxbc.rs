//! Portable frontend checks. GPU execution and the optional private capture
//! check use the same public translate() API and deferred root signatures.
#[path = "native_dxbc/fixtures.rs"]
mod fixtures;
#[cfg(all(target_os = "macos", feature = "metal"))]
#[path = "native_dxbc/gpu.rs"]
mod gpu;

use dxil_metal::{
    native_dxbc::{self, translate, validate_pair, Location, Resource, Scalar},
    DescriptorRangeType as Class, *,
};
use fixtures::*;

fn run(bytes: &[u8], rs: Option<&RootSignature>) -> Result<native_dxbc::Translation, native_dxbc::Error> {
    translate(&CompileRequest::new(bytes, rs, &CompileOptions::default()))
}

#[test]
fn signed_guest_containers_and_deferred_roots() {
    // Digests of the exact signed arrays embedded by port-loader's d3d11_e2e.
    for (b, expected) in [
        (guest_vs(), "9d3b28b4b7e969f40e490ae5ae5ea225"),
        (guest_ps(), "f46860ac53580a02f32fb613d5773224"),
        (guest_cs(), "3df70a03a5da5ca00784c97e2746e980"),
        (guest_sample_ps(), "cded6c7fbe8e5f53d10e5fd91cd1109e"),
    ] {
        assert!(dxbc::verify_checksum(&b));
        assert_eq!(b[4..20].iter().map(|x| format!("{x:02x}")).collect::<String>(), expected);
    }
    let rs = graphics_root();
    let vs = run(&guest_vs(), Some(&rs)).unwrap();
    let ps = run(&guest_ps(), Some(&rs)).unwrap();
    validate_pair(&vs, &ps).unwrap();
    let StageInfo::Vertex { inputs, needs_draw_params, .. } = &vs.reflection.info else { panic!() };
    assert_eq!(inputs, &[VertexAttribute { name: "POSITION0".into(), attribute_index: 0 }]);
    assert!(!needs_draw_params);
    assert!(vs.msl.contains("[[attribute(11)]]"));
    assert_eq!(ps.bindings[0].location, Location::Table { offset: 16, index: 0 });
    assert_eq!(ps.reflection.info, StageInfo::Fragment { num_render_targets: 1, rt_index_int: 0, discards: false });
    assert!(ps.reflection.json.is_empty());
    let rs = compute_root();
    let cs = run(&guest_cs(), Some(&rs)).unwrap();
    assert_eq!(cs.reflection.threadgroup_size(), Some([64, 1, 1]));
    let u = cs.bindings.iter().find(|b| b.class == Class::Uav).unwrap();
    assert_eq!(u.resource, Resource::TypedBuffer(Scalar::Float));
    assert_eq!(u.location, Location::Table { offset: 0, index: 142 });
    assert!(u.write && !u.read);
    assert_eq!(cs.reflection.resources.len(), 2);
    assert!(!cs.reflection.needs_function_constants);
}

#[test]
fn linked_sm4_and_sampler_visibility() {
    let (v, f) = textured();
    let rs = graphics_root();
    let vs = run(&v, Some(&rs)).unwrap();
    let mut ps = run(&f, Some(&rs)).unwrap();
    assert_eq!(ps, run(&f, Some(&rs)).unwrap());
    validate_pair(&vs, &ps).unwrap();
    assert!(vs.msl.contains("[[user(pf_texcoord_0)]]"));
    assert!(ps.msl.contains("[[user(pf_texcoord_0), center_perspective]]"));
    assert_eq!(ps.inputs[0].declared_mask, 0);
    assert_eq!(ps.inputs[1].semantic_name, "TexCoord");
    assert_eq!(
        ps.bindings.iter().map(|b| b.location).collect::<Vec<_>>(),
        [
            Location::Table { offset: 16, index: 14 },
            Location::Table { offset: 16, index: 0 },
            Location::Table { offset: 24, index: 0 }
        ]
    );
    ps.inputs[1].mask = 15;
    assert!(validate_pair(&vs, &ps).is_err());
}

#[test]
fn cube_and_array_views_keep_distinct_bindings() {
    let rs = graphics_root();
    for (dimension, resource) in
        [(6, Resource::TextureCube(Scalar::Float)), (8, Resource::Texture2DArray(Scalar::Float))]
    {
        let t = run(&sample_ps(dimension), Some(&rs)).unwrap();
        let srv = t.bindings.iter().find(|b| b.class == Class::Srv).unwrap();
        assert_eq!(srv.resource, resource);
        assert!(srv.read && !srv.write);
    }
    let cube_array = run(&sample_ps(10), Some(&rs)).unwrap_err();
    assert!(cube_array.is_unsupported());
    assert!(cube_array.to_string().contains("dimension 10"));
}

#[test]
fn root_padding_static_order_embedded_root_and_original_reflection() {
    let (_, f) = textured();
    let mut srv = range(Class::Srv, 3);
    srv.offset_in_descriptors_from_table_start = 7;
    let mut d = desc(vec![
        RootParameter {
            visibility: 5,
            kind: RootParameterKind::Constants { shader_register: 0, register_space: 0, num_32bit_values: 3 },
        },
        table(5, vec![srv]),
    ]);
    d.static_samplers = vec![StaticSampler { shader_register: 3, ..Default::default() }, StaticSampler::default()];
    let rts = d.to_rts0();
    let c = dxbc::Container::parse(&f).unwrap();
    let mut parts: Vec<_> = c.parts.iter().map(|p| (p.fourcc, p.data)).collect();
    // Guest data is opaque to backend translation, including stripped or
    // vendor-specific reflection. Preserve the complete original container.
    let reflection = b"opaque reflection bytes!";
    parts.push((*b"RDEF", reflection));
    parts.push((*b"RTS0", &rts));
    let original = dxbc::build_container(&parts);
    let bytes = original.clone();
    let opts = CompileOptions {
        ignore_embedded_root_signature: false,
        metal_function_name: Some("fixture_ps".into()),
        ..Default::default()
    };
    let t = translate(&CompileRequest::new(&bytes, None, &opts).entry_point("main")).unwrap();
    assert_eq!(t.reflection.function_name, "fixture_ps");
    assert_eq!(
        t.bindings.iter().map(|b| b.location).collect::<Vec<_>>(),
        [
            Location::Table { offset: 16, index: 7 },
            Location::Constants { offset: 0, words: 3 },
            Location::StaticSampler { offset: 24, index: 1 }
        ]
    );
    assert_eq!(bytes, original);
    assert_eq!(dxbc::Container::parse(&bytes).unwrap().part(*b"RDEF").unwrap(), reflection);
    let linear = run(&bytes, None).unwrap();
    for (i, b) in linear.bindings.iter().enumerate() {
        assert_eq!(b.location, Location::Linear { offset: i as u32 * 24 });
    }
}

#[test]
fn invalid_bindings_and_options_are_distinct() {
    for params in [vec![], vec![table(1, vec![range(Class::Cbv, 1)])], vec![table(5, vec![range(Class::Cbv, 1); 2])]] {
        let e = run(&guest_ps(), Some(&RootSignature::new_deferred(desc(params)))).unwrap_err();
        assert!(!e.is_unsupported(), "{e}");
        assert!(e.to_string().contains("b0"));
    }
    let opts = CompileOptions { stage_in_mode: StageInMode::SeparateFunction, ..Default::default() };
    assert!(translate(&CompileRequest::new(&guest_vs(), None, &opts)).unwrap_err().is_unsupported());
    assert!(!translate(&CompileRequest::new(&guest_vs(), None, &Default::default()).entry_point("other"))
        .unwrap_err()
        .is_unsupported());
}

#[test]
fn rejects_truncation_bad_flow_registers_and_unsupported_operands() {
    let b = guest_cs();
    for n in 0..b.len() {
        assert!(!run(&b[..n], None).unwrap_err().is_unsupported());
    }
    for body in [
        vec![0x01000015], // endif without if
        vec![0x01000030], // unterminated loop
        vec![0x01000002], // break without loop
        vec![0x0400009b, 1024, 2, 1],
        vec![0x05000036, 0x1000f2, 0, 0x4001, 1],                // undeclared r0
        vec![0x02000068, 1, 0x05000036, 0x1000f2, 0, 0x4002, 1], // truncated vector
        vec![0x02000068, 1, 0x06000036, 0x1000f2, 0, 0x4001, 1, 2], // extra word
    ] {
        let mut stream = body;
        stream.push(0x0100003e);
        let e = run(&shader(0x50050, &[], &[], &stream), None).unwrap_err();
        assert!(!e.is_unsupported(), "{e}");
    }
    let e = run(&shader(0x50050, &[], &[], &[0x010080be, 0x0100003e]), None).unwrap_err();
    assert!(e.is_unsupported());
    assert!(e.to_string().contains("word 2 (opcode 0xbe)"));
    // A bare geometry return lacks the required primitive, topology and vertex
    // limit declarations. The supported geometry importer must reject it as malformed.
    let gs = run(&shader(0x20050, &[], &[], &[0x0100003e]), None).unwrap_err();
    assert!(!gs.is_unsupported(), "{gs}");
    for profile in [0x50051, 0x30050, 0x40050] {
        assert!(run(&shader(profile, &[], &[], &[0x0100003e]), None).unwrap_err().is_unsupported());
    }
}

#[test]
fn system_values_are_builtins_and_integer_varyings_are_flat() {
    let (v, p) = system_ids();
    let vs = run(&v, None).unwrap();
    let ps = run(&p, None).unwrap();
    validate_pair(&vs, &ps).unwrap();
    assert!(vs.msl.contains("[[base_vertex]]"));
    assert!(vs.msl.contains("[[base_instance]]"));
    assert!(ps.msl.contains("[[user(pf_id_3), flat]]"));
    assert!(matches!(&vs.reflection.info,StageInfo::Vertex{inputs,needs_draw_params:false,..} if inputs.len()==1));
}

#[test]
fn sparse_targets_depth_and_discard_have_native_reflection() {
    let mut b = vec![];
    inst(&mut b, 101, &[0x1020f2, 0]);
    inst(&mut b, 101, &[0x102012, 3]);
    inst(&mut b, 101, &[0xc001]);
    inst(&mut b, 13, &[0x4001, 1]);
    inst(&mut b, 54, &[0x1020f2, 0, 0x4001, 0]);
    inst(&mut b, 54, &[0x102012, 3, 0x4001, 9]);
    inst(&mut b, 54, &[0xc001, 0x4001, 0x3f000000]);
    inst(&mut b, 62, &[]);
    let outputs = [COLOR, ("SV_Target", 3, 64, 1, 3, 1, 14), ("SV_Depth", 0, 65, 3, u32::MAX, 1, 14)];
    let bytes = shader(0x50, &[], &outputs, &b);
    let mut opts = CompileOptions { int_rt_mask: 8, sample_mask: Some(5), ..Default::default() };
    let t = translate(&CompileRequest::new(&bytes, None, &opts)).unwrap();
    assert_eq!(t.reflection.info, StageInfo::Fragment { num_render_targets: 2, rt_index_int: 8, discards: true });
    for attr in ["color(0)", "color(3)", "depth(any)", "sample_mask"] {
        assert!(t.msl.contains(&format!("[[{attr}]]")));
    }
    assert!(t.msl.contains("discard_fragment()"));
    #[cfg(all(target_os = "macos", feature = "metal"))]
    gpu::check_source(&t);
    opts.int_rt_mask = 9;
    assert!(translate(&CompileRequest::new(&bytes, None, &opts)).unwrap_err().is_unsupported());

    // Drop o0, widen scalar o3 without observing its spare lanes and keep depth.
    let mut colors = [None; 8];
    colors[3] = Some(FragmentTarget { component: FragmentComponent::Uint, mask: 1, width: 4 });
    opts.native_fragment = Some(colors.into());
    opts.int_rt_mask = 8;
    opts.sample_mask = None;
    let t = translate(&CompileRequest::new(&bytes, None, &opts)).unwrap();
    assert_eq!(
        t.reflection.info,
        StageInfo::LinkedFragment {
            outputs: FragmentOutputs { colors, depth: FragmentDepth::Any, ..Default::default() },
            discards: true,
        }
    );
    assert!(!t.msl.contains("[[color(0)]]"));
    assert!(t.msl.contains("uint4 o1 [[color(3)]]") && t.msl.contains("[[depth(any)]]"));
    #[cfg(all(target_os = "macos", feature = "metal"))]
    gpu::check_source(&t);
    colors[3].as_mut().unwrap().mask = 3;
    opts.native_fragment = Some(colors.into());
    assert!(translate(&CompileRequest::new(&bytes, None, &opts)).unwrap_err().is_unsupported());
}

#[test]
fn pixel_register_writes_are_required_on_every_path_only_for_observable_lanes() {
    let mut b = vec![];
    inst(&mut b, 101, &[0x1020f2, 0]); // dcl_output o0.xyzw
    // The signature correctly reports possible writes to all four lanes.
    // Only y lacks a write on one of the return paths.
    inst(&mut b, 54, &[0x1020d2, 0, 0x4001, 1]); // mov o0.xzw
    inst(&mut b, 31, &[0x4001, 1]); // if_z, not taken
    inst(&mut b, 54, &[0x102022, 0, 0x4001, 2]); // mov o0.y
    inst(&mut b, 21, &[]);
    inst(&mut b, 62, &[]);
    let bytes = shader(0x50, &[], &[COLOR], &b);
    let compile = |mask| {
        let mut targets = [None; 8];
        targets[0] = Some(FragmentTarget { component: FragmentComponent::Float, mask, width: 4 });
        let opts = CompileOptions { native_fragment: Some(targets.into()), ..Default::default() };
        translate(&CompileRequest::new(&bytes, None, &opts))
    };
    assert!(compile(1).unwrap().msl.contains("[[color(0)]]"));
    assert!(!compile(0).unwrap().msl.contains("[[color("));
    let e = compile(3).unwrap_err();
    assert!(e.is_unsupported() && e.to_string().contains("incomplete SV_Target0"), "{e}");
}

#[test]
fn blend_alpha_may_be_absent_from_the_signature_but_never_partially_written() {
    let mut projection = FragmentProjection::default();
    projection.colors[0] = Some(FragmentTarget { component: FragmentComponent::Float, mask: 9, width: 4 });
    projection.blend_alpha_only = 1;
    let opts = CompileOptions { native_fragment: Some(projection), ..Default::default() };
    for declared in [1u8, 15] {
        let mut b = vec![];
        inst(&mut b, 101, &[0x102002 | u32::from(declared) << 4, 0]);
        inst(&mut b, 54, &[0x102012, 0, 0x4001, 1]); // mov o0.x
        if declared == 15 {
            inst(&mut b, 31, &[0x4001, 1]); // if_z
            inst(&mut b, 54, &[0x1020e2, 0, 0x4001, 2]); // mov o0.yzw
            inst(&mut b, 21, &[]);
        }
        inst(&mut b, 62, &[]);
        let mut row = COLOR;
        row.5 = declared;
        let bytes = shader(0x50, &[], &[row], &b);
        let result = translate(&CompileRequest::new(&bytes, None, &opts));
        if declared == 1 {
            let t = result.unwrap();
            let StageInfo::LinkedFragment { outputs, .. } = t.reflection.info else { panic!() };
            assert_eq!(outputs.unspecified_alpha, 1);
            assert!(t.msl.contains("float4(as_type<float>(o0.x), 0.0f, 0.0f, 0.0f)"));
        } else {
            let e = result.unwrap_err();
            assert!(e.is_unsupported() && e.to_string().contains("incomplete SV_Target0"), "{e}");
        }
    }
}

#[test]
fn corrupted_containers_cannot_request_reference_fallback() {
    let mut stale = guest_vs();
    stale[4] ^= 1;
    assert!(!run(&stale, None).unwrap_err().is_unsupported());
    // Unsigned programmatic containers remain usable.
    stale[4..20].fill(0);
    run(&stale, None).unwrap();
    stale.copy_within(32..36, 36);
    let err = run(&stale, None).unwrap_err();
    assert!(!err.is_unsupported());
    assert!(err.to_string().contains("overlapping"));

    // A well-framed unsupported opcode must not hide truncation at the end.
    let bad = shader(0x50050, &[], &[], &[0x010080be, 0x0400009b]);
    assert!(!run(&bad, None).unwrap_err().is_unsupported());
    let opts = CompileOptions { stage_in_mode: StageInMode::SeparateFunction, ..Default::default() };
    assert!(!translate(&CompileRequest::new(&bad, None, &opts)).unwrap_err().is_unsupported());
    for reserved in [107, 112, 209, 218, 235, 0x7ff] {
        let bad = shader(0x50050, &[], &[], &[0x010080be, 0x01000000 | reserved, 0x0100003e]);
        let error = run(&bad, None).unwrap_err();
        assert!(!error.is_unsupported());
        assert!(error.to_string().contains("reserved opcode"));
    }
}

#[test]
fn invalid_relative_index_is_never_a_reference_candidate() {
    // cb0[thread_id.x] is malformed. SM5 requires first copying the ID
    // into a temporary, as in the grouped workload.
    let mut b = vec![];
    inst(&mut b, 0x859, &[0x208e46, 0, 8]);
    inst(&mut b, 95, &[0x22012]);
    inst(&mut b, 104, &[1]);
    inst(&mut b, 155, &[8, 1, 1]);
    inst(&mut b, 54, &[0x100012, 0, 0x420801a, 0, 0x2200a]);
    inst(&mut b, 62, &[]);
    let error = run(&shader(0x50050, &[], &[], &b), None).unwrap_err();
    assert!(!error.is_unsupported());
    assert!(error.to_string().contains("relative index must use a temporary"));
}

#[test]
fn switch_scope_and_exit_validation() {
    let cs = |ops: &[u32]| {
        let mut body = vec![0x0400009b, 1, 1, 1];
        body.extend_from_slice(ops);
        body.push(0x0100003e);
        run(&shader(0x50050, &[], &[], &body), None)
    };
    // switch 2, case 1, case 2, break, default, ret, endswitch
    let good = [
        0x0300004c, 0x4001, 2, 0x03000006, 0x4001, 1, 0x03000006, 0x4001, 2, 0x01000002, 0x0100000a, 0x0100003e,
        0x01000017,
    ];
    let t = cs(&good).unwrap();
    assert!(t.msl.contains("case 2u"));
    let mut duplicate = good;
    duplicate[8] = 1;
    let mut bad_continue = good;
    bad_continue[9] = 0x01000007;
    for malformed in [&duplicate[..], &bad_continue[..], &good[..11], &good[3..], &good[11..]] {
        assert!(!cs(malformed).unwrap_err().is_unsupported());
    }
}

#[test]
fn shared_signature_tables_retain_high_bits_and_check_precision() {
    let vs = guest_vs();
    let c = dxbc::Container::parse(&vs).unwrap();
    let mut input = words(&[1, 8, 0, 40, 0, 0, 3, 0, 0xf00f, 0]);
    input.extend_from_slice(b"POSITION\0\0\0\0");
    // Output signature with a stream word but no precision word.
    let mut output = words(&[1, 8, 0, 36, 0, 1, 3, 0, 0xf00f]);
    output.extend_from_slice(b"SV_Position\0");
    let build =
        |i: &[u8]| dxbc::build_container(&[(*b"ISG1", i), (*b"OSG5", &output), (*b"SHEX", c.part(*b"SHEX").unwrap())]);
    let t = run(&build(&input), None).unwrap();
    assert_eq!(t.inputs[0].read_write_mask, 0xf0);
    assert_eq!(t.outputs[0].read_write_mask, 0xf0);
    input[36] = 1;
    assert!(run(&build(&input), None).unwrap_err().is_unsupported());
    input[12] = 255;
    assert!(!run(&build(&input), None).unwrap_err().is_unsupported());
}

#[test]
fn grouped_access_facts_come_from_instructions() {
    let t = run(&grouped(), Some(&compute_root())).unwrap();
    assert_eq!(t.reflection.threadgroup_size(), Some([8, 1, 1]));
    assert_eq!(t.bindings.len(), 3);
    for b in &t.bindings {
        match b.class {
            Class::Cbv => assert_eq!(b.resource, Resource::ConstantBuffer { vectors: 8 }),
            Class::Srv => assert_eq!(b.resource, Resource::StructuredBuffer { stride: 8 }),
            Class::Uav => assert_eq!(b.resource, Resource::RawBuffer),
            Class::Sampler => panic!("unexpected sampler"),
        }
        assert_eq!((b.read, b.write), (b.class != Class::Uav, b.class == Class::Uav));
    }
    assert_eq!(t.msl.matches("threadgroup_barrier(").count(), 2);
}

#[test]
fn constant_reuse_is_local_and_requires_a_fixed_address() {
    let mut b = vec![];
    inst(&mut b, 0x406a, &[]);
    inst(&mut b, 0x859, &[0x208e46, 0, 4]);
    inst(&mut b, 157, &[0x11e000, 0]);
    inst(&mut b, 104, &[2]);
    inst(&mut b, 155, &[1, 1, 1]);
    inst(&mut b, 54, &[0x100012, 1, 0x4001, 0]);
    let fixed = [0x1000f2, 0, 0x208e46, 0, 2];
    let dynamic = [0x1000f2, 0, 0x4208e46, 0, 0x10000a, 1];
    inst(&mut b, 54, &fixed);
    inst(&mut b, 54, &fixed);
    inst(&mut b, 31, &[0x10000a, 1]);
    inst(&mut b, 54, &fixed);
    inst(&mut b, 21, &[]);
    inst(&mut b, 54, &fixed);
    inst(&mut b, 166, &[0x11e0f2, 0, 0x4001, 0, 0x100e46, 0]);
    inst(&mut b, 54, &fixed);
    inst(&mut b, 54, &dynamic);
    inst(&mut b, 54, &dynamic);
    inst(&mut b, 62, &[]);
    let t = run(&shader(0x50050, &[], &[], &b), Some(&compute_root())).unwrap();
    assert_eq!(t.optimizations.reused_constant_loads, 1);
    assert_eq!(t.msl.matches("pf_cb(b0_data, b0_words, 2u)").count(), 4);
    assert_eq!(t.msl.matches("pf_cb(b0_data, b0_words, (0u + r1.x))").count(), 2);
}

#[test]
fn geometry_uses_the_checked_body_and_requires_all_events() {
    use native_dxbc::registers::{decode, Geometry};
    let rs = geometry_root();
    let opts = CompileOptions { geometry_tessellation_emulation: true, ..Default::default() };
    let body = |b: &[u8]| decode(&CompileRequest::new(b, Some(&rs), &opts));
    let bytes = geometry(0, 0);
    let translated = run(&bytes, Some(&rs)).unwrap();
    assert!(translated.msl.contains("[[mesh,"));
    assert!(translated.msl.contains("render_target_array_index"));
    let gs = body(&bytes).unwrap();
    assert_eq!(gs.stage(), ShaderStage::Geometry);
    assert_eq!(
        gs.geometry(),
        Some(Geometry { input_primitive: 3, input_vertices: 3, output_topology: 5, max_output_vertices: 3 })
    );
    assert_eq!(gs.inputs().len(), 1);
    assert_eq!(gs.outputs().len(), 2);
    assert_eq!(gs.bindings()[0].location, Location::Constants { offset: 0, words: 1 });
    assert!(gs.emit("", "return;", "", "").unwrap_err().is_unsupported());
    assert!(gs.emit("", "return;", "snapshot();", "").unwrap_err().is_unsupported());
    let s = gs.emit("setup();", "return;", "snapshot();", "cut();").unwrap();
    assert_eq!(s.body.matches("snapshot();").count(), 3);
    assert_eq!(s.body.matches("cut();").count(), 1);
    assert!(!body(&geometry(3, 0)).unwrap_err().is_unsupported());
    assert!(body(&geometry(0, 1)).unwrap_err().is_unsupported());
    let vs = body(&guest_vs()).unwrap();
    assert!(vs.geometry().is_none());
    assert!(vs.emit("v0=position;", "return o0;", "", "").unwrap().body.contains("return o0;"));
}

#[test]
fn offsets_require_a_proof_for_both_lanes_at_the_use() {
    for (a, b) in [(u32::MAX, 1), (63, 65), (56, 7), (0, 0)] {
        let t = run(&gather(a, b, &[]), Some(&compute_root())).unwrap();
        assert!(t.optimizations.folded_instructions >= 1);
        assert!(t.optimizations.removed_instructions >= 1);
        assert_eq!(t.optimizations.proven_gather_offsets, 1);
    }
    let write = [0x04000036, 0x100022, 0, 0x2000a]; // r0.y no longer known
    let branch = [0x0204001f, 0x2000a, 0x05000036, 0x100012, 0, 0x4001, 0, 0x01000015];
    let load = [0x0a00002d, 0x100012, 0, 0x4002, 0, 0, 0, 0, 0x107e46, 0];
    for bytes in
        [gather(55, 1, &[]), gather(0, 8, &[]), gather(0, 1, &write), gather(0, 1, &branch), gather(0, 1, &load)]
    {
        let e = run(&bytes, Some(&compute_root())).unwrap_err();
        assert!(e.is_unsupported(), "{e}");
        assert!(e.to_string().contains("gather4_po"), "{e}");
    }
}

#[test]
fn geometry_tracks_writes_across_branches_emits_and_back_edges() {
    let gs = |ops: &[u32]| {
        let mut body = vec![
            0x0100085d, // point
            0x0100085c, // point list
            0x0200005e, 2,
            0x04000067, 0x1020f2, 0, 1,
        ];
        body.extend(ops);
        body.push(0x0100003e);
        shader(0x20050, &[], &[CLIP], &body)
    };
    let store = [0x05000036, 0x1020f2, 0, 0x4001, 0x3f800000];
    let branch = [0x0304001f, 0x4001, 1];
    let emit = 0x01000013;
    let both = [&branch[..], &store, &[0x01000012], &store, &[0x01000015, emit]].concat();
    let translated = run(&gs(&both), None).unwrap();
    assert!(translated.msl.contains("topology::point"));
    for ops in [
        [&branch[..], &store, &[0x01000015, emit]].concat(),
        [&store[..], &[emit, 0x01000014]].concat(),
        // A conditional break permits a second iteration after the emit.
        [&store[..], &[0x01000030, emit, 0x03040003, 0x4001, 1, 0x01000016]].concat(),
    ] {
        let e = run(&gs(&ops), None).unwrap_err();
        assert!(e.is_unsupported() && e.to_string().contains("incomplete SV_Position"), "{e}");
    }

    let opts = CompileOptions {
        geometry_tessellation_emulation: true,
        metal_function_name: Some(native_dxil::geometry::OBJECT_ENTRY.into()),
        ..Default::default()
    };
    let vs = translate(&CompileRequest::new(&guest_vs(), None, &opts)).unwrap();
    assert!(vs.msl.contains("[[object,") && vs.msl.contains("pf_fetch(ia, 0u"));
    assert!(matches!(vs.reflection.info, StageInfo::Vertex { needs_draw_params: true, .. }));
}

#[test]
fn unnamed_emulated_stages_use_the_same_checked_geometry_abi() {
    use native_dxil::geometry::{MESH_ENTRY, OBJECT_ENTRY};
    let vs = guest_vs();
    let gs = instanced_geometry(2, false);
    let mut opts = CompileOptions {
        geometry_tessellation_emulation: true,
        stage_in_mode: StageInMode::SeparateFunction,
        ..Default::default()
    };
    let check = |bytes: &[u8], opts: &CompileOptions, name: &str| {
        let named = CompileOptions { metal_function_name: Some(name.into()), ..opts.clone() };
        let original = CompileRequest::new(bytes, None, opts);
        let explicit = CompileRequest::new(bytes, None, &named);
        assert_ne!(original.cache_key(""), explicit.cache_key(""));
        let t = native::translate_for_dispatch(&original).unwrap();
        assert_eq!(t.reflection.function_name, name);
        assert_eq!(t, native::translate_for_dispatch(&explicit).unwrap());
    };
    for topology in [InputTopology::Point, InputTopology::Line, InputTopology::Triangle] {
        opts.input_topology = Some(topology);
        check(&vs, &opts, OBJECT_ENTRY);
    }
    let decline = |o: &CompileOptions| assert!(translate(&CompileRequest::new(&vs, None, o)).unwrap_err().is_unsupported());
    decline(&CompileOptions { metal_function_name: Some("other".into()), ..opts.clone() });
    decline(&CompileOptions { geometry_tessellation_emulation: false, ..opts.clone() });
    decline(&CompileOptions { stage_in_mode: StageInMode::MetalVertexFetch, ..opts.clone() });
    for t in [None, Some(InputTopology::Undefined)] {
        opts.input_topology = t;
        decline(&opts);
    }
    opts.input_topology = Some(InputTopology::Patch);
    check(&vs, &opts, native_dxil::tessellation::VERTEX_ENTRY);
    opts.stage_in_mode = StageInMode::MetalVertexFetch;
    opts.input_topology = None;
    check(&gs, &opts, MESH_ENTRY);
}

#[test]
fn geometry_checks_scalar_system_registers_and_instance_limits() {
    let bytes = instanced_geometry(2, true);
    let opts = CompileOptions::default();
    let program = native_dxbc::registers::decode(&CompileRequest::new(&bytes, None, &opts)).unwrap();
    assert_eq!(program.geometry_instance_count(), Some(2));
    let s = run(&bytes, None).unwrap();
    assert!(matches!(s.reflection.info, StageInfo::Geometry { instance_count: 2, .. }));
    assert!(s.msl.contains("uint4(primitiveID)") && s.msl.contains("uint4(gsInstanceID)"));
    assert!(run(&instanced_geometry(32, false), None).is_ok());
    for n in [0, 33, u32::MAX] {
        let e = run(&instanced_geometry(n, true), None).unwrap_err();
        assert!(!e.is_unsupported() && e.to_string().contains("instance count"), "{e}");
    }
    let c = dxbc::Container::parse(&bytes).unwrap();
    let code: Vec<u32> = c.part(dxbc::FOURCC_SHEX).unwrap().chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap())).skip(2).collect();
    let pos = ("SV_Position", 0, 1, 3, 0, 15, 1);
    let inputs = [pos, ("SV_PrimitiveID", 0, 7, 1, u32::MAX, 1, 1)];
    let mut bad = code.clone();
    bad[3] = 513;
    assert!(run(&shader(0x20050, &inputs, &[CLIP], &bad), None).unwrap_err().to_string().contains("1024"));
    assert!(run(&shader(0x20040, &inputs, &[CLIP], &code), None).unwrap_err().to_string().contains("SM5"));
    let mut explicit = code.clone();
    explicit.splice(8..8, [0x0200005f, 0x25001]); // redundant scalar dcl_input
    assert!(run(&shader(0x20050, &[pos], &[CLIP], &explicit), None).is_ok());
    for declaration in [4..6, 6..8] {
        let mut missing = code.clone();
        missing.drain(declaration);
        assert!(run(&shader(0x20050, &inputs, &[CLIP], &missing), None).unwrap_err().to_string().contains("undeclared"));
    }
    assert!(run(&solid_cyan(), None).is_ok());
}

#[test]
fn vertex_position_inf_to_nan_is_unconditional_and_flag_accepted() {
    let rs = graphics_root();
    let plain = run(&guest_vs(), Some(&rs)).unwrap();
    let mut opts = CompileOptions::default();
    opts.compatibility_flags |= compat::VERTEX_POSITION_INF_TO_NAN;
    let flagged = translate(&CompileRequest::new(&guest_vs(), Some(&rs), &opts)).unwrap();
    assert_eq!(plain.msl, flagged.msl);
    assert!(plain.msl.contains("pf_pos_f32x4("), "{}", plain.msl);
    assert!(plain.msl.contains("0x7f800000u") && plain.msl.contains("0x7fc00000u"));
    let ps = translate(&CompileRequest::new(&guest_ps(), Some(&rs), &opts)).unwrap();
    let ps_main = ps.msl.split("pf_main(").nth(1).unwrap();
    assert!(!ps_main.contains("pf_pos_f32x4("), "{ps_main}");
}
