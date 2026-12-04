//! A Windows guest performs all GL assertions after WGL lookup. Each playback
//! uses a new runner process. Nothing from a previously opened device survives.
#![cfg(all(target_os = "macos", target_arch = "aarch64", feature = "cli"))]
use dxil_metal::{
    manifest::{Manifest, ManifestKind},
    pso_manifest::{export_portable_manifests, PortablePsoManifest, PsoRecipe},
};
use port_factory::json_output::{parse_json, JsonValue};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn guest(dir: &Path, case: u8) -> PathBuf {
    let exe = dir.join(format!("guest-{case}.exe"));
    let status = Command::new("zig")
        .args([
            "cc",
            "-target",
            "x86_64-windows-gnu",
            "-std=c11",
            "-O1",
            "-ffreestanding",
            "-fno-stack-protector",
            "-nostdlib",
            "-Wl,-e,mainCRTStartup",
            "-Wl,--subsystem,console",
        ])
        .arg(format!("-DCASE={case}"))
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/opengl/guest.c"))
        .args(["-lopengl32", "-lgdi32", "-lkernel32", "-o"])
        .arg(&exe)
        .env("ZIG_GLOBAL_CACHE_DIR", dir.join("zig"))
        .env("ZIG_LOCAL_CACHE_DIR", dir.join("zig-local"))
        .status()
        .expect("zig cc");
    assert!(status.success(), "building guest {case}");
    exe
}

fn runner(dir: &Path, exe: &Path, shaders: &str, pso: &str, sealed: bool) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_port-runner"));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("PORT_") || key.to_string_lossy().starts_with("AW2_") {
            cmd.env_remove(key);
        }
    }
    cmd.current_dir(dir)
        .arg("--pe")
        .arg(exe)
        .arg("--drive-c")
        .arg(dir.join("drive"))
        .args(["--timeout-secs", "120"])
        .env("PORT_HEADLESS", "1")
        // Keep guest WriteFile output on this invocation's pipe. Otherwise
        // non-interactive runs redirect both streams into a rotating log.
        .env("PORT_CHILD_STDIO", "1")
        // Only the two explicit preparation runs may create device archives
        // outside the live capture. Do not let launch-time prewarm mask misses.
        .env("PORT_PREWARM_SHADERS", "off")
        .env("PORT_PREWARM_SHADER_THREADS", "1")
        .env("AW2_NO_ACTIVATE", "1")
        .env("PORT_GL_PROGRAMMABLE", "1")
        .env("PORT_LOG_DIR", dir.join("logs"))
        .env("PORT_AOT_DIR", dir.join("aot"))
        .env("PORT_CONTROL_DIR", dir.join("control"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("MTL_SHADER_COMPILER_CACHE_DIR", dir.join("metal-cache"))
        .env("PORT_SHADER_CACHE", dir.join(shaders))
        .env("PORT_PSO_CACHE", dir.join(pso))
        .env("PORT_SHADER_MANIFEST", "off")
        .env("PORT_PSO_MANIFEST", "off")
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env("PORT_SHADER_COMPILER", "native")
        .env("PORT_SHADER_TARGET", "macos-27.0")
        .env("METAL_IRCONVERTER_DYLIB", dir.join("absent"))
        .env("MTL_DEBUG_LAYER", "1")
        .env("RUST_LOG", "info");
    if sealed {
        cmd.env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADERD", dir.join("absent"))
            .env("HOME", dir.join("home"))
            .env("CFFIXED_USER_HOME", dir.join("home"))
            .env("PATH", dir.join("empty"));
    }
    cmd
}

fn run(mut cmd: Command, markers: &[&str]) -> String {
    let result = cmd.output().expect("port-runner");
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        result.status.success() && !text.contains("WGL_FAIL"),
        "port-runner {:?} exited with {}\n{text}",
        cmd.get_args(),
        result.status
    );
    for marker in markers {
        assert!(
            text.contains(marker),
            "missing {marker} in {:?}\n{text}",
            cmd.get_args()
        );
    }
    for line in text
        .lines()
        .filter(|s| s.contains("WGL_") || s.contains("Metal API Validation Enabled"))
    {
        eprintln!("{line}");
    }
    String::from_utf8_lossy(&result.stdout).into_owned()
}

