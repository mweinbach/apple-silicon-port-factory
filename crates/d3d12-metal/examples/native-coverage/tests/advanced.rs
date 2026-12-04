//! Use the same authored stage groups as the standalone renderer tests.
use super::*;
use d3d12_metal::topology::topology_type;
use dxil_metal::{InputElement, RootParameter, RootParameterKind, RootSignatureVersion};

fn element(name: &str, format: u32, slot: u32, offset: u32, per_instance: u32) -> InputElement {
    InputElement {
        semantic_name: name.into(),
        semantic_index: 0,
        format,
        input_slot: slot,
        aligned_byte_offset: offset,
        input_slot_class: per_instance,
        instance_data_step_rate: per_instance,
    }
}

fn blend() -> PortableBlendDesc {
    let mut d = PortableBlendDesc::default();
    d.render_target[0].render_target_write_mask = 15;
    d
}

pub fn mesh(c: &Capture, amplified: bool) -> PsoRecipe {
    let a = include_bytes!("../../../tests/fixtures/mesh.as.dxil");
    let ms: &[u8] = if amplified {
        include_bytes!("../../../tests/fixtures/mesh.ms.dxil")
    } else {
        include_bytes!("../../../tests/fixtures/mesh_direct.ms.dxil")
    };
    PsoRecipe::Mesh {
        rs_hash: c.put(&RootSignatureDesc::from_blob(a).unwrap().to_rts0()),
        as_hash: amplified.then(|| c.signed(a)),
        ms_hash: c.signed(ms),
        ps_hash: Some(c.signed(include_bytes!("../../../tests/fixtures/mesh.ps.dxil"))),
        blend: blend(),
        sample_mask: u32::MAX,
        rtv_formats: vec![28],
        dsv_format: 0,
        sample_count: 1,
        with_icb: amplified,
        immut_opt: false,
        pso_opt_v2: false,
    }
}

fn geometry(c: &Capture) -> PsoRecipe {
    let root = RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![RootParameter {
            visibility: 4,
            kind: RootParameterKind::Constants {
                shader_register: 1,
                register_space: 0,
                num_32bit_values: 1,
            },
        }],
        static_samplers: vec![],
        flags: 1,
    };
    PsoRecipe::Geometry {
        rs_hash: c.put(&root.to_rts0()),
        vs_hash: c.signed(include_bytes!(
            "../../../../dxil-metal/tests/fixtures/geometry/VS.dxil"
        )),
        gs_hash: c.signed(include_bytes!(
            "../../../../dxil-metal/tests/fixtures/geometry/Triangles.dxil"
        )),
        ps_hash: Some(c.signed(include_bytes!(
            "../../../../dxil-metal/tests/fixtures/geometry/Color.dxil"
        ))),
        blend: blend(),
        sample_mask: u32::MAX,
        input_layout: vec![
            element("position", 16, 2, 0, 0),
            element("TAG", 62, 2, u32::MAX, 0),
            element("Shift", 16, 5, 0, 1),
        ],
        strip_cut: 0,
        topology_type: topology_type::TRIANGLE,
        rtv_formats: vec![28],
        dsv_format: 0,
        sample_count: 1,
        immut_opt: false,
        pso_opt_v2: false,
    }
}

fn tessellation(c: &Capture, geometry: bool) -> PsoRecipe {
    tessellation_recipe(
        c,
        include_bytes!("../../../tests/fixtures/tess_tri.vs.dxil"),
        include_bytes!("../../../tests/fixtures/tess_tri.hs.dxil"),
        include_bytes!("../../../tests/fixtures/tess_tri.ds.dxil"),
        geometry
            .then_some(include_bytes!("../../../tests/fixtures/tess_swizzle.gs.dxil").as_slice()),
        include_bytes!("../../../tests/fixtures/tess_color.ps.dxil"),
        vec![
            element("POSITION", 2, 0, 0, 0),
            element("COLOR", 2, 0, 16, 0),
        ],
    )
}

