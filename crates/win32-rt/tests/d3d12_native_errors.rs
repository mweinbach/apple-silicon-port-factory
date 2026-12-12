//! Exercise the guest-visible COM slots, including their ARM64 ABI wrappers.
//! Isolate process-wide compiler, device and command stream settings per run.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

#[path = "d3d12_native_errors/com.rs"]
mod com;
#[path = "d3d12_native_errors/compute.rs"]
mod compute;
#[path = "d3d12_native_errors/dsv.rs"]
mod dsv;
#[path = "d3d12_native_errors/rays.rs"]
mod rays;

use dxil_metal::CompilerPolicy;
use std::{
    env, fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const CHILD: &str = "PORT_TEST_NATIVE_CHILD";

#[test]
fn native_guest_errors() {
    if let Some(namespace) = env::var_os(CHILD) {
        let cs = win32_rt::d3d12::cs::enabled();
        assert_eq!(cs, env::var("AW2_D3D_CS").unwrap() == "1");
        com::race_last_release();
        compute::run();
        let pipeline = dxil_metal::ShaderPipeline::global().unwrap();
        if pipeline.policy() == CompilerPolicy::PreferNative {
            compute::mixed();
        }
        if d3d12_metal::rt::enabled() {
            rays::run(false);
            rays::run(true);
        } else {
            eprintln!("skipping DXR cases (requires Metal ray tracing)");
        }
        if env::var_os("PORT_D3D12_TRACE_RECIPES").is_some() {
            assert_eq!(pipeline.policy(), CompilerPolicy::Native, "DSV trace child skipped");
        }
        if pipeline.policy() == CompilerPolicy::Native {
            dsv::run();
            compute::image_handoff::run();
        }
        let stats = pipeline.stats();
        let backend = env::var("PORT_SHADER_BACKEND").unwrap();
        eprintln!(
            "guest COM {:?} {backend}, CS={cs}, worker={}, compiles={}, disk_hits={}",
            pipeline.policy(),
            env::var("PORT_ASYNC_COMMIT").unwrap(),
            stats.compiles,
            stats.disk_hits
        );
        if backend == "cache-only" {
            assert!(!dxil_metal::converter_available() && !dxil_metal::dxilconv::available());
            assert_eq!(stats.compiles, 0);
            assert!(stats.disk_hits > 0);
        } else {
            assert!(stats.compiles > 0);
            fs::write(namespace, pipeline.converter_fingerprint()).unwrap();
        }
        return;
    }
    if d3d12_metal::metal::device().is_none() || !dxil_metal::spirv_metal::metal_toolchain_supports_4_0() {
        assert!(
            env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none(),
            "requires Metal 4 device and tools"
        );
        eprintln!("skipping guest shader error tests (requires Metal 4 device and tools)");
        return;
    }
    let root = env::temp_dir().join(format!(
        "pf-guest-errors-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    exercise(&root.join("native"), false);
    if CompilerPolicy::from_env().unwrap() != CompilerPolicy::Native && dxil_metal::converter_available() {
        // Approve the exact recipes recorded above. The extra root in mixed()
        // stays on MSC. The cache-only child gets neither selection nor compiler.
        let manifest =
            d3d12_metal::metal::pso_manifest::PsoManifest::load(root.join("native/recipes")).unwrap();
        assert!(!manifest.entries.is_empty());
        let base = dxil_metal::native::compiler_fingerprint(CompilerPolicy::PreferNative).unwrap();
        let mut selection = format!("port-shader-selection-v1\ncompiler {base}\n");
        for e in manifest.entries {
            selection.push_str(&format!("native {:032x}\n", e.key));
        }
        fs::write(root.join("selection"), selection).unwrap();
        exercise(&root.join("selected"), true);
    } else {
        eprintln!("skipping mixed producer cases (requires MSC)");
    }
    fs::remove_dir_all(root).unwrap();
}

fn exercise(root: &Path, selected: bool) {
    fs::create_dir(root).unwrap();
    let namespace = root.join("namespace");
    for (backend, cs, worker) in [
        ("inprocess", "1", "1"),
        ("cache-only", "0", "0"),
        ("cache-only", "1", "0"),
        ("cache-only", "0", "1"),
    ] {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "native_guest_errors",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(CHILD, &namespace)
        .env("PORT_HEADLESS", "1")
        .env("AW2_D3D_CS", cs)
        .env("PORT_ASYNC_COMMIT", worker)
        .env("AW2_SUBMIT_COALESCE", worker)
        .env("PORT_FENCE_SIGNAL_COALESCE", worker)
        .env("AW2_RAYTRACING", "1")
        .env("PORT_SHADER_BACKEND", backend)
        .env("PORT_SHADER_CACHE", root.join("shaders"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_PSO_CACHE", root.join("psos"))
        .env("PORT_PSO_MANIFEST", root.join("recipes"))
        .env("PORT_SHADER_MANIFEST", root.join("requests"))
        .env_remove("PORT_D3D12_TRACE_RECIPES")
        .env_remove("PORT_D3D12_TRACE_INDEXED")
        .env("PORT_D3D12_DSV_TRACE", cs)
        .env_remove("PORT_SHADER_SELECTION")
        .env_remove("AW2_SHADER_FINGERPRINT")
        .env_remove("PORT_SHADER_FINGERPRINT");
        if !selected || backend == "cache-only" {
            cmd.env("METAL_IRCONVERTER_DYLIB", root.join("absent.dylib"));
        }
        if backend == "cache-only" {
            if !selected {
                cmd.env("PORT_D3D12_TRACE_RECIPES", dsv::compatible_recipe(root))
                    .env("PORT_D3D12_TRACE_INDEXED", dsv::indexed_probe());
            }
            cmd.env_remove("PORT_SHADER_COMPILER")
                .env("PORT_SHADER_FINGERPRINT", fs::read_to_string(&namespace).unwrap());
        } else if selected {
            cmd.env("PORT_SHADER_COMPILER", "prefer-native")
                .env("PORT_SHADER_SELECTION", root.with_file_name("selection"));
        } else {
            cmd.env("PORT_SHADER_COMPILER", "native");
        }
        // Bound even the blocking SetEventOnCompletion(NULL), queue teardown
        // and CS barriers. A deadlock must fail the test instead of hanging CI.
        let mut child = cmd.spawn().unwrap();
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "{backend} CS={cs} worker={worker}: {status}");
                break;
            }
            if start.elapsed() > Duration::from_secs(120) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("guest wait timed out, {backend} CS={cs} worker={worker}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
