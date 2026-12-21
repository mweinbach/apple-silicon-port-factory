//! Exercise actual host conversion, helper negotiation and a fresh cache-only
//! player with no command-line tools. The authored program has one empty group.
#![cfg(target_os = "macos")]

use dxil_metal::{
    dxbc, BackendKind, CacheConfig, CompileOptions, CompileRequest, CompilerPolicy, Error,
    RootSignatureDesc, ShaderPipeline, ShaderProducer, ShaderStage, StageInfo,
};
use std::{path::Path, process::Command};

fn empty_compute() -> Vec<u8> {
    // cs_5_0, length, dcl_thread_group 4 8 1, ret
    let stream: Vec<u8> = [0x50050u32, 7, 0x0400009b, 4, 8, 1, 0x0100003e]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    dxbc::build_container(&[(*b"SHEX", &stream)])
}

fn exercise(dir: &Path, kind: BackendKind) -> (String, u128, Vec<u8>) {
    let cfg = CacheConfig {
        disk_dir: Some(dir.to_owned()),
        memory_limit_bytes: 1 << 20,
    };
    let p = ShaderPipeline::with_backend(cfg.clone(), kind).expect("open native pipeline");
    assert_eq!(p.policy(), CompilerPolicy::Native);
    assert_eq!(p.backend(), kind);
    assert!(!dxil_metal::converter_available());
    assert!(!dxil_metal::dxilconv::available());
    let ns = p.converter_fingerprint();
    assert_eq!(
        CompilerPolicy::from_namespace(ns),
        Some(CompilerPolicy::Native)
    );
    let root = p
        .root_signature(&RootSignatureDesc::covering(&[]).to_blob())
        .unwrap();
    let bytes = empty_compute();
    let opts = CompileOptions {
        min_macos: Some("26.0.0".into()),
        ..Default::default()
    };
    let req = CompileRequest::new(&bytes, Some(&root), &opts).stage(ShaderStage::Compute);
    let explicit = req.entry_point("main");
    assert_eq!(req.cache_key(ns), explicit.cache_key(ns));
    let s = p
        .compile(if kind == BackendKind::CacheOnly {
            &req
        } else {
            &explicit
        })
        .unwrap();
    assert_eq!(s.producer, ShaderProducer::NativeDxbc);
    assert_eq!(
        s.native_bindings,
        Some(dxil_metal::native::NativeBindings::Dxbc(vec![]))
    );
    assert_eq!(s.key, req.cache_key(ns));
    assert!(s.metallib.starts_with(b"MTLB"));
    assert_eq!(
        s.reflection.info,
        StageInfo::Compute {
            threadgroup_size: [4, 8, 1]
        }
    );
    assert_eq!(*p.compile(&req).unwrap(), *s);
    assert!(matches!(
        p.compile(&req.stage(ShaderStage::Fragment)),
        Err(Error::StageMismatch { .. })
    ));
    assert!(matches!(
        p.compile(&req.entry_point("")),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        p.stage_in(&s, &[], &opts),
        Err(Error::Unsupported(_))
    ));
    if kind == BackendKind::CacheOnly {
        assert_eq!(p.stats().disk_hits, 1);
        let other = CompileOptions {
            metal_function_name: Some("another".into()),
            ..opts.clone()
        };
        assert!(matches!(
            p.compile(&CompileRequest::new(&bytes, Some(&root), &other)),
            Err(Error::Load(_))
        ));
        assert_eq!(p.stats().compiles, 0);
        assert!(ShaderPipeline::with_policy(cfg, kind, CompilerPolicy::PreferNative).is_err());
    } else {
        assert_eq!(p.stats().compiles, 1);
        // Deliberately unsupported options cannot escape to either reference converter.
        let other = CompileOptions {
            geometry_tessellation_emulation: true,
            ..opts.clone()
        };
        assert!(matches!(
            p.compile(&CompileRequest::new(&bytes, Some(&root), &other)),
            Err(Error::Unsupported(_))
        ));
    }
    (ns.to_owned(), s.key, s.metallib.clone())
}

#[test]
fn strict_native_round_trip() {
    if let Some(dir) = std::env::var_os("PORT_TEST_NATIVE_CHILD") {
        let dir = Path::new(&dir);
        match std::env::var("PORT_SHADER_BACKEND").as_deref() {
            Ok("cache-only") => {
                exercise(&dir.join("local"), BackendKind::CacheOnly);
            }
            _ => {
                let auto = ShaderPipeline::new(CacheConfig {
                    disk_dir: Some(dir.join("auto")),
                    memory_limit_bytes: 1 << 20,
                }).expect("auto should discover the native worker");
                assert_eq!(auto.policy(), CompilerPolicy::Native);
                assert_eq!(auto.backend(), BackendKind::Helper);
                let a = exercise(&dir.join("local"), BackendKind::InProcess);
                let b = exercise(&dir.join("worker"), BackendKind::Helper);
                assert_eq!(a, b);
            }
        }
        return;
    }
    if !dxil_metal::spirv_metal::metal_toolchain_supports_4_0() {
        assert!(
            std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none(),
            "Metal 4 tools required"
        );
        eprintln!("skipping native host build, no Metal 4 tools");
        return;
    }
    let dir = std::env::temp_dir().join(format!("native-pipeline-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for player in [false, true] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "strict_native_round_trip", "--nocapture"])
            .env("PORT_TEST_NATIVE_CHILD", &dir)
            .env_remove("PORT_SHADER_COMPILER")
            .env("METAL_IRCONVERTER_DYLIB", dir.join("missing-msc"))
            .env("AW2_DXILCONV", dir.join("missing-dxilconv"))
            .env("PORT_SHADER_TARGET", "macos-26.0")
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADERD", env!("CARGO_BIN_EXE_dxil-metald"))
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("AW2_SHADER_FINGERPRINT")
            .env_remove("PORT_SHADER_BACKEND")
            .env_remove("AW2_SHADER_BACKEND");
        if player {
            child
                .env("PORT_SHADER_BACKEND", "cache-only")
                .env("PATH", dir.join("no-tools"))
                .env("PORT_SHADERD", dir.join("no-worker"))
                .env("PORT_SHADER_TARGET", "not-a-build-target");
        }
        assert!(child.status().unwrap().success(), "player={player}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
