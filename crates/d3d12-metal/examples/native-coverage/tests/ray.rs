use super::*;
use dxil_metal::{
    dxbc::ProgramKind,
    pso_manifest::ray::{HitGroupDesc, RayExport, RayStateRecipe},
    root_signature::{flags, RootParameter, RootParameterKind},
};

fn procedural(c: &Capture) -> RayStateRecipe {
    // Original public aliases, group imports and a distinct local root. The
    // fixture exercises graph inspection only and is never sent to a converter.
    let dxil_hash = c.signed(include_bytes!(
        "../../../tests/fixtures/procedural.lib.dxil"
    ));
    let mut local = RootSignatureDesc::covering(&[]);
    local.flags = flags::LOCAL_ROOT_SIGNATURE;
    local.parameters.push(RootParameter {
        visibility: 0,
        kind: RootParameterKind::Constants {
            shader_register: 0,
            register_space: 1,
            num_32bit_values: 1,
        },
    });
    let mut state = RayStateRecipe {
        ty: d3d12_metal::rt::pipeline::STATE_OBJECT_TYPE_RAYTRACING_PIPELINE,
        global_rs: Some(c.put(&RootSignatureDesc::covering(&[]).to_rts0())),
        ..Default::default()
    };
    state
        .export_local_rs
        .insert("Group".into(), c.put(&local.to_rts0()));
    for (alias, target, kind) in [
        ("Ray", "Shoot", ProgramKind::RayGeneration),
        ("Test", "Intersect", ProgramKind::Intersection),
        ("Filter", "Accept", ProgramKind::AnyHit),
        ("Color", "Shade", ProgramKind::ClosestHit),
    ] {
        state.exports.insert(
            alias.into(),
            RayExport {
                target_name: target.into(),
                kind,
                dxil_hash,
            },
        );
    }
    state.hit_groups.insert(
        "Group".into(),
        HitGroupDesc {
            export: "Group".into(),
            hit_group_type: 1,
            intersection: Some("Test".into()),
            any_hit: Some("Filter".into()),
            closest_hit: Some("Color".into()),
        },
    );
    state
}

fn ray(state: RayStateRecipe) -> PsoRecipe {
    PsoRecipe::Raytracing {
        state: Box::new(state),
    }
}

#[test]
fn records_all_ray_dependencies_without_native_credit() {
    let c = Capture::new();
    let mut state = procedural(&c);
    let first = frame(&ray(state.clone()));
    state.exports.get_mut("Filter").unwrap().target_name = "Reject".into();
    c.write(&[first, frame(&ray(state))]);
    let r = c.report();
    assert_eq!((r.exit_code(false), r.exit_code(true)), (0, 4));
    assert!(r.inventory_complete && !r.coverage_complete);
    assert_eq!(r.summary.verified_blobs, 3);
    assert_eq!(r.summary.distinct_groups, 2);
    assert_eq!(r.summary.distinct_shaders_by_profile["lib_6_3"], 1);
    assert_eq!(r.summary.by_kind["raytracing"].unsupported, 2);
    assert_eq!(r.summary.totals.translated, 0);
    for row in &r.recipes {
        assert_eq!(row.group_key, Some(row.portable_recipe_key));
        assert!(row.policy_key.is_none());
        assert_eq!(row.stages.len(), 4);
        assert!(row
            .stages
            .iter()
            .all(|s| s.export_name.is_some() && s.request_key.is_none() && s.producer.is_none()));
        let graph = serde_json::to_value(&row.ray_state).unwrap();
        assert!(graph["local_roots"]["Group"].is_string());
        assert_eq!(graph["reference_helpers"].as_array().unwrap().len(), 3);
        assert_eq!(graph["hit_groups"][0]["fused_intersection_any_hit"], true);
        assert_eq!(graph["hit_groups"][0]["any_hit"], "Filter");
        assert_eq!(row.linked_pso, Check::NotRun);
    }
}

#[test]
fn checks_original_ray_entries_local_roots_and_nested_versions() {
    let c = Capture::new();
    let mut state = procedural(&c);
    let valid = ray(state.clone());
    let mut unknown = encode_recipe(&valid);
    unknown[2] = 255;
    c.write(&[encode_framed_payload(&unknown), frame(&c.compute(false))]);
    let r = c.report();
    assert!(!r.inventory_complete);
    assert_eq!(r.summary.by_kind["raytracing"].unsupported, 1);
    assert_eq!(
        (r.summary.totals.unsupported, r.summary.totals.translated),
        (1, 1)
    );

    state.exports.get_mut("Filter").unwrap().target_name = "Missing".into();
    c.write(&[frame(&ray(state.clone()))]);
    let r = c.report();
    assert!(!r.inventory_complete);
    assert_eq!(r.summary.totals.invalid, 1);

    let h = state.export_local_rs["Group"];
    fs::write(blob_path(&c.0, h), b"corrupt local root").unwrap();
    c.write(&[frame(&valid)]);
    let r = c.report();
    assert_eq!(r.exit_code(false), 4);
    assert!(r.blob_errors[&Key(h)].contains("hash mismatch"));
    assert_eq!(r.summary.totals.invalid, 1);
}
