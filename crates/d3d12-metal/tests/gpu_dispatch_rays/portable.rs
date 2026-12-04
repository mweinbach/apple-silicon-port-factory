use super::*;
use d3d12_metal::rt::d3d::AabbsDesc;
use d3d12_metal::rt::pipeline::{DxilLibraryDesc, ExportSpec, HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE};

const PROCEDURAL: &[u8] = include_bytes!("../fixtures/procedural.lib.dxil");

fn procedural_state(any_hit: &str) -> StateObjectDesc {
    let mut global = global_rs().desc().clone();
    global.parameters.truncate(2);
    let local = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        parameters: vec![RootParameter {
            kind: RootParameterKind::Constants { shader_register: 0, register_space: 1, num_32bit_values: 1 },
            visibility: 0,
        }],
        static_samplers: vec![],
        flags: dxil_metal::root_signature::flags::LOCAL_ROOT_SIGNATURE,
    });
    let mut state = StateObjectDesc {
        ty: STATE_OBJECT_TYPE_RAYTRACING_PIPELINE,
        global_rs: Some(RootSignature::new_deferred(global)),
        shader_config: Some(ShaderConfig { MaxPayloadSizeInBytes: 4, MaxAttributeSizeInBytes: 8 }),
        pipeline_config: Some(PipelineConfig { MaxTraceRecursionDepth: 1, Flags: 0 }),
        ..Default::default()
    };
    state
        .add_dxil_library(&DxilLibraryDesc {
            dxil: signed(PROCEDURAL).into(),
            exports: [
                ("Ray", "Shoot"),
                ("Miss", "Miss"),
                ("Intersect", "Intersect"),
                ("Filter", any_hit),
                ("Shade", "Shade"),
            ]
            .into_iter()
            .map(|(alias, target)| ExportSpec {
                name: alias.into(),
                export_to_rename: Some(target.into()),
                flags: 0,
            })
            .collect(),
        })
        .unwrap();
    state.hit_groups.insert(
        "Group".into(),
        HitGroupDesc {
            export: "Group".into(),
            hit_group_type: HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE,
            any_hit: Some("Filter".into()),
            closest_hit: Some("Shade".into()),
            intersection: Some("Intersect".into()),
        },
    );
    state.export_local_rs.insert("Group".into(), local);
    state
}

// Both controls are eligible in exploratory mixed builds. A selected build
// can approve just one recipe and must preserve both choices on replay.
fn run_procedural(archive_only: bool) -> String {
    let policy = dxil_metal::CompilerPolicy::from_env().unwrap();
    run_with_producers(archive_only, [policy != dxil_metal::CompilerPolicy::Msc; 2])
}

