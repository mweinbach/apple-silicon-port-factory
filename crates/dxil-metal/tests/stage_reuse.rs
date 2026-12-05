//! Mixed build reuse through both production backends and fresh strict readers.
#![cfg(target_os = "macos")]

use dxil_metal::*;
use std::{fs, path::Path, process::Command, sync::Arc};

fn signed(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    dxbc::sign_container(&mut bytes).unwrap();
    bytes
}

fn same_payload(a: &CompiledShader, b: &CompiledShader) {
    assert_ne!(a.key, b.key);
    let mut renamed = a.clone();
    renamed.key = b.key;
    assert_eq!(&renamed, b);
}

// Run only inside the dedicated selected subprocess, with no live builds.
fn with_broken_selection<T>(f: impl FnOnce() -> T) -> T {
    let file = std::env::var_os("PORT_SHADER_SELECTION").unwrap();
    let contents = fs::read(&file).unwrap();
    fs::write(&file, "invalid selection").unwrap();
    let result = f();
    fs::write(file, contents).unwrap();
    result
}

fn ray_dispatch(pipe: &ShaderPipeline, selected: bool, replay: bool) {
    let base = CompileOptions {
        ray_tracing: Some(RayTracingConfig {
            ray_generation_mode: 1, // visible function, as in an indirect dispatch
            ..Default::default()
        }),
        ..Default::default()
    };
    if selected && pipe.helper().is_some() {
        // Local DXR tool negotiation is lazy on the worker path. Bad host
        // configuration must not poison the exact recipe or shared build.
        let failed =
            with_broken_selection(|| pipe.compile_ray_dispatch(100, &base, || unreachable!()));
        assert!(matches!(failed, Err(Error::Load(ref s)) if s.contains("local compiler setup")));
    }
    let before = pipe.stats();
    let dispatch = |id| {
        let result = pipe
            .compile_ray_dispatch(id, &base, || {
                assert!(!selected && !replay);
                Err(Error::Unsupported("test reference state".into()))
            })
            .unwrap();
        let ray::Dispatch::Reference(shader) = result else {
            panic!("unexpected native ray link")
        };
        assert_eq!(shader.producer, ShaderProducer::Msc);
        shader
    };
    same_payload(&dispatch(100), &dispatch(101));
    assert_eq!(pipe.stats().compiles - before.compiles, u64::from(!replay));
    assert_eq!(
        pipe.stats().stage_reuses - before.stage_reuses,
        u64::from(!replay)
    );
    cache::run_cache_only(|| {
        assert!(matches!(
            pipe.compile_ray_dispatch(102, &base, || unreachable!()),
            Err(Error::Load(_))
        ));
    });
    if selected && !replay {
        // A different dispatch configuration needs a fresh synthesis. The
        // pipeline already negotiated its tools and immutable selection.
        let list = std::path::PathBuf::from(std::env::var_os("PORT_SHADER_SELECTION").unwrap());
        let hidden = list.with_extension("hidden");
        fs::rename(&list, &hidden).unwrap();
        let mut other = base;
        other
            .ray_tracing
            .as_mut()
            .unwrap()
            .max_attribute_size_in_bytes = 16;
        let result = pipe.compile_ray_dispatch(103, &other, || unreachable!());
        fs::rename(&hidden, &list).unwrap();
        assert!(matches!(result, Ok(ray::Dispatch::Reference(_))));
        assert_eq!(pipe.stats().compiles - before.compiles, 2);
    }
}