#[test]
#[ignore = "requires an Apple Metal 4 device, Xcode Metal tools and zig cc"]
fn programmable_wgl_guest_and_sealed_replay() {
    let root = std::env::temp_dir().join(format!("wgl-guest-{}", std::process::id()));
    let dir = root.as_path();
    fs::create_dir(dir).unwrap();
    for sub in [
        "drive",
        "logs",
        "aot",
        "control",
        "empty",
        "home",
        "cache",
        "metal-cache",
    ] {
        fs::create_dir(dir.join(sub)).unwrap();
    }
    let mut off = runner(dir, &guest(dir, 1), "unused", "unused-pso", false);
    off.env_remove("PORT_GL_PROGRAMMABLE")
        .env_remove("PORT_SHADER_COMPILER")
        .env_remove("PORT_SHADER_BACKEND")
        .env_remove("PORT_SHADER_TARGET");
    run(off, &["WGL_DEFAULT_OK", "WGL_FIXED_OK"]);
    let exe = guest(dir, 0);
    let stages = dir.join("stages");
    let recipes = dir.join("recipes");
    let mut capture = runner(dir, &exe, "live", "live-pso", false);
    // Opting in to WGL alone should leave the Direct3D producer policy alone.
    // The offline prewarm below explicitly selects the native producer.
    capture
        .env_remove("PORT_SHADER_COMPILER")
        .env("PORT_SHADER_MANIFEST", &stages)
        .env("PORT_PSO_MANIFEST", &recipes);
    let proof = [
        "WGL_DRAW_OK",
        "WGL_COMPUTE_OK",
        "WGL_FIXED_OK",
        "WGL_REPLAYABLE_OK",
    ];
    run(capture, &proof);

    // Export only original inputs. Recreate all libraries from scratch, then
    // build another device archive from those libraries with the tools absent.
    let sources = dir.join("portable-stages");
    let links = dir.join("portable-recipes");
    assert_eq!(
        Manifest::export_portable(&[stages], &sources).unwrap(),
        (5, 5)
    );
    let manifest = Manifest::load_strict(&sources).unwrap();
    for e in &manifest.entries {
        assert_eq!(e.kind, ManifestKind::OpenGl { optimize: true });
        assert!(manifest
            .input(e)
            .unwrap()
            .starts_with(b"#version 450 core\n"));
    }
    let export = export_portable_manifests(&[recipes], &links).unwrap();
    assert_eq!(export.recipes_written, 3);
    assert_eq!(export.blobs_copied, 4);
    let portable = PortablePsoManifest::load(&links).unwrap();
    assert_eq!(portable.inspect(true).opengl, 3);
    for e in &portable.entries {
        let PsoRecipe::OpenGl { state } = &e.recipe else {
            panic!("unexpected recipe")
        };
        for stage in state.entries() {
            assert!(manifest.entries.contains(&stage));
            assert_eq!(
                portable.read_blob(stage.dxil_hash).unwrap(),
                manifest.input(&stage).unwrap()
            );
        }
    }
    let prepare = |pso: &str, sealed: bool, include_stages: bool| {
        let mut cmd = runner(dir, &exe, "rebuilt", pso, sealed);
        cmd.env("PORT_PSO_MANIFEST", &links).args([
            "--prewarm-shaders",
            "--verify-pso-cache",
            "--prewarm-jobs",
            "1",
            "--json",
        ]);
        if include_stages {
            cmd.env("PORT_SHADER_MANIFEST", &sources);
        }
        let out = run(cmd, &[]);
        let report = parse_json(&out).unwrap_or_else(|e| panic!("{e}\n{out}"));
        let data = report.get("data").expect("prewarm results");
        let verify = data.get("verify").expect("archive verification");
        assert_eq!(
            verify.get("passed").and_then(JsonValue::as_bool),
            Some(true),
            "{out}"
        );
        for (field, count) in [
            ("pso_total", 3),
            ("pso_hits", 3),
            ("pso_misses", 0),
            ("compiles", 0),
            ("tier1_compiles", 0),
            ("tier1_misses", 0),
            ("tier1_hits", if include_stages { 5 } else { 0 }),
        ] {
            assert_eq!(
                verify.get(field).and_then(JsonValue::as_u64),
                Some(count),
                "{field}\n{out}"
            );
        }
        assert_eq!(
            data.get("tier1_new_compiles").and_then(JsonValue::as_u64),
            Some(if sealed { 0 } else { 5 }),
            "{out}"
        );
        eprintln!("{pso} verification {}", verify.to_json_compact());
    };
    prepare("offline-pso", false, true);
    run(
        runner(dir, &guest(dir, 2), "rebuilt", "cold", true),
        &["WGL_STAGE_MISS_OK"],
    );
    let mut cold = runner(dir, &guest(dir, 3), "rebuilt", "cold", true);
    cold.env("PORT_PSO_MANIFEST", &links);
    run(cold, &["WGL_ARCHIVE_MISS_OK"]);
    prepare("destination", true, false);
    run(
        runner(dir, &guest(dir, 4), "rebuilt", "destination", true),
        &proof,
    );
    fs::remove_dir_all(dir).unwrap();
}