fn run_with_producers(archive_only: bool, native: [bool; 2]) -> String {
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let bounds = shared(bytes_of(&[0f32, 0., 0., 1., 1., 1.]));
    let inputs = Inputs::Bottom {
        flags: build_flags::PREFER_FAST_TRACE,
        geometries: vec![Geometry::Aabbs {
            flags: 0,
            desc: AabbsDesc { AABBCount: 1, Start: bounds.gpuAddress(), Stride: 24 },
        }],
    };
    let scene = build_scene(&alloc, &mut list, inputs, vec![bounds]);
    let mut keys = Vec::new();
    let variants = [("Accept", 0x8011_1141u32), ("Reject", 0xdead_beef)];
    for ((entry, expected), native) in variants.into_iter().zip(native) {
        let create = || StateObject::new(procedural_state(entry));
        let so =
            if archive_only { dxil_metal::pso_cache::run_archive_only(create) } else { create() }.unwrap();
        let pipeline = so.pipeline.as_ref().unwrap();
        assert_eq!(pipeline.producer, if native { "native-dxil" } else { "msc-reference" });
        assert!(!pipeline.compiler_fingerprint.is_empty());
        assert_eq!(pipeline.shader_keys.len(), if native { 1 } else { 7 });
        keys.push((pipeline.recipe_key, pipeline.cache_key, pipeline.shader_keys.clone()));
        let mut table = [0u8; 768];
        for (offset, name) in [(0, "Ray"), (256, "Miss"), (512, "Group")] {
            table[offset..offset + 32].copy_from_slice(so.shader_identifier(name).unwrap().as_bytes());
        }
        table[544..548].copy_from_slice(&0x8000_0000u32.to_le_bytes());
        let sbt = shared(&table);
        let base = sbt.gpuAddress();
        let out = shared(&[0xcc; 256]);
        list.begin(&alloc).unwrap();
        list.set_raytracing_pipeline(so.clone());
        list.compute_root.set_root_signature(so.desc.global_rs.clone().unwrap()).unwrap();
        list.compute_root.set_descriptor(0, scene.tlas_va).unwrap();
        list.compute_root.set_descriptor(1, out.gpuAddress()).unwrap();
        list.dispatch_rays(&DispatchRaysDesc {
            RayGenerationShaderRecord: VaRange { StartAddress: base, SizeInBytes: 32 },
            MissShaderTable: VaRangeAndStride {
                StartAddress: base + 256,
                SizeInBytes: 32,
                StrideInBytes: 32,
            },
            HitGroupTable: VaRangeAndStride { StartAddress: base + 512, SizeInBytes: 64, StrideInBytes: 64 },
            Width: 1,
            Height: 1,
            Depth: 1,
            ..Default::default()
        })
        .unwrap();
        submit_and_wait(&mut list);
        if native {
            unsafe { so.check_dispatch_status().unwrap() };
        }
        let words = unsafe { std::slice::from_raw_parts(out.contents().as_ptr().cast::<u32>(), 64) };
        assert_eq!(words[0], expected, "{entry} procedural ray");
        assert!(words[1..].iter().all(|&w| w == 0xcccc_cccc), "guard region changed");
    }
    assert_ne!(keys[0].0, keys[1].0);
    assert_ne!(keys[0].1, keys[1].1);
    if native.iter().any(|&n| n) {
        assert_ne!(keys[0].2, keys[1].2);
    } else {
        assert_eq!(keys[0].2[..6], keys[1].2[..6]);
        assert_ne!(keys[0].2[6], keys[1].2[6]);
    }
    // Logical and conversion keys must also match a fresh rebuild. Device
    // keys additionally fingerprint the exact bytes emitted by that build.
    format!("{:?}", keys.iter().map(|(recipe, _, shaders)| (recipe, shaders)).collect::<Vec<_>>())
}

#[test]
fn fused_procedural_dispatch() {
    if ready() {
        run_procedural(false);
    }
}

#[test]
fn rejects_invalid_and_cross_library_fusion_before_conversion() {
    if dxil_metal::BackendKind::from_env() == Some(dxil_metal::BackendKind::CacheOnly)
        || dxil_metal::ray::require_reference().is_err()
    {
        return;
    }
    let opts = dxil_metal::CompileOptions {
        hit_group_type: Some(1),
        ray_tracing: Some(procedural_state("Accept").ray_tracing_config()),
        ..Default::default()
    };
    let err = |lib: &[u8], name: &str| {
        dxil_metal::compile_combined_hit_group(
            Some((PROCEDURAL, "Intersect")),
            Some((lib, name)),
            None,
            None,
            &opts,
        )
        .unwrap_err()
        .to_string()
    };
    assert!(err(PROCEDURAL, "Shade").contains("AnyHit"));
    assert!(err(PROCEDURAL, "absent").contains("absent"));
    assert!(err(LIB_DXIL, "AnyHitRejectPrim1").contains("Cross-library DXR fusion"));
}

#[cfg(target_os = "macos")]
#[path = "roundtrip.rs"]
mod roundtrip;

#[cfg(target_os = "macos")]
#[path = "selection.rs"]
mod selection;