fn reject_worker_change(dir: &Path, change: &str, reason: &str) {
    use std::os::unix::fs::PermissionsExt;
    let worker = dir.join("changed-worker");
    fs::write(
        &worker,
        format!("#!/bin/sh\n{change}\nexec \"$PORT_SHADERD\"\n"),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let err = ShaderPipeline::with_helper(CacheConfig::memory_only(), &worker, 1)
        .err()
        .expect("accepted a worker that changed host policy");
    assert!(
        matches!(err, Error::Helper(ref e) if e.contains(reason)),
        "{err}"
    );
}

fn exercise(dir: &Path, backend: BackendKind, selected: bool) -> String {
    let replay = backend == BackendKind::CacheOnly;
    let cfg = CacheConfig {
        disk_dir: Some(dir.into()),
        memory_limit_bytes: 16 << 20,
    };
    let pipe = ShaderPipeline::with_backend(cfg.clone(), backend).unwrap();
    let fp = pipe.converter_fingerprint();
    let root = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 1,
        parameters: vec![RootParameter {
            visibility: 0,
            kind: RootParameterKind::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 4,
            },
        }],
        static_samplers: vec![],
    });
    let vertex = signed(include_bytes!(
        "../../d3d12-metal/tests/fixtures/linked.vs.dxil"
    ));
    let pixel = signed(include_bytes!(
        "../../d3d12-metal/tests/fixtures/linked.ps.dxil"
    ));
    let options = CompileOptions::default();
    let vs = CompileRequest::new(&vertex, Some(&root), &options);
    let ps = CompileRequest::new(&pixel, Some(&root), &options);

    // Standalone manifest prewarm can precede or follow PSO replay.
    let standalone_vs = pipe.compile(&vs).unwrap();
    assert_eq!(standalone_vs.producer, ShaderProducer::Msc);
    let group = |id: u128| {
        let native = id % 2 == 1;
        let (v, p) = pipe
            .compile_graphics(id, &vs, Some(&ps), || {
                if native {
                    Ok(())
                } else {
                    assert!(!selected && !replay);
                    Err(Error::Unsupported("test renderer state".into()))
                }
            })
            .unwrap();
        let p = p.unwrap();
        let group = cache::graphics_group_key(id, fp, &vs, Some(&ps));
        for (s, req) in [(&v, vs), (&p, ps)] {
            assert_eq!(s.key, cache::group_stage_key(group, req.cache_key(fp)));
            assert_eq!(
                s.producer,
                if native {
                    ShaderProducer::NativeDxil
                } else {
                    ShaderProducer::Msc
                }
            );
            assert_eq!(s.native_bindings.is_some(), native);
            assert!(pipe.cache().entry_path(s.key).unwrap().is_file());
        }
        (v, p)
    };
    let groups = std::thread::scope(|scope| {
        let jobs: Vec<_> = (1..=6).map(|id| scope.spawn(move || group(id))).collect();
        jobs.into_iter()
            .map(|job| job.join().unwrap())
            .collect::<Vec<_>>()
    });
    for (a, b) in groups.iter().zip(&groups[2..]) {
        same_payload(&a.0, &b.0);
        same_payload(&a.1, &b.1);
    }
    same_payload(&groups[1].0, &standalone_vs);
    let manifest = dir.join("standalone");
    if !replay {
        pipe.set_manifest(Some(Arc::new(
            manifest::ManifestWriter::open(&manifest).unwrap(),
        )));
    }
    same_payload(&groups[1].1, &pipe.compile(&ps).unwrap());
    pipe.set_manifest(None);
    let recorded = manifest::Manifest::load_strict(&manifest).unwrap();
    assert_eq!(recorded.entries.len(), 1);
    assert_eq!(recorded.entries[0].key, ps.cache_key(""));
    assert!(matches!(
        pipe.compile(&ps.stage(ShaderStage::Vertex)),
        Err(Error::StageMismatch { .. })
    ));
    let stats = pipe.stats();
    if replay {
        assert_eq!(
            (
                stats.disk_hits,
                stats.compiles,
                stats.stage_reuses,
                stats.native_probes,
                stats.native_probe_hits
            ),
            (14, 0, 0, 0, 0)
        );
        assert!(
            !converter_available() && !dxilconv::available() && helper::find_helper().is_none()
        );
        assert!(ShaderPipeline::with_backend(cfg.clone(), BackendKind::Helper).is_err());
        assert!(ShaderPipeline::with_backend(cfg, BackendKind::InProcess).is_err());
    } else {
        assert_eq!(
            (
                stats.compiles,
                stats.stage_reuses,
                stats.native_probes,
                stats.native_probe_hits
            ),
            (4, 10, 2, if selected { 4 } else { 10 })
        );
        assert_eq!(stats.disk_hits, 0);
        assert_eq!(stats.memory_hits, 1);
    }
    cache::run_cache_only(|| {
        assert!(helper::find_helper().is_none());
        assert!(native::compiler_fingerprint(CompilerPolicy::PreferNative).is_err());
        assert!(!spirv_metal::metal_toolchain_supports_4_0());
        if !replay {
            // A temporary first lookup cannot select the process-wide build
            // backend. Explicit strict readers can use this already named cache.
            assert!(ShaderPipeline::global().is_err());
            assert!(ShaderPipeline::stats_if_initialized().is_none());
            let strict = ShaderPipeline::new(pipe.cache().config().clone()).unwrap();
            assert_eq!(strict.backend(), BackendKind::CacheOnly);
            assert_eq!(strict.compile(&vs).unwrap().key, standalone_vs.key);
        }
        assert!(matches!(
            pipe.compile_graphics(99, &vs, Some(&ps), || unreachable!()),
            Err(Error::Load(_))
        ));
        assert!(matches!(
            pipe.compile_graphics(1, &vs, Some(&ps), || Err(Error::InvalidInput(
                "layout".into()
            ))),
            Err(Error::InvalidInput(_))
        ));
    });
    if let Some(worker) = pipe.helper() {
        // Prove reuse independently of the host counters. Both producers
        // can supply new exact groups with no worker alive. Changing actual
        // options must start a replacement and produce the requested entry.
        for _ in 0..worker.workers() {
            assert!(matches!(worker.crash_one_worker(), Error::Helper(_)));
        }
        same_payload(&groups[0].0, &group(7).0);
        same_payload(&groups[1].1, &group(8).1);
        assert_eq!(worker.workers(), 0);
        assert_eq!(pipe.stats().stage_reuses, stats.stage_reuses + 4);
        let other = CompileOptions {
            metal_function_name: Some("other_fragment".into()),
            ..options.clone()
        };
        let request = CompileRequest {
            options: &other,
            ..ps
        };
        if selected {
            let failed = with_broken_selection(|| pipe.compile(&request));
            assert!(
                matches!(failed, Err(Error::Helper(ref s)) if s.contains("replacement worker"))
            );
            assert_eq!(worker.workers(), 0);
        }
        let s = pipe.compile(&request).unwrap();
        assert_eq!(s.function_name, "other_fragment");
        assert_eq!(worker.workers(), 1);
    }
    ray_dispatch(&pipe, selected, replay);

    // Change only the observable color lanes. Both exact groups change.
    // Only the native fragment compiler consumes that projection.
    let mut colors = [None; 8];
    colors[0] = Some(FragmentTarget {
        component: FragmentComponent::Float,
        width: 1,
        mask: 1,
    });
    let projected = CompileOptions {
        native_fragment: Some(colors.into()),
        ..options.clone()
    };
    let pixel = CompileRequest {
        options: &projected,
        ..ps
    };
    let before = pipe.stats();
    let (v, p) = pipe
        .compile_graphics(1, &vs, Some(&pixel), || Ok(()))
        .unwrap();
    same_payload(&groups[0].0, &v);
    let p = p.unwrap();
    assert_ne!(p.key, groups[0].1.key);
    assert!(
        matches!(&p.reflection.info, StageInfo::LinkedFragment { outputs, .. } if outputs.colors == colors)
    );
    let (v, p) = pipe
        .compile_graphics(2, &vs, Some(&pixel), || {
            Err(Error::Unsupported("test renderer state".into()))
        })
        .unwrap();
    same_payload(&groups[1].0, &v);
    same_payload(&groups[1].1, &p.unwrap());
    assert_eq!(pipe.stats().compiles - before.compiles, u64::from(!replay));
    assert_eq!(
        pipe.stats().stage_reuses - before.stage_reuses,
        if replay { 0 } else { 3 }
    );

    // A forced reference group can legitimately target a different minimum.
    // Its success never suppresses exploratory standalone target validation.
    if !selected && !replay {
        let other = CompileOptions {
            min_macos: Some("26.0".into()),
            ..options.clone()
        };
        let v = CompileRequest {
            options: &other,
            ..vs
        };
        let (s, _) = pipe
            .compile_graphics(20, &v, None, || Err(Error::Unsupported("layout".into())))
            .unwrap();
        assert_eq!(s.producer, ShaderProducer::Msc);
        assert!(
            matches!(pipe.compile(&v), Err(Error::InvalidInput(reason)) if reason.contains("targets macOS"))
        );

        // A declined import is reusable, but a malformed partner still
        // rejects the whole group before either stage gets a new artifact.
        let separate = CompileOptions {
            stage_in_mode: StageInMode::SeparateFunction,
            ..options.clone()
        };
        let v = CompileRequest {
            options: &separate,
            ..vs
        };
        let before = pipe.stats();
        for id in [30, 31] {
            let (s, _) = pipe.compile_graphics(id, &v, Some(&ps), || Ok(())).unwrap();
            assert_eq!(s.producer, ShaderProducer::Msc);
        }
        assert_eq!(pipe.stats().native_probes - before.native_probes, 1);
        assert_eq!(pipe.stats().native_probe_hits - before.native_probe_hits, 3);
        assert_eq!(pipe.stats().compiles - before.compiles, 1);
        assert_eq!(pipe.stats().stage_reuses - before.stage_reuses, 3);
        assert!(matches!(
            pipe.compile_graphics(32, &v, Some(&ps.entry_point("")), || Ok(())),
            Err(Error::InvalidInput(_))
        ));
        assert_eq!(pipe.stats().stage_reuses - before.stage_reuses, 3);
    }
    if replay {
        // Every other alias still exists. An exact player must nevertheless miss.
        fs::remove_file(pipe.cache().entry_path(groups[0].0.key).unwrap()).unwrap();
        pipe.cache().clear_memory();
        assert!(matches!(
            pipe.compile_graphics(1, &vs, Some(&ps), || unreachable!()),
            Err(Error::Load(_))
        ));
        assert_eq!(group(3).0.key, groups[2].0.key);
        assert_eq!(pipe.stats().compiles, 0);
    }
    fp.to_owned()
}