// Both paths deliver the original array and viewport indices to the fragment
// shader. Only the native request carries the corresponding entry override.
fn routed(c: &Capture, geometry: bool) -> PsoRecipe {
    let ds: &[u8] = if geometry {
        include_bytes!("../../../../dxil-metal/tests/fixtures/tessellation/transit.ds.dxil")
    } else {
        include_bytes!("../../../../dxil-metal/tests/fixtures/tessellation/routing.ds.dxil")
    };
    let gs = include_bytes!("../../../../dxil-metal/tests/fixtures/tessellation/routing.gs.dxil");
    tessellation_recipe(
        c,
        include_bytes!("../../../../dxil-metal/tests/fixtures/tessellation/layer.vs.dxil"),
        include_bytes!("../../../../dxil-metal/tests/fixtures/tessellation/layer.hs.dxil"),
        ds,
        geometry.then_some(gs.as_slice()),
        include_bytes!("../../../../dxil-metal/tests/fixtures/tessellation/routing.ps.dxil"),
        vec![
            element("POSITION", 2, 0, 0, 0),
            InputElement {
                instance_data_step_rate: 2,
                ..element("TAG", 42, 23, 0, 1)
            },
        ],
    )
}

fn tessellation_recipe(
    c: &Capture,
    vs: &[u8],
    hs: &[u8],
    ds: &[u8],
    gs: Option<&[u8]>,
    ps: &[u8],
    input_layout: Vec<InputElement>,
) -> PsoRecipe {
    PsoRecipe::Tessellation {
        rs_hash: c.put(&RootSignatureDesc::from_blob(vs).unwrap().to_rts0()),
        vs_hash: c.signed(vs),
        hs_hash: c.signed(hs),
        ds_hash: c.signed(ds),
        gs_hash: gs.map(|s| c.signed(s)),
        ps_hash: Some(c.signed(ps)),
        blend: blend(),
        sample_mask: u32::MAX,
        input_layout,
        strip_cut: 0,
        topology_type: topology_type::PATCH,
        rtv_formats: vec![28],
        dsv_format: 0,
        sample_count: 1,
        immut_opt: true,
        pso_opt_v2: true,
    }
}

pub fn recipes(c: &Capture) -> Vec<PsoRecipe> {
    vec![
        mesh(c, false),
        mesh(c, true),
        geometry(c),
        tessellation(c, false),
        tessellation(c, true),
        routed(c, false),
        routed(c, true),
    ]
}

#[test]
fn complete_groups_translate_without_becoming_selection_candidates() {
    let c = Capture::new();
    let records = recipes(&c);
    c.write(&records.iter().map(frame).collect::<Vec<_>>());
    let report = c.report();
    report.print();
    assert_eq!(report.exit_code(true), 0);
    assert_eq!(report.summary.distinct_groups, records.len());
    for row in &report.recipes {
        assert_eq!(row.translation, Check::Passed);
        assert_eq!(row.linked_pso, Check::NotRun);
        assert_eq!(row.policy_key, None);
        assert!(row.renderer_recipe_key.is_some());
        assert!(row
            .stages
            .iter()
            .all(|s| s.request_key.is_some() && s.msl_hash.is_some()));
    }
    let mut base = mesh(&c, true);
    let exact = Key(hash128(&encode_recipe(&base)));
    let PsoRecipe::Mesh { with_icb, .. } = &mut base else {
        unreachable!()
    };
    *with_icb = false;
    let row = report
        .recipes
        .iter()
        .find(|r| r.portable_recipe_key == exact)
        .unwrap();
    assert_eq!(
        row.renderer_recipe_key,
        Some(Key(hash128(&encode_recipe(&base))))
    );
    assert_eq!(row.required_icb_states, [false, true]);
}

