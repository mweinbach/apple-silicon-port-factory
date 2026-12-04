//! Geometry has different object entry names on the two compilers. Verify
//! the complete group decision independently of device archive creation.
#![cfg(target_os = "macos")]

use dxil_metal::*;

fn signed(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    dxbc::sign_container(&mut bytes).unwrap();
    bytes
}

#[test]
fn group_key_includes_both_abis_and_the_recipe() {
    let opts = CompileOptions::default();
    let named = CompileOptions {
        metal_function_name: Some("object".into()),
        ..Default::default()
    };
    let key = |a: &CompileOptions, b: &CompileOptions, recipe| {
        let stage = StageVariants {
            reference: CompileRequest::new(b"program", None, a),
            native_options: b,
        };
        LinkedStages {
            vertex: stage,
            geometry: Some(stage),
            tessellation: None,
            pixel: None,
        }
        .mixed_key(recipe, "compiler")
        .unwrap()
    };
    let k = key(&opts, &opts, 1);
    assert_ne!(k, key(&named, &opts, 1));
    assert_ne!(k, key(&opts, &named, 1));
    assert_ne!(k, key(&opts, &opts, 2));
}

#[test]
#[ignore = "requires Xcode Metal tools and the reference converter"]
fn geometry_selects_both_stages_and_recovers_the_route_without_conversion() {
    use native_dxil::geometry::{MESH_ENTRY, OBJECT_ENTRY};
    let pipe = ShaderPipeline::with_policy(
        CacheConfig {
            disk_dir: None,
            memory_limit_bytes: 1 << 25,
        },
        BackendKind::InProcess,
        CompilerPolicy::PreferNative,
    )
    .unwrap();
    let vs = signed(include_bytes!("fixtures/geometry/VS.dxil"));
    let gs = signed(include_bytes!("fixtures/geometry/Triangles.dxil"));
    let root = RootSignature::new_deferred(RootSignatureDesc {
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
    });
    let g = CompileOptions {
        geometry_tessellation_emulation: true,
        ..Default::default()
    };
    let v = CompileOptions {
        stage_in_mode: StageInMode::SeparateFunction,
        input_topology: Some(InputTopology::Triangle),
        ..g.clone()
    };
    let nv = CompileOptions {
        metal_function_name: Some(OBJECT_ENTRY.into()),
        ..v.clone()
    };
    let ng = CompileOptions {
        metal_function_name: Some(MESH_ENTRY.into()),
        ..g.clone()
    };
    let stages = LinkedStages {
        vertex: StageVariants {
            reference: CompileRequest::new(&vs, Some(&root), &v),
            native_options: &nv,
        },
        geometry: Some(StageVariants {
            reference: CompileRequest::new(&gs, Some(&root), &g),
            native_options: &ng,
        }),
        tessellation: None,
        pixel: None,
    };
    let (a, layout) = pipe
        .compile_emulated_graphics(1, &stages, || Ok(7))
        .unwrap();
    assert_eq!(layout, Some(7));
    assert!(a.iter().all(|s| s.producer == ShaderProducer::NativeDxil));
    assert_eq!(a.vertex.function_name, OBJECT_ENTRY);
    assert_eq!(a.geometry.as_ref().unwrap().function_name, MESH_ENTRY);
    let (b, layout) = pipe
        .compile_emulated_graphics::<()>(2, &stages, || Err(Error::Unsupported("state".into())))
        .unwrap();
    assert!(layout.is_none());
    assert!(b.iter().all(|s| s.producer == ShaderProducer::Msc));
    assert_ne!(a.vertex.key, b.vertex.key);

    // Changing only the unused ABI changes every lookup key, but none of
    // the build inputs. Changing the chosen ABI must still check its target.
    let other_reference = CompileOptions {
        metal_function_name: Some("another_reference".into()),
        ..v.clone()
    };
    let other_native = CompileOptions {
        min_macos: Some("26.0".into()),
        ..nv.clone()
    };
    let variants = |reference, native_options| LinkedStages {
        vertex: StageVariants {
            reference: CompileRequest::new(&vs, Some(&root), reference),
            native_options,
        },
        geometry: stages.geometry,
        tessellation: None,
        pixel: None,
    };
    let (aa, _) = pipe
        .compile_emulated_graphics(1, &variants(&other_reference, &nv), || Ok(()))
        .unwrap();
    let changed = variants(&v, &other_native);
    let (bb, _) = pipe
        .compile_emulated_graphics::<()>(2, &changed, || Err(Error::Unsupported("state".into())))
        .unwrap();
    for (old, new) in a.iter().zip(aa.iter()).chain(b.iter().zip(bb.iter())) {
        assert_ne!(old.key, new.key);
        assert_eq!(old.producer, new.producer);
        assert_eq!(old.metallib, new.metallib);
    }
    assert_eq!((pipe.stats().compiles, pipe.stats().stage_reuses), (4, 4));
    assert!(matches!(
        pipe.compile_emulated_graphics(1, &changed, || Ok(())),
        Err(Error::InvalidInput(reason)) if reason.contains("targets macOS")
    ));

    let mut layout = [("POSITION", 16, 0), ("TAG", 42, 8), ("SHIFT", 16, 12)]
        .map(|(name, format, offset)| InputElement {
            semantic_name: name.into(),
            semantic_index: 0,
            format,
            input_slot: 0,
            aligned_byte_offset: offset,
            input_slot_class: 0,
            instance_data_step_rate: 0,
        });
    let before = pipe.stats();
    let input = pipe.stage_in(&b.vertex, &layout, &v).unwrap();
    let other = pipe.stage_in(&bb.vertex, &layout, &v).unwrap();
    assert_ne!(input.key, other.key);
    assert_eq!(input.metallib, other.metallib);
    layout[2].aligned_byte_offset = 16;
    assert_ne!(pipe.stage_in(&bb.vertex, &layout, &v).unwrap().key, other.key);
    assert_eq!(pipe.stats().compiles - before.compiles, 2);
    assert_eq!(pipe.stats().stage_reuses - before.stage_reuses, 1);
    assert!(matches!(
        pipe.compile_emulated_graphics::<()>(3, &stages, || Err(Error::InvalidInput(
            "bad link".into()
        ))),
        Err(Error::InvalidInput(_))
    ));
    cache::run_cache_only(|| {
        let (aa, layout) = pipe
            .compile_emulated_graphics(1, &stages, || Ok(8))
            .unwrap();
        assert_eq!(layout, Some(8));
        assert_eq!(aa.vertex.key, a.vertex.key);
        let (bb, layout) = pipe
            .compile_emulated_graphics::<()>(2, &stages, || {
                panic!("reference replay must skip native preflight")
            })
            .unwrap();
        assert!(layout.is_none());
        assert_eq!(bb.vertex.key, b.vertex.key);
        assert!(pipe
            .compile_emulated_graphics::<()>(4, &stages, || panic!(
                "cache miss must skip preflight"
            ))
            .is_err());
        assert!(pipe
            .compile_emulated_graphics::<()>(1, &stages, || Err(Error::InvalidInput(
                "bad layout".into()
            )))
            .is_err());
    });
}
