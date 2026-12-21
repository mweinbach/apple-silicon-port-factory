//! Separate processes prevent the capture device, in-memory PSOs, manifests
//! or developer tools from masking a missing portable dependency.
#![cfg(target_os = "macos")]

use d3d12_metal::metal::{pipeline::pso_cache, pso_manifest as replay};
use sm13_metal::*;
use dxil_metal::{
    hash::hash128,
    manifest::Manifest,
    native_sm13::artifact_key,
    precompiled::RECIPES,
    pso_cache::run_archive_only,
    pso_manifest::{
        blob_path, export_portable_manifests, PortablePsoManifest, PsoRecipe, RECORDS_FILE,
    },
    BackendKind, ShaderPipeline, ShaderStage,
};
use std::{env, fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const VS: &[u32] = &[0xfffe0101, 1, 0xc00f0000, 0x90e40002, 0xffff]; // mov oPos, v2
const PS: &[u32] = &[0xffff0101, 1, 0x800f0000, 0xa0e40003, 0xffff]; // mov r0, c3

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn vertex() -> Result<Shader, String> {
    Shader::compile(&bytes(VS), ShaderStage::Vertex, true)
}

fn pixel(opt: bool) -> Shader {
    Shader::compile(&bytes(PS), ShaderStage::Fragment, opt).unwrap()
}

// Indexed draw with an offset FLOAT2 in stream 5, separate alpha blending,
// partial color mask, scissor and a sparse external constant. Check every byte
// of the readback and ensure rejected draws leave the entire surface intact.
fn render(v: &Shader, p: &Shader, offset: u32) -> Result<Vec<u8>, String> {
    let mut c = [[0.; 4]; 4];
    c[3] = [1., 0., 1., 1.];
    let vs = Stage {
        shader: v,
        constants: vec![],
        textures: vec![],
    };
    let ps = Stage {
        shader: p,
        constants: p.translation().bindings.pack_constants(&c, &[], &[])?,
        textures: vec![],
    };
    let vertices = [0f32, -2., 2., 0., 0., 5., 2., 0., 0., -2., -5., 0.];
    let g = Geometry {
        strip: false,
        vertex_count: 3,
        indices: Some(vec![0, 1, 2]),
        attributes: vec![Attribute {
            register: 2,
            stream: 5,
            offset,
            format: 1,
        }],
        streams: vec![Stream {
            slot: 5,
            stride: 16,
            bytes: vertices.into_iter().flat_map(f32::to_le_bytes).collect(),
        }],
    };
    let raster = Raster {
        viewport: [0, 0, 4, 4],
        depth_range: [0., 1.],
        scissor: Some([1, 0, 4, 3]),
        cull: 1,
        write_mask: 13,
        blend: Some(Blend {
            rgb: [2, 1, 1],
            alpha: [2, 1, 1],
        }),
    };
    let initial = [4, 9, 12, 80].repeat(16);
    let mut pixels = initial.clone();
    let result = draw(
        &vs,
        &ps,
        &g,
        &raster,
        Target {
            width: 4,
            height: 4,
            format: 21,
            pixels: &mut pixels,
        },
    );
    if let Err(e) = result {
        assert_eq!(pixels, initial, "failed draw modified the target");
        return Err(e);
    }
    for (i, pixel) in pixels.chunks_exact(4).enumerate() {
        let expected = if i % 4 >= 1 && i / 4 < 3 {
            [255, 9, 255, 255]
        } else {
            [4, 9, 12, 80]
        };
        assert_eq!(pixel, expected, "pixel {i}");
    }
    Ok(pixels)
}

fn capture(base: &Path) {
    let v = vertex().unwrap();
    let p = pixel(true);
    let _created_only = pixel(false);
    assert!(!p.translation().msl.is_empty());
    let pixels = render(&v, &p, 4).unwrap();
    assert_eq!(render(&v, &p, 4).unwrap(), pixels);
    assert!(run_archive_only(|| render(&v, &p, 4))
        .unwrap_err()
        .contains("live"));
    assert_eq!(ShaderPipeline::backend_if_initialized(), None);
    // Simulate a clean live session that advanced its manifest ledger. The
    // exact same logical recipe still needs coverage for the portable inputs.
    let m = PortablePsoManifest::load(base.join("live").join(RECIPES)).unwrap();
    let cache = pso_cache().unwrap();
    assert!(cache.flush().unwrap().is_some());
    cache.mark_manifest_prewarmed(m.content_digest()).unwrap();
    fs::write(base.join("pixels"), pixels).unwrap();
}

fn build(base: &Path, dst: &Path) {
    let src = base.join("live");
    let recipes = dst.join(RECIPES);
    let copied = export_portable_manifests(&[src.join(RECIPES)], &recipes).unwrap();
    assert_eq!((copied.recipes_written, copied.blobs_copied), (1, 2));
    let stages = dst.join("manifest");
    assert_eq!(
        Manifest::export_portable(&[src.join("manifest")], &stages).unwrap(),
        (3, 2)
    );
    let pipe = ShaderPipeline::for_native_export(dst).unwrap();
    let m = PortablePsoManifest::load(recipes).unwrap();
    assert!(m.clean_tail);
    let PsoRecipe::Sm13 { state } = &m.entries[0].recipe else {
        panic!("expected an SM1–3 recipe")
    };
    assert_eq!(state.attributes[0].stream, 5);
    assert_eq!(state.attributes[0].stride, 16);
    state.prepare(&pipe, |h| m.read_blob(h)).unwrap();
    state
        .read(dst, pipe.converter_fingerprint(), |h| m.read_blob(h))
        .unwrap();
    let standalone = Manifest::load_strict(stages).unwrap();
    for e in &standalone.entries {
        e.compile_portable(&pipe, &standalone.input(e).unwrap())
            .unwrap();
    }
    assert_eq!(pipe.stats().compiles, 3);
    fs::write(
        base.join(dst.file_name().unwrap())
            .with_extension("namespace"),
        pipe.converter_fingerprint(),
    )
    .unwrap();
}

fn expect_failure(message: &str, want: &str) {
    eprintln!("expected rejection: {message}");
    assert!(message.contains(want), "expected {want:?} in {message:?}");
}

fn player(phase: &str, base: &Path, root: &Path) {
    sm13_metal::register_pso_hooks();
    let pipe = ShaderPipeline::global().unwrap();
    assert_eq!(pipe.backend(), BackendKind::CacheOnly);
    let recipes = [root.join(RECIPES)];
    let stages = [root.join("manifest")];
    match phase {
        "mobile-readback" | "mobile-wrong" => {
            let report = replay::verify_cache_hits_in_dir_with_shaders(
                &base.join("archives/mobile"),
                &[],
                &stages,
                1,
            )
            .unwrap();
            assert_eq!((report.pso_total, report.tier1_compiles), (0, 0));
            if phase == "mobile-readback" {
                assert!(report.passed());
                assert_eq!(report.tier1_hits, 3);
                // Packaging may inspect the iOS files. It cannot make them
                // executable on the build Mac.
                expect_failure(&vertex().err().unwrap(), "cannot run on MacOS");
            } else {
                assert!(!report.passed());
                assert_eq!(report.tier1_misses, 3);
            }
        }
        "missing" | "truncated" | "wrong-key" | "bad-library" | "ios" | "minimum" => {
            let want = match phase {
                "missing" => "missing precompiled library",
                "truncated" => "checksum mismatch",
                "wrong-key" => "key",
                "bad-library" => "library digest",
                "minimum" => "differs from requested",
                _ => "cannot run on MacOS",
            };
            expect_failure(&vertex().err().expect("invalid stage accepted"), want);
            // Even an existing, valid macOS archive cannot cover a missing
            // library. Standalone verification must report the same failure.
            let report = replay::verify_cache_hits_in_dir_with_shaders(
                &base.join("archives/device"),
                &recipes,
                &stages,
                1,
            )
            .unwrap();
            assert!(!report.passed());
            assert_eq!(
                (report.pso_misses, report.compiles, report.tier1_compiles),
                (1, 0, 0)
            );
            assert!(report.tier1_misses > 0);
        }
        "cold" => {
            let v = vertex().unwrap();
            let p = pixel(true);
            expect_failure(
                &run_archive_only(|| render(&v, &p, 4)).unwrap_err(),
                "archive-only cache miss",
            );
            assert_eq!(pso_cache().unwrap().stats().compiles, 0);
            assert_eq!(
                render(&v, &p, 4).unwrap(),
                fs::read(base.join("pixels")).unwrap()
            );
            assert_eq!(pso_cache().unwrap().stats().compiles, 1);
        }
        "repair" => {
            let cache = pso_cache().unwrap();
            let m = PortablePsoManifest::load(&recipes[0]).unwrap();
            assert!(cache.is_manifest_prewarmed(m.content_digest()));
            assert!(replay::warm_launch_prewarm_needed_in_cache(
                cache, &recipes, true, 1
            ));
            let report = replay::prewarm_selective_into_cache_with_progress(
                cache,
                &recipes,
                1,
                true,
                |_| {},
            )
            .unwrap();
            assert!(!report.skipped_warm);
            assert_eq!((report.pso_total, report.pso_failed), (1, 0));
        }
        "prepare" => {
            let report = replay::prewarm_into_cache(pso_cache().unwrap(), &recipes, 1).unwrap();
            eprintln!("prepare {report:?}");
            assert_eq!(
                (report.pso_total, report.pso_failed, report.pso_new_compiles),
                (1, 0, 1)
            );
            assert!(report.archive_written.is_some());
        }
        "verify" => {
            let dir = env::var_os("PORT_PSO_CACHE").unwrap();
            let report = replay::verify_cache_hits_in_dir_with_shaders(
                Path::new(&dir),
                &recipes,
                &stages,
                1,
            )
            .unwrap();
            eprintln!("verify {report:?}");
            assert!(report.passed());
            assert_eq!((report.archive_hits, report.tier1_hits), (1, 3));
            // The offline linker accepts public CompiledShader values. A
            // mismatched key must fail before any device pipeline lookup.
            let m = PortablePsoManifest::load(&recipes[0]).unwrap();
            let PsoRecipe::Sm13 { state } = &m.entries[0].recipe else {
                panic!("expected an SM1–3 recipe")
            };
            let [vs, ps] = state
                .read(root, pipe.converter_fingerprint(), |h| m.read_blob(h))
                .unwrap();
            let mut changed = (*vs).clone();
            changed.key ^= 1;
            expect_failure(
                &link_prepared(pso_cache().unwrap(), state, &changed, &ps).unwrap_err(),
                "request key",
            );
            let v = vertex().unwrap();
            let p = pixel(true);
            assert!(v.translation().msl.is_empty() && p.translation().msl.is_empty());
            assert_eq!(
                run_archive_only(|| render(&v, &p, 4)).unwrap(),
                fs::read(base.join("pixels")).unwrap()
            );
            expect_failure(&render(&v, &p, 0).unwrap_err(), "missing exact");
            expect_failure(&render(&v, &pixel(false), 4).unwrap_err(), "missing exact");
            expect_failure(
                &Shader::compile(&bytes(VS), ShaderStage::Vertex, false)
                    .err()
                    .unwrap(),
                "missing precompiled library",
            );
            let stats = pso_cache().unwrap().stats();
            assert_eq!((stats.archive_hits, stats.compiles), (1, 0));
            let warm = replay::prewarm_into_cache(pso_cache().unwrap(), &recipes, 1).unwrap();
            assert_eq!((warm.pso_indexed_skips, warm.pso_new_compiles), (1, 0));
        }
        "missing-recipe" | "torn-recipe" | "bad-blob" => {
            let want = match phase {
                "missing-recipe" => "missing exact",
                "torn-recipe" => "torn or corrupt",
                _ => "blob hash mismatch",
            };
            expect_failure(
                &render(&vertex().unwrap(), &pixel(true), 4).unwrap_err(),
                want,
            );
            let prepare = replay::prewarm_into_cache(pso_cache().unwrap(), &recipes, 1);
            if phase == "bad-blob" {
                assert_eq!(prepare.unwrap().pso_failed, 1);
            } else {
                assert!(prepare.is_err(), "accepted an unreadable capture");
            }
            assert_eq!(pso_cache().unwrap().stats().compiles, 0);
        }
        _ => panic!("unknown phase {phase}"),
    }
    assert_eq!(pipe.stats().compiles, 0);
    assert!(!base.join("tool-ran").exists());
}

fn child(base: &Path, phase: &str, pack: &str) {
    let root = base.join(pack);
    let mut cmd = Command::new(env::current_exe().unwrap());
    let dev_cache = match phase {
        "prepare" | "verify" => "device",
        "repair" => "live",
        _ => phase,
    };
    cmd.args([
        "--exact",
        "live_capture_to_fresh_player",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ])
    .env("PORT_SM13_TEST_PHASE", phase)
    .env("PORT_SM13_TEST_BASE", base)
    .env("HOME", base.join("home"))
    .env("TRANSLATOR_HOME", base.join("drive"))
    .env("PORT_SHADER_CACHE", &root)
    .env("PORT_SHADER_CACHE_FALLBACK", "0")
    .env("PORT_PSO_CACHE", base.join("archives").join(dev_cache))
    .env("PORT_SHADER_COMPILER", "native")
    .env("PORT_SHADER_MANIFEST", "0")
    .env("PORT_PSO_MANIFEST", "0")
    .env("METAL_IRCONVERTER_DYLIB", base.join("absent"))
    .env("MTL_DEBUG_LAYER", "1")
    // Shader validation can serialize a thin GPU image on macOS 27.3.
    // Exercise it on the cold draw. Archive checks need the normal container.
    .env(
        "MTL_SHADER_VALIDATION",
        if phase == "cold" { "1" } else { "0" },
    );
    for k in [
        "PORT_PSO_MANIFEST_FALLBACK",
        "PORT_SHADER_MANIFEST_FALLBACK",
        "PORT_SHADER_FINGERPRINT",
        "AW2_SHADER_FINGERPRINT",
        "PORT_SHADER_BACKEND",
        "AW2_SHADER_BACKEND",
        "PORT_SHADER_SELECTION",
        "PORT_SHADER_TARGET",
        "PORT_PRECOMPILED_IOS_STAGE_REPLAY",
        "PORT_METAL_PIPELINE_EXPORT",
    ] {
        cmd.env_remove(k);
    }
    match phase {
        "live" => {
            cmd.env("PORT_PSO_MANIFEST", root.join(RECIPES))
                .env("PORT_SHADER_MANIFEST", root.join("manifest"));
        }
        "build" => {
            cmd.env(
                "PORT_SHADER_TARGET",
                if pack == "ios" {
                    "ios-26.0"
                } else {
                    "macos-27.0"
                },
            );
        }
        _ => {
            cmd.env("PORT_SHADER_BACKEND", "cache-only")
                .env_remove("PORT_SHADER_COMPILER")
                .env(
                    "PORT_SHADER_FINGERPRINT",
                    fs::read_to_string(root.with_extension("namespace")).unwrap(),
                )
                .env("PATH", base.join("blocked"))
                .env("PORT_SHADERD", base.join("blocked/dxil-metald"));
        }
    }
    if phase == "minimum" {
        cmd.env("PORT_SHADER_TARGET", "macos-26.0");
    }
    if matches!(phase, "mobile-readback" | "mobile-wrong") {
        let target = if phase == "mobile-readback" {
            "ios-26.0"
        } else {
            "ios-simulator-26.0"
        };
        cmd.env("PORT_PRECOMPILED_IOS_STAGE_REPLAY", "1")
            .env("PORT_SHADER_TARGET", target);
    }
    eprintln!("SM1–3 {phase} ({pack})");
    assert!(
        cmd.status().unwrap().success(),
        "{phase} failed in {}",
        base.display()
    );
}

#[test]
#[ignore = "requires a physical Metal 4 GPU and macOS/iPhoneOS SDK Metal tools"]
fn live_capture_to_fresh_player() {
    if let Ok(phase) = env::var("PORT_SM13_TEST_PHASE") {
        let base = std::path::PathBuf::from(env::var_os("PORT_SM13_TEST_BASE").unwrap());
        let root = std::path::PathBuf::from(env::var_os("PORT_SHADER_CACHE").unwrap());
        match phase.as_str() {
            "live" => capture(&base),
            "build" => build(&base, &root),
            _ => player(&phase, &base, &root),
        }
        return;
    }
    let base = env::temp_dir().join(format!("sm13-draw-{}", std::process::id()));
    fs::create_dir(&base).unwrap();
    for dir in ["home", "drive", "blocked"] {
        fs::create_dir(base.join(dir)).unwrap();
    }
    for tool in ["xcrun", "metal", "metallib", "dxil-metald"] {
        let file = base.join("blocked").join(tool);
        fs::write(
            &file,
            b"#!/bin/sh\necho called > \"$PORT_SM13_TEST_BASE/tool-ran\"\nexit 99\n",
        )
        .unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let run = |phase| child(&base, phase, "mac");
    child(&base, "live", "live");
    run("build");
    child(&base, "build", "ios");
    let root = base.join("mac");
    // Only the PSO capture is available for this cold draw.
    fs::rename(root.join("manifest"), base.join("standalone")).unwrap();
    run("cold");
    fs::rename(base.join("standalone"), root.join("manifest")).unwrap();
    run("repair");
    run("prepare");
    run("verify");
    run("minimum");
    child(&base, "ios", "ios");
    child(&base, "mobile-readback", "ios");
    child(&base, "mobile-wrong", "ios");

    let ns = fs::read_to_string(root.with_extension("namespace")).unwrap();
    let file = |words, stage| {
        let hex = format!("{:032x}", artifact_key(&ns, &bytes(words), stage, true));
        root.join(&ns).join(&hex[..2]).join(format!("{hex}.aw2s"))
    };
    let vs = file(VS, ShaderStage::Vertex);
    let saved = fs::read(&vs).unwrap();
    fs::remove_file(&vs).unwrap();
    run("missing");
    fs::write(&vs, &saved[..saved.len() - 1]).unwrap();
    run("truncated");
    fs::copy(file(PS, ShaderStage::Fragment), &vs).unwrap();
    run("wrong-key");
    // Keep the outer checksum valid. The inner library evidence must still fail.
    let mut damaged = saved[..saved.len() - 16].to_vec();
    let at = damaged.windows(4).position(|w| w == b"MTLB").unwrap() + 32;
    damaged[at] ^= 1;
    damaged.extend_from_slice(&hash128(&damaged).to_le_bytes());
    fs::write(&vs, &damaged).unwrap();
    run("bad-library");
    assert!(fs::read(&vs).unwrap() == damaged);
    fs::write(vs, saved).unwrap();
    let records = root.join(RECIPES).join(RECORDS_FILE);
    let mut data = fs::read(&records).unwrap();
    fs::remove_file(&records).unwrap();
    run("missing-recipe");
    data.push(0);
    fs::write(&records, &data).unwrap();
    run("torn-recipe");
    data.pop();
    fs::write(records, data).unwrap();
    fs::write(
        blob_path(&root.join(RECIPES), hash128(&bytes(VS))),
        b"damaged",
    )
    .unwrap();
    run("bad-blob");
    fs::remove_dir_all(base).unwrap();
}