#[test]
fn mixed_geometry_identity_includes_both_renderer_abis_and_the_compiler() {
    use d3d12_metal::metal::pipeline::{portable_blend_state, GeometryRequests};
    let c = Capture::new();
    let r = geometry(&c);
    c.write(&[frame(&r)]);
    let input = Input::load(&c.0).unwrap();
    let Group::Geometry { d, gs, .. } = Group::new(&r, &input.blobs).unwrap() else {
        unreachable!()
    };
    let PsoRecipe::Geometry { rs_hash, .. } = r else {
        unreachable!()
    };
    let rs = crate::requests::root(&input.blobs, rs_hash).unwrap();
    let b = portable_blend_state(&d.blend, &d.rtv_formats, d.sample_count).unwrap();
    let reference = GeometryRequests::new(&d, gs, &rs, &b, false);
    let native = GeometryRequests::new(&d, gs, &rs, &b, true);
    let variants = reference.variants(&native);
    let mut keys = vec![];
    for n in 1..=2 {
        let fp = format!("pf2-mixed-{n:032x}");
        let report = inspect(
            Input::load(&c.0).unwrap(),
            Phase::Translate,
            Ok(Some(fp.clone())),
        );
        let row = &report.recipes[0];
        let expected = variants.mixed_key(row.portable_recipe_key.0, &fp).unwrap();
        assert_eq!(row.mixed_group_key, Some(Key(expected)));
        for (stage, v) in row.stages.iter().zip(variants.iter()) {
            if stage.stage == "ps" {
                assert!(v.native_options.native_fragment.is_some());
                assert!(v.reference.options.native_fragment.is_none());
            }
            assert_eq!(stage.request_key, Some(Key(v.native().cache_key(""))));
            assert_eq!(
                stage.reference_request_key,
                Some(Key(v.reference.cache_key("")))
            );
            assert_eq!(
                stage.mixed_stage_key,
                Some(Key(dxil_metal::cache::group_stage_key(
                    expected,
                    v.reference.cache_key(&fp)
                )))
            );
        }
        keys.push(expected);
    }
    assert_ne!(keys[0], keys[1]);
    assert_eq!(c.report().recipes[0].mixed_group_key, None);
}

#[test]
fn mixed_lookup_preserves_distinct_tessellation_inputs_and_normalizes_icb() {
    let c = Capture::new();
    let amplified = mesh(&c, true);
    let mut direct = amplified.clone();
    let PsoRecipe::Mesh { with_icb, .. } = &mut direct else {
        unreachable!()
    };
    *with_icb = false;
    let records = [
        c.compute(false),
        c.render(false, false),
        c.render(true, false),
        direct,
        amplified,
        tessellation(&c, false),
        tessellation(&c, true),
    ];
    c.write(&records.iter().map(frame).collect::<Vec<_>>());
    let fp = format!("pf2-mixed-{:032x}", 1);
    let report = inspect(Input::load(&c.0).unwrap(), Phase::Translate, Ok(Some(fp)));
    assert_eq!(report.exit_code(true), 0);
    let mut groups = std::collections::BTreeMap::new();
    for row in &report.recipes {
        let group = row.mixed_group_key.unwrap();
        let stages: Vec<Key> = row
            .stages
            .iter()
            .map(|s| s.mixed_stage_key.unwrap())
            .collect();
        let recipe = row.renderer_recipe_key.unwrap();
        if row.kind == "compute" {
            assert_eq!(group, recipe);
        }
        if row.kind == "tessellation" {
            assert_ne!(
                row.stages[0].request_key,
                row.stages[0].reference_request_key
            );
        }
        let identity = (group, stages);
        assert_eq!(
            groups.entry(recipe).or_insert_with(|| identity.clone()),
            &identity
        );
    }
    assert_eq!(groups.len(), 5);
    assert_eq!(
        groups
            .values()
            .map(|v| v.0)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        5
    );
}

#[test]
fn specialized_targets_split_native_and_mixed_pixels_but_preserve_msc_requests() {
    use dxil_metal::cache::{graphics_group_key, group_stage_key, mesh_group_key};
    let c = Capture::new();
    let fp = format!("pf2-mixed-{:032x}", 7);
    for wide in [c.render(false, false), mesh(&c, false)] {
        let mut narrow = wide.clone();
        match &mut narrow {
            PsoRecipe::Graphics { rtv_formats, .. } | PsoRecipe::Mesh { rtv_formats, .. } => {
                rtv_formats[0] = 41
            } // R32_FLOAT instead of four normalized lanes.
            _ => unreachable!(),
        }
        c.write(&[frame(&wide), frame(&narrow)]);
        let input = Input::load(&c.0).unwrap();
        let report = inspect(
            Input::load(&c.0).unwrap(),
            Phase::Translate,
            Ok(Some(fp.clone())),
        );
        assert_eq!(report.exit_code(true), 0);
        let mut native_pixels = std::collections::BTreeSet::new();
        let mut reference_pixels = std::collections::BTreeSet::new();
        for row in &report.recipes {
            let key = row.portable_recipe_key;
            let recipe = input.frames[&key].recipe.as_ref().unwrap();
            let g = Group::new(recipe, &input.blobs).unwrap();
            let rs = crate::requests::root(&input.blobs, row.root_hash.unwrap().0).unwrap();
            let bytes = |i: usize| {
                crate::requests::blob(&input.blobs, row.stages[i].shader_hash.0).unwrap()
            };
            let legacy = CompileOptions::default();
            let options = g.options(&rs, ShaderStage::Fragment).unwrap();
            assert!(options.native_fragment.is_some());
            let old =
                CompileRequest::new(bytes(1), Some(&rs), &legacy).stage(ShaderStage::Fragment);
            let ps =
                CompileRequest::new(bytes(1), Some(&rs), &options).stage(ShaderStage::Fragment);
            let first = CompileRequest::new(bytes(0), Some(&rs), &legacy);
            let group = match g {
                Group::Graphics { .. } => {
                    graphics_group_key(key.0, &fp, &first.stage(ShaderStage::Vertex), Some(&ps))
                }
                Group::Mesh { .. } => {
                    mesh_group_key(key.0, &fp, None, &first.stage(ShaderStage::Mesh), Some(&ps))
                }
                _ => unreachable!(),
            };
            let pixel = &row.stages[1];
            assert_eq!(pixel.request_key, Some(Key(ps.cache_key(""))));
            assert_eq!(pixel.reference_request_key, Some(Key(old.cache_key(""))));
            assert_eq!(row.mixed_group_key, Some(Key(group)));
            assert_eq!(
                pixel.mixed_stage_key,
                Some(Key(group_stage_key(group, ps.cache_key(&fp))))
            );
            native_pixels.insert(pixel.request_key);
            reference_pixels.insert(pixel.reference_request_key);
        }
        assert_eq!(native_pixels.len(), 2);
        assert_eq!(reference_pixels.len(), 1);
    }
}

