//! Exercise the real recipe cache independently of render pipeline creation.
#![cfg(target_os = "macos")]

use dxil_metal::*;

fn signed(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    dxbc::sign_container(&mut v).unwrap();
    v
}

fn pipeline(policy: CompilerPolicy) -> ShaderPipeline {
    ShaderPipeline::with_policy(
        CacheConfig {
            disk_dir: None,
            memory_limit_bytes: 1 << 23,
        },
        BackendKind::InProcess,
        policy,
    )
    .unwrap()
}

#[test]
fn mesh_group_obeys_policy_before_loading_any_partner() {
    if !converter_available() || !spirv_metal::metal_toolchain_supports_4_0() {
        assert!(
            std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none(),
            "needs MSC and Metal tools"
        );
        eprintln!("skipping mesh policy test without MSC and Metal tools");
        return;
    }
    let a = signed(include_bytes!(
        "../../d3d12-metal/tests/fixtures/mesh.as.dxil"
    ));
    let m = signed(include_bytes!(
        "../../d3d12-metal/tests/fixtures/mesh.ms.dxil"
    ));
    let p = signed(include_bytes!(
        "../../d3d12-metal/tests/fixtures/mesh.ps.dxil"
    ));
    let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(&a).unwrap());
    let opts = CompileOptions::default();
    let a = CompileRequest::new(&a, Some(&root), &opts);
    let m = CompileRequest::new(&m, Some(&root), &opts);
    let p = CompileRequest::new(&p, Some(&root), &opts);
    let decline = || Err(Error::Unsupported("test renderer state".into()));

    let reference = pipeline(CompilerPolicy::Msc);
    let group = reference
        .compile_mesh(1, Some(&a), &m, Some(&p), || panic!("MSC preflight"))
        .unwrap();
    assert_eq!(group.mesh.key, reference.compile(&m).unwrap().key);
    assert_eq!(
        group.amplification.unwrap().key,
        reference.compile(&a).unwrap().key
    );
    assert_eq!(group.pixel.unwrap().key, reference.compile(&p).unwrap().key);

    let mixed = pipeline(CompilerPolicy::PreferNative);
    let fallback = mixed
        .compile_mesh(1, Some(&a), &m, Some(&p), decline)
        .unwrap();
    assert_eq!(fallback.mesh.producer, ShaderProducer::Msc);
    assert_eq!(
        fallback.amplification.unwrap().producer,
        ShaderProducer::Msc
    );
    assert_eq!(fallback.pixel.unwrap().producer, ShaderProducer::Msc);
    assert_ne!(fallback.mesh.key, mixed.compile(&m).unwrap().key);
    let hit = cache::run_cache_only(|| {
        mixed.compile_mesh(1, Some(&a), &m, Some(&p), || {
            panic!("cached reference preflight")
        })
    })
    .unwrap();
    assert_eq!(hit.mesh.key, fallback.mesh.key);
    let other = mixed
        .compile_mesh(2, Some(&a), &m, Some(&p), decline)
        .unwrap();
    assert_ne!(other.mesh.key, fallback.mesh.key);
    let stats = mixed.stats();
    // Three reference builds, one standalone mesh and three new recipe keys.
    assert_eq!((stats.compiles, stats.stage_reuses), (3, 4));
    assert_eq!((stats.native_probes, stats.native_probe_hits), (3, 3));
    assert!(matches!(
        mixed.compile_mesh(3, None, &m, Some(&p), decline),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        mixed.compile_mesh(4, Some(&a), &m, Some(&m.stage(ShaderStage::Mesh)), decline),
        Err(Error::StageMismatch { .. })
    ));
    let no_root = CompileRequest::new(p.dxil, None, &opts);
    assert!(matches!(
        mixed.compile_mesh(5, Some(&a), &m, Some(&no_root), decline),
        Err(Error::InvalidInput(_))
    ));

    let strict = pipeline(CompilerPolicy::Native);
    assert_eq!(
        strict
            .compile_mesh(1, Some(&a), &m, Some(&p), decline)
            .unwrap_err(),
        decline().unwrap_err()
    );
    assert_eq!(strict.stats().compiles, 0);
}