#[test]
fn mixed_groups_reuse_only_approved_work() {
    if let Some(dir) = std::env::var_os("PORT_TEST_STAGE_REUSE") {
        let dir = Path::new(&dir);
        let selected = std::env::var_os("PORT_TEST_SELECTED").is_some();
        let read = BackendKind::from_env() == Some(BackendKind::CacheOnly);
        let a = exercise(
            &dir.join("local"),
            if read {
                BackendKind::CacheOnly
            } else {
                BackendKind::InProcess
            },
            selected,
        );
        let b = exercise(
            &dir.join("worker"),
            if read {
                BackendKind::CacheOnly
            } else {
                BackendKind::Helper
            },
            selected,
        );
        assert_eq!(a, b);
        if !read {
            let mismatch = "worker changed the requested recipe selection";
            if selected {
                reject_worker_change(dir, "unset PORT_SHADER_SELECTION", mismatch);
            } else {
                fs::write(dir.join("base"), &a).unwrap();
                reject_worker_change(
                    dir,
                    "export PORT_SHADER_TARGET=macos-26.0",
                    "worker reported macos-26.0",
                );
                fs::write(
                    dir.join("changed-worker.selection"),
                    format!("port-shader-selection-v1\ncompiler {a}\n"),
                )
                .unwrap();
                reject_worker_change(
                    dir,
                    "export PORT_SHADER_SELECTION=\"$0.selection\"",
                    mismatch,
                );
            }
        }
        return;
    }
    if !spirv_metal::metal_toolchain_supports_4_0() || !converter_available() {
        assert!(
            std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none(),
            "requires Metal 4 tools and MSC"
        );
        eprintln!("skipping mixed builds without Metal tools and MSC");
        return;
    }
    let root = std::env::temp_dir().join(format!("mixed-stage-reuse-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for selected in [false, true] {
        let dir = root.join(if selected { "selected" } else { "exploratory" });
        let list = root.join("selection");
        for read in [false, true] {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "mixed_groups_reuse_only_approved_work",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("PORT_TEST_STAGE_REUSE", &dir)
                .env("PORT_SHADER_CACHE_FALLBACK", "0")
                .env("PORT_SHADER_COMPILER", "prefer-native")
                .env("PORT_SHADER_TARGET", "macos-27.0")
                .env("PORT_SHADERD", env!("CARGO_BIN_EXE_dxil-metald"))
                .env("PORT_SHADERD_WORKERS", "2")
                .env_remove("PORT_SHADER_FINGERPRINT")
                .env_remove("AW2_SHADER_FINGERPRINT")
                .env_remove("PORT_SHADER_BACKEND")
                .env_remove("AW2_SHADER_BACKEND")
                .env_remove("PORT_SHADER_SELECTION")
                .env_remove("PORT_TEST_SELECTED");
            if selected {
                child.env("PORT_TEST_SELECTED", "1");
                if !read {
                    let base = fs::read_to_string(root.join("exploratory/base")).unwrap();
                    let mut text = format!("port-shader-selection-v1\ncompiler {base}\n");
                    for id in [1, 3, 5, 7] {
                        text.push_str(&format!("native {id:032x}\n"));
                    }
                    fs::write(&list, text).unwrap();
                    child.env("PORT_SHADER_SELECTION", &list);
                } else {
                    fs::remove_file(&list).unwrap();
                }
            }
            if read {
                child
                    .env("PORT_SHADER_BACKEND", "cache-only")
                    .env("PORT_SHADER_TARGET", "invalid-on-purpose")
                    .env("PATH", dir.join("no-tools"))
                    .env("METAL_IRCONVERTER_DYLIB", dir.join("no-converter"));
            }
            assert!(
                child.status().unwrap().success(),
                "selected={selected}, read={read}"
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}