#[test]
fn tessellation_keeps_the_unspecialized_pixel_as_mixed_lookup_anchor() {
    use dxil_metal::{cache::group_stage_key, native_dxil::geometry::ROUTED_FRAGMENT_ENTRY};
    let c = Capture::new();
    let routed = [routed(&c, true), routed(&c, false)];
    let routed_keys = routed.each_ref().map(|r| Key(hash128(&encode_recipe(r))));
    c.write(&[
        frame(&tessellation(&c, true)),
        frame(&tessellation(&c, false)),
        frame(&routed[0]),
        frame(&routed[1]),
    ]);
    let input = Input::load(&c.0).unwrap();
    let fp = format!("pf2-mixed-{:032x}", 8);
    let report = inspect(
        Input::load(&c.0).unwrap(),
        Phase::Translate,
        Ok(Some(fp.clone())),
    );
    assert_eq!(report.exit_code(true), 0);
    for row in &report.recipes {
        let recipe = input.frames[&row.portable_recipe_key]
            .recipe
            .as_ref()
            .unwrap();
        let g = Group::new(recipe, &input.blobs).unwrap();
        let rs = crate::requests::root(&input.blobs, row.root_hash.unwrap().0).unwrap();
        let pixel = row.stages.iter().find(|s| s.stage == "ps").unwrap();
        let bytes = crate::requests::blob(&input.blobs, pixel.shader_hash.0).unwrap();
        let native = g.options(&rs, ShaderStage::Fragment).unwrap();
        assert!(native.native_fragment.is_some());
        let needs_indices = routed_keys.contains(&row.portable_recipe_key);
        assert_eq!(native.geometry_tessellation_emulation, needs_indices);
        assert_eq!(
            native.metal_function_name.as_deref(),
            needs_indices.then_some(ROUTED_FRAGMENT_ENTRY)
        );
        assert_eq!(
            pixel.metal_entry.as_deref() == Some(ROUTED_FRAGMENT_ENTRY),
            needs_indices
        );
        let request = CompileRequest::new(bytes, Some(&rs), &native).stage(ShaderStage::Fragment);
        assert_eq!(pixel.request_key, Some(Key(request.cache_key(""))));
        let mut legacy = native.clone();
        legacy.native_fragment = None;
        legacy.geometry_tessellation_emulation = false;
        legacy.metal_function_name = None;
        let reference = CompileRequest::new(bytes, Some(&rs), &legacy).stage(ShaderStage::Fragment);
        assert_ne!(pixel.request_key, pixel.reference_request_key);
        assert_eq!(
            pixel.reference_request_key,
            Some(Key(reference.cache_key("")))
        );
        assert_eq!(
            pixel.mixed_stage_key,
            Some(Key(group_stage_key(
                row.mixed_group_key.unwrap().0,
                reference.cache_key(&fp)
            )))
        );
    }
}
