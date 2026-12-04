//! The same original DXIL is approved in one pipeline and left on MSC in
//! another. A new process must reproduce both choices from artifacts alone.
#![cfg(target_os = "macos")]
use dxil_metal::*;
use std::{fs, path::Path, process::Command};

fn sampler_root() -> RootSignatureDesc {
    let params = [
        RootParameterKind::DescriptorTable(vec![DescriptorRange {
            range_type: DescriptorRangeType::Srv,
            num_descriptors: 1,
            base_shader_register: 0,
            register_space: 0,
            flags: 0,
            offset_in_descriptors_from_table_start: 0,
        }]),
        RootParameterKind::Descriptor(
            RootDescriptorKind::Uav,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
    ];
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        parameters: params
            .into_iter()
            .map(|kind| RootParameter {
                kind,
                visibility: 0,
            })
            .collect(),
        static_samplers: [1, 0]
            .map(|shader_register| StaticSampler {
                shader_register,
                ..Default::default()
            })
            .to_vec(),
    }
}

fn signed(raw: &[u8]) -> Vec<u8> {
    let mut bytes = raw.to_vec();
    let checksum = hash::dxbc_checksum(&bytes[20..]);
    bytes[4..20].copy_from_slice(&checksum);
    bytes
}

fn exercise(dir: &Path, backend: BackendKind) -> String {
    let config = CacheConfig {
        disk_dir: Some(dir.into()),
        memory_limit_bytes: 1 << 22,
    };
    let p = ShaderPipeline::with_backend(config, backend).unwrap();
    assert_eq!(p.policy(), CompilerPolicy::PreferNative);
    let recorded = dir.join("requests");
    if backend != BackendKind::CacheOnly {
        p.set_manifest(Some(std::sync::Arc::new(
            manifest::ManifestWriter::open(&recorded).unwrap(),
        )));
    }
    let root = p.root_signature(&sampler_root().to_blob()).unwrap();
    let bytes = signed(include_bytes!("fixtures/static_samplers.cs.dxil"));
    let opts = CompileOptions::default();
    let req = CompileRequest::new(&bytes, Some(&root), &opts);
    let native = p.compile_compute(1, &req).unwrap();
    let reference = p.compile_compute(2, &req).unwrap();
    assert_eq!(native.producer, ShaderProducer::NativeDxil);
    assert_eq!(reference.producer, ShaderProducer::Msc);
    assert!(reference.native_bindings.is_none());
    let Some(native::NativeBindings::Dxil(bindings)) = &native.native_bindings else {
        panic!("native artifact lost its binding requirements");
    };
    assert!(bindings.iter().any(|b| b.sampled));
    assert!(bindings.iter().any(|b| b.write));
    assert_ne!(native.key, reference.key);
    assert!(native.metallib.starts_with(b"MTLB") && reference.metallib.starts_with(b"MTLB"));
    // Standalone stage requests cannot infer a pipeline approval.
    assert_eq!(p.compile(&req).unwrap().producer, ShaderProducer::Msc);
    let vertex = signed(include_bytes!("fixtures/entry_v2.vs.dxil"));
    let vs = CompileRequest::new(&vertex, Some(&root), &opts);
    let pair = p
        .compile_graphics(3, &vs, None, || panic!("unselected layout"))
        .unwrap();
    assert_eq!(pair.0.producer, ShaderProducer::Msc);
    if backend == BackendKind::CacheOnly {
        assert!(!converter_available() && !dxilconv::available());
        assert!(matches!(p.compile_compute(4, &req), Err(Error::Load(_))));
        assert_eq!(p.stats().compiles, 0);
    } else {
        // A required native pipeline cannot silently downgrade.
        assert!(matches!(
            p.compile_compute(1, &req.local_root_signature(&root)),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            p.compile_graphics(1, &vs, None, || Err(Error::Unsupported("layout".into()))),
            Err(Error::Unsupported(_))
        ));
        cache::run_cache_only(|| {
            assert!(!converter_available() && !dxilconv::available());
            assert_eq!(p.compile_compute(1, &req).unwrap().key, native.key);
        });
    }
    // Both builders and the new cache-only process must agree on the only
    // standalone request. The unselected VS was used solely in a linked pair.
    let rows = manifest::Manifest::load_strict(&recorded).unwrap();
    assert_eq!(rows.entries.len(), 1);
    assert_eq!(rows.dxil(&rows.entries[0]).unwrap(), bytes);
    p.converter_fingerprint().to_owned()
}

#[test]
fn recipe_decisions_survive_packaging() {
    if let Some(dir) = std::env::var_os("PORT_TEST_SELECTION_ROOT") {
        let dir = Path::new(&dir);
        match std::env::var("PORT_TEST_SELECTION_MODE").unwrap().as_str() {
            "build" => {
                let a = exercise(&dir.join("local"), BackendKind::InProcess);
                let b = exercise(&dir.join("helper"), BackendKind::Helper);
                assert_eq!(a, b);
                fs::write(dir.join("namespace"), a).unwrap();
            }
            "read" => {
                assert_eq!(
                    exercise(&dir.join("helper"), BackendKind::CacheOnly),
                    fs::read_to_string(dir.join("namespace")).unwrap()
                );
            }
            "stale" => {
                let cfg = CacheConfig {
                    disk_dir: Some(dir.join("local")),
                    memory_limit_bytes: 0,
                };
                let err = ShaderPipeline::new(cfg)
                    .err()
                    .expect("must reject stale selection even with a populated cache");
                assert!(err.to_string().contains("selection targets"), "{err}");
            }
            _ => unreachable!(),
        }
        return;
    }
    if !spirv_metal::metal_toolchain_supports_4_0() || !converter_available() {
        assert!(
            std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none(),
            "requires Metal 4 tools and MSC"
        );
        eprintln!("skipping mixed comparison without Metal tools or MSC");
        return;
    }
    let dir = std::env::temp_dir().join(format!("shader-selection-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let base = native::compiler_fingerprint(CompilerPolicy::PreferNative).unwrap();
    let list = dir.join("selection");
    let write = |id: &str| {
        fs::write(
            &list,
            format!(
                "port-shader-selection-v1\ncompiler {id}\nnative {:032x}\n",
                1
            ),
        )
        .unwrap()
    };
    write(&base);
    for mode in ["build", "stale", "read"] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "recipe_decisions_survive_packaging",
                "--nocapture",
            ])
            .env("PORT_TEST_SELECTION_ROOT", &dir)
            .env("PORT_TEST_SELECTION_MODE", mode)
            .env("PORT_SHADER_COMPILER", "prefer-native")
            .env("PORT_SHADER_SELECTION", &list)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADERD", env!("CARGO_BIN_EXE_dxil-metald"))
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("AW2_SHADER_FINGERPRINT")
            .env_remove("PORT_SHADER_BACKEND")
            .env_remove("AW2_SHADER_BACKEND");
        if mode == "stale" {
            assert_ne!(fs::read_to_string(dir.join("namespace")).unwrap(), base);
            write(&format!("pf2-mixed-{:032x}", 0));
        } else if mode == "read" {
            fs::remove_file(&list).unwrap();
            child
                .env_remove("PORT_SHADER_SELECTION")
                .env("PORT_SHADER_BACKEND", "cache-only")
                .env("PATH", dir.join("no-tools"))
                .env("PORT_SHADERD", dir.join("no-worker"));
        }
        assert!(child.status().unwrap().success(), "mode={mode}");
    }
    fs::remove_dir_all(dir).unwrap();
}
