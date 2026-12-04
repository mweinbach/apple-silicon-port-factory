use super::*;
use dxil_metal::{
    dxbc::ProgramKind,
    pso_manifest::ray::{HitGroupDesc, RayExport, RayStateRecipe},
    root_signature::{flags, RootParameter, RootParameterKind},
};

fn procedural(c: &Capture) -> RayStateRecipe {
    // Original public aliases, group imports and a distinct local root. The
    // base graph leaves shader and pipeline configuration to its caller.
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
    state.flags = 1; // Outside the supported native state flags.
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

pub fn linked(c: &Capture) -> PsoRecipe {
    use dxil_metal::{
        pso_manifest::ray::{PipelineConfig, ShaderConfig},
        root_signature::{RootDescriptor, RootDescriptorKind},
    };
    let mut state = procedural(c);
    let mut global = RootSignatureDesc::covering(&[]);
    global.parameters = [RootDescriptorKind::Srv, RootDescriptorKind::Uav]
        .into_iter()
        .map(|kind| RootParameter {
            visibility: 0,
            kind: RootParameterKind::Descriptor(
                kind,
                RootDescriptor {
                    shader_register: 0,
                    register_space: 0,
                    flags: 0,
                },
            ),
        })
        .collect();
    global.flags = 0;
    state.global_rs = Some(c.put(&global.to_rts0()));
    state.shader_config = Some(ShaderConfig {
        MaxPayloadSizeInBytes: 4,
        MaxAttributeSizeInBytes: 8,
    });
    state.pipeline_config = Some(PipelineConfig {
        MaxTraceRecursionDepth: 1,
        Flags: 0,
    });
    let dxil_hash = state.exports["Ray"].dxil_hash;
    state.exports.insert(
        "Miss".into(),
        RayExport {
            target_name: "Miss".into(),
            kind: ProgramKind::Miss,
            dxil_hash,
        },
    );
    ray(state)
}

#[test]
fn complete_native_ray_state_is_one_request_including_fused_imports() {
    let c = Capture::new();
    let mut r = linked(&c);
    c.write(&[frame(&r)]);
    let report = c.report();
    report.print();
    assert_eq!(report.exit_code(true), 0);
    assert_eq!(report.summary.distinct_requests, 1);
    let row = &report.recipes[0];
    assert_eq!(row.translation, Check::Passed);
    assert_eq!(row.metallib, Check::NotRun);
    assert_eq!(row.policy_key, None);
    let graph = serde_json::to_value(&row.ray_state).unwrap();
    assert_eq!(
        graph["native"]["records"]["Group"],
        serde_json::json!(["Test", "Filter", "Color"])
    );
    assert_eq!(
        graph["native"]["metal_entry"],
        dxil_metal::native_dxil::ray::ENTRY
    );
    assert!(graph["native"]["msl_hash"].is_string());
    assert!(graph["native"]["artifact_key"].is_null());
    assert!(graph["mixed_dispatch_key"].is_null());

    let PsoRecipe::Raytracing { state } = &mut r else {
        unreachable!()
    };
    let manifest = dxil_metal::pso_manifest::PortablePsoManifest::load(&c.0).unwrap();
    let desc = d3d12_metal::metal::pso_manifest::restore_ray_state_inputs(state, |h| {
        manifest.read_blob(h)
    })
    .unwrap();
    let opts = CompileOptions {
        ray_tracing: Some(desc.ray_tracing_config()),
        ..Default::default()
    };
    let fp = format!("pf2-mixed-{:032x}", 1);
    let expected = dxil_metal::cache::ray_dispatch_key(row.portable_recipe_key.0, &fp, &opts);
    let mixed = inspect(Input::load(&c.0).unwrap(), Phase::Translate, Ok(Some(fp)));
    let graph = serde_json::to_value(&mixed.recipes[0].ray_state).unwrap();
    assert_eq!(graph["mixed_dispatch_key"], format!("{expected:032x}"));

    // A separately named, unused hit export is recorded but cannot earn
    // coverage from an existing record using the same original function.
    state
        .exports
        .insert("Unused".into(), state.exports["Color"].clone());
    c.write(&[frame(&r)]);
    let report = c.report();
    assert_eq!(report.summary.totals.translated, 0);
    assert_eq!(report.summary.totals.unsupported, 1);
    assert!(report.recipes[0]
        .blocker
        .as_ref()
        .unwrap()
        .detail
        .contains("Unused"));
}

#[test]
fn state_build_needs_exclusive_evidence_and_missing_configuration_is_invalid() {
    use crate::validate::Validator;
    use dxil_metal::pso_cache::PipelineCacheStats;

    let c = Capture::new();
    c.write(&[frame(&ray(procedural(&c)))]);
    let mut report = c.report();
    assert!(report.inventory_complete);
    assert_eq!(report.summary.totals.invalid, 1);
    assert_eq!(
        report.recipes[0].blocker.as_ref().unwrap().phase,
        Phase::Preflight
    );
    let mut validator = Validator::new(&mut report);
    let row = &mut report.recipes[0];
    let before = PipelineCacheStats::default();
    let built = PipelineCacheStats {
        compiles: 1,
        ..before
    };
    for after in [
        before,
        PipelineCacheStats {
            compiles: 2,
            ..before
        },
        PipelineCacheStats {
            memory_hits: 1,
            ..built
        },
        PipelineCacheStats {
            archive_hits: 1,
            ..built
        },
        PipelineCacheStats {
            failures: 1,
            ..built
        },
    ] {
        assert!(validator
            .record_direct_build(row, Key(1), before, after, "test")
            .is_err());
        assert_ne!(row.linked_pso, Check::Passed);
    }
}