#[test]
fn native_group_rechecks_linkage_on_hits_and_never_switches_abi() {
    if !spirv_metal::metal_toolchain_supports_4_0() || !converter_available() {
        assert!(
            std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none(),
            "needs MSC and Metal tools"
        );
        return;
    }
    let root = RootSignature::new_deferred(
        RootSignatureDesc::from_blob(include_bytes!(
            "../../d3d12-metal/tests/fixtures/mesh.as.dxil"
        ))
        .unwrap(),
    );
    let opts = CompileOptions::default();
    let a = CompileRequest::new(
        include_bytes!("../../d3d12-metal/tests/fixtures/mesh.as.dxil"),
        Some(&root),
        &opts,
    );
    let m = CompileRequest::new(
        include_bytes!("../../d3d12-metal/tests/fixtures/mesh.ms.dxil"),
        Some(&root),
        &opts,
    );
    let p = CompileRequest::new(
        include_bytes!("../../d3d12-metal/tests/fixtures/mesh.ps.dxil"),
        Some(&root),
        &opts,
    );
    for policy in [CompilerPolicy::Native, CompilerPolicy::PreferNative] {
        let pipe = pipeline(policy);
        let group = pipe
            .compile_mesh(17, Some(&a), &m, Some(&p), || Ok(()))
            .unwrap();
        for shader in [
            group.amplification.unwrap(),
            group.mesh,
            group.pixel.unwrap(),
        ] {
            assert_eq!(shader.producer, ShaderProducer::NativeDxil);
        }
        let before = pipe.stats();
        let empty_name = CompileOptions {
            metal_function_name: Some(String::new()),
            ..Default::default()
        };
        let bad_mesh = CompileRequest {
            options: &empty_name,
            ..m
        };
        let err = cache::run_cache_only(|| {
            pipe.compile_mesh(17, Some(&a), &bad_mesh, Some(&p), || Ok(()))
        })
        .unwrap_err();
        assert!(
            matches!(err, Error::InvalidInput(ref e) if e.contains("empty mesh group Metal entry"))
        );
        let invalid = || {
            Err(Error::InvalidInput(
                "cache must recheck renderer state".into(),
            ))
        };
        assert_eq!(
            cache::run_cache_only(|| pipe.compile_mesh(17, Some(&a), &m, Some(&p), invalid))
                .unwrap_err(),
            invalid().unwrap_err(),
        );
        assert_eq!(pipe.stats().compiles, before.compiles);
        let named = CompileOptions {
            metal_function_name: Some("requested_mesh".into()),
            ..Default::default()
        };
        let renamed = CompileRequest {
            options: &named,
            ..m
        };
        let group = pipe
            .compile_mesh(17, Some(&a), &renamed, Some(&p), || Ok(()))
            .unwrap();
        let cached = cache::run_cache_only(|| {
            pipe.compile_mesh(17, Some(&a), &renamed, Some(&p), || Ok(()))
        })
        .unwrap();
        assert_eq!(group.mesh.key, cached.mesh.key);
        assert_eq!(cached.mesh.reflection.function_name, "requested_mesh");
    }
    let a = CompileRequest::new(
        include_bytes!("../../d3d12-metal/tests/fixtures/mesh_unbounded.as.dxil"),
        Some(&root),
        &opts,
    );
    let m = CompileRequest::new(
        include_bytes!("../../d3d12-metal/tests/fixtures/mesh_gather.ms.dxil"),
        Some(&root),
        &opts,
    );
    let p = CompileRequest::new(
        include_bytes!("../../d3d12-metal/tests/fixtures/mesh_shade.ps.dxil"),
        Some(&root),
        &opts,
    );
    let strict = pipeline(CompilerPolicy::Native);
    let err = strict
        .compile_mesh(23, Some(&a), &m, Some(&p), || Ok(()))
        .unwrap_err();
    assert!(
        matches!(err, Error::Unsupported(ref s) if s.contains("1024")),
        "{err:?}"
    );
    assert!(matches!(
        pipeline(CompilerPolicy::PreferNative).compile_mesh(23, Some(&a), &m, Some(&p), || Err(Error::InvalidInput("bad state".into()))),
        Err(Error::InvalidInput(s)) if s == "bad state"
    ));
}
