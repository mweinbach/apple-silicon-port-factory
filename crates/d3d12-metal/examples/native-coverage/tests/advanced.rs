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

pub fn recipes(c: &Capture) -> Vec<PsoRecipe> {
    vec![mesh(c, false), mesh(c, true), geometry(c)]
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
            assert_eq!(stage.request_key, Some(Key(v.native().cache_key(""))));
        }
        keys.push(expected);
    }
    assert_ne!(keys[0], keys[1]);
    assert_eq!(c.report().recipes[0].mixed_group_key, None);
}
