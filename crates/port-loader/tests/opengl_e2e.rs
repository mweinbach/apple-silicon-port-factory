//! A Windows guest performs all GL assertions after WGL lookup. Each playback
//! uses a new runner process. Nothing from a previously opened device survives.
#![cfg(all(target_os = "macos", target_arch = "aarch64", feature = "cli"))]
#[path = "shader_playback/package.rs"]
mod package;
mod shader_playback;

use dxil_metal::{
    manifest::{Manifest, ManifestKind},
    pso_manifest::{export_portable_manifests, PortablePsoManifest, PsoRecipe},
};
use port_factory::json_output::{parse_json, JsonValue};
use shader_playback::Tools;
use std::{
    collections::BTreeSet,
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

fn runner(dir: &Path, exe: &Path, shaders: &str, pso: &str, cache_only: bool) -> Command {
    let host = Path::new(env!("CARGO_BIN_EXE_port-runner"));
    runner_at(host, dir, exe, shaders, pso, cache_only)
}

fn runner_at(
    host: &Path,
    dir: &Path,
    exe: &Path,
    shaders: &str,
    pso: &str,
    cache_only: bool,
) -> Command {
    let tools = if cache_only {
        Tools::None
    } else {
        Tools::Metal
    };
    let mut cmd = shader_playback::command(host, tools);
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
        .env("PORT_PSO_HYDRATE", "0")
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
    if cache_only {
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
    shader_playback::check_metal(&text);
    for line in text.lines().filter(|s| s.contains("WGL_")) {
        eprintln!("{line}");
    }
    String::from_utf8_lossy(&result.stdout).into_owned()
}

// A WGL-only reader owns its own counters. Match its actual successful
// loads to every original guest request, even when the global Direct3D
// stage cache in the boot report was never initialized.
fn verify_gl_loads(log: &str, manifest: &Manifest) {
    let mut namespace = None;
    let mut loads = BTreeSet::new();
    let mut disk_hits = 0;
    for line in log
        .lines()
        .filter_map(|l| l.split_once(" GL_SHADER ").map(|(_, r)| r))
    {
        let field = |prefix: &str| {
            line.split_whitespace()
                .find_map(|w| w.strip_prefix(prefix))
                .unwrap()
        };
        assert_eq!(field("producer="), "naga", "{line}");
        assert_eq!(field("backend="), "CacheOnly", "{line}");
        assert_eq!(field("compiles="), "0", "{line}");
        let ns = field("namespace=");
        assert_eq!(*namespace.get_or_insert(ns), ns);
        disk_hits = field("disk_hits=").parse::<usize>().unwrap();
        loads.insert((field("stage=").to_owned(), field("key=").to_owned()));
    }
    let namespace = namespace.unwrap_or_else(|| panic!("missing GL stage loads\n{log}"));
    let expected = manifest
        .entries
        .iter()
        .map(|e| {
            let stage = e.expected_stage.unwrap();
            let key =
                dxil_metal::spirv_metal::opengl::request_key(namespace, e.dxil_hash, stage, true);
            (format!("{stage:?}"), format!("{key:032x}"))
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(loads, expected);
    assert!(disk_hits >= expected.len());
    eprintln!(
        "WGL loaded {} original Naga stages in {namespace}, {disk_hits} disk hits, zero compiles",
        loads.len()
    );
}

const DRAW_PROOF: &[&str] = &[
    "WGL_DRAW_OK",
    "WGL_COMPUTE_OK",
    "WGL_STRIP_OK",
    "WGL_FIXED_OK",
    "WGL_REPLAYABLE_OK",
];

fn capture(dir: &Path) -> (PathBuf, Manifest) {
    fs::create_dir(dir).unwrap();
    shader_playback::verify_sandbox(dir);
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
    run(capture, DRAW_PROOF);
    let sources = dir.join("portable-stages");
    assert_eq!(
        Manifest::export_portable(&[stages], &sources).unwrap(),
        (8, 8)
    );
    let manifest = Manifest::load_strict(&sources).unwrap();
    for e in &manifest.entries {
        assert_eq!(e.kind, ManifestKind::OpenGl { optimize: true });
        assert!(manifest
            .input(e)
            .unwrap()
            .starts_with(b"#version 450 core\n"));
    }
    (exe, manifest)
}

// Keep a separate check that can run with Metal shader validation. A sealed
// WGL program must refuse to link without an archive even when every shader
// object loads. Only the full replay below can prove sealed guest draws.
#[test]
#[ignore = "requires a macOS 27 Metal 4 device, Xcode Metal tools and zig cc"]
fn programmable_wgl_live_and_cached_shader_objects() {
    let dir = std::env::temp_dir().join(format!("wgl-stages-{}", std::process::id()));
    let (_, manifest) = capture(&dir);
    let logs = dir.join("stage-logs");
    fs::create_dir(&logs).unwrap();
    let mut miss = runner(&dir, &guest(&dir, 2), "live", "cold", true);
    miss.env_remove("PORT_SHADER_COMPILER");
    run(miss, &["WGL_STAGE_MISS_OK"]);
    let mut load = runner(&dir, &guest(&dir, 3), "live", "cold", true);
    load.env_remove("PORT_SHADER_COMPILER")
        .env("PORT_LOG_DIR", &logs)
        .env("RUST_LOG", "info,opengl_shader=debug");
    run(load, &["WGL_ARCHIVE_MISS_OK", "WGL_STAGES_OK"]);
    verify_gl_loads(
        &fs::read_to_string(logs.join("port-runner.log")).unwrap(),
        &manifest,
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires a macOS 27 Metal 4 device, Xcode Metal tools, codesign and zig cc"]
fn programmable_wgl_guest_and_sealed_replay() {
    let root = std::env::temp_dir().join(format!("wgl-guest-{}", std::process::id()));
    let dir = root.as_path();
    let (exe, manifest) = capture(dir);
    // Export only original inputs. Recreate all libraries from scratch, then
    // build another device archive from those libraries with the tools absent.
    let sources = dir.join("portable-stages");
    let links = dir.join("portable-recipes");
    let export = export_portable_manifests(&[dir.join("recipes")], &links).unwrap();
    assert_eq!(export.recipes_written, 5);
    assert_eq!(export.blobs_copied, 7);
    let portable = PortablePsoManifest::load(&links).unwrap();
    assert_eq!(portable.inspect(true).opengl, 5);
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
    let prepare = |pso: &str, cache_only: bool, include_stages: bool| {
        let mut cmd = runner(dir, &exe, "rebuilt", pso, cache_only);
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
            ("pso_total", 5),
            ("pso_hits", 5),
            ("pso_misses", 0),
            ("compiles", 0),
            ("tier1_compiles", 0),
            ("tier1_misses", 0),
            ("tier1_hits", if include_stages { 8 } else { 0 }),
        ] {
            assert_eq!(
                verify.get(field).and_then(JsonValue::as_u64),
                Some(count),
                "{field}\n{out}"
            );
        }
        assert_eq!(
            data.get("tier1_new_compiles").and_then(JsonValue::as_u64),
            Some(if cache_only { 0 } else { 8 }),
            "{out}"
        );
        assert_eq!(
            verify.get("archive_hits").and_then(JsonValue::as_u64),
            Some(5),
            "{out}"
        );
        assert_eq!(
            verify.get("memory_hits").and_then(JsonValue::as_u64),
            Some(0),
            "{out}"
        );
        eprintln!("{pso} verified five archived pipelines");
        data.get("shader_namespace")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    };
    prepare("offline-pso", false, true);
    run(
        runner(dir, &guest(dir, 2), "rebuilt", "cold", true),
        &["WGL_STAGE_MISS_OK"],
    );
    let mut cold = runner(dir, &guest(dir, 3), "rebuilt", "cold", true);
    cold.env("PORT_PSO_MANIFEST", &links);
    run(cold, &["WGL_ARCHIVE_MISS_OK", "WGL_STAGES_OK"]);
    let namespace = prepare("destination", true, false);
    let replay = guest(dir, 4);
    let play = |mut cmd: Command, file: &str| {
        let report = dir.join(file);
        let logs = report.with_extension("logs");
        fs::create_dir(&logs).unwrap();
        cmd.arg("--report-json")
            .arg(&report)
            .env("PORT_LOG_DIR", &logs)
            .env("RUST_LOG", "info,opengl_shader=debug");
        run(cmd, DRAW_PROOF);
        verify_gl_loads(
            &fs::read_to_string(logs.join("port-runner.log")).unwrap(),
            &manifest,
        );
        shader_playback::verify_playback(&report, 0, 5);
    };
    play(
        runner(dir, &replay, "rebuilt", "destination", true),
        "playback.json",
    );

    // This independent replay gets the capture's original namespace and
    // device cache. No prewarm ran against either of these directories.
    let mut live = runner(dir, &replay, "live", "live-pso", true);
    live.env_remove("PORT_SHADER_COMPILER");
    play(live, "capture-playback.json");

    // Package only the portable inputs and their exact compiled libraries.
    // The player must discover these after relocation and prepare its own
    // device archive without access to the build tools or the loose caches.
    let root = dir.join("package");
    fs::create_dir(&root).unwrap();
    Manifest::export_portable(&[sources], &root.join("manifest")).unwrap();
    export_portable_manifests(&[links], &root.join(dxil_metal::precompiled::RECIPES)).unwrap();
    let rebuilt = dir.join("rebuilt");
    let cache = dxil_metal::ShaderCache::new(
        dxil_metal::CacheConfig {
            disk_dir: Some(rebuilt.clone()),
            memory_limit_bytes: 0,
        },
        &namespace,
    );
    let mut files = Vec::new();
    for e in &manifest.entries {
        let key = dxil_metal::spirv_metal::opengl::request_key(
            &namespace,
            e.dxil_hash,
            e.expected_stage.unwrap(),
            true,
        );
        let source = cache.entry_path(key).unwrap();
        let rel = source.strip_prefix(&rebuilt).unwrap().to_owned();
        let dest = root.join(&rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(source, dest).unwrap();
        files.push(rel);
    }
    let signed = package::sign(
        dir,
        &root,
        replay.file_name().unwrap().to_str().unwrap(),
        &namespace,
        manifest.entries.len(),
        portable.entries.len(),
    );
    let home = dir.join("player-home");
    fs::create_dir(&home).unwrap();
    let player = || {
        let mut cmd = runner_at(&signed.exe, dir, &replay, "unused", "unused", true);
        for key in [
            "PORT_SHADER_COMPILER",
            "PORT_SHADER_BACKEND",
            "PORT_SHADER_TARGET",
            "PORT_SHADER_CACHE",
            "PORT_PSO_CACHE",
            "PORT_SHADER_MANIFEST",
            "PORT_PSO_MANIFEST",
        ] {
            cmd.env_remove(key);
        }
        cmd.env("PORT_REQUIRED_SHADER_NAMESPACE", &namespace)
            .env("HOME", &home)
            .env("CFFIXED_USER_HOME", &home)
            .env("XDG_CACHE_HOME", home.join("cache"));
        cmd
    };
    let mut bake = player();
    bake.args([
        "--prewarm-shaders",
        "--verify-pso-cache",
        "--prewarm-jobs",
        "1",
        "--json",
    ]);
    let json = run(bake, &[]);
    let stats = port_factory::pso_prewarm::parse_runner_prewarm_json(&json).unwrap();
    assert_eq!(stats.shader_namespace, namespace);
    assert_eq!(stats.shader_backend, "cache-only");
    assert_eq!(stats.tier1_new_compiles, 0);
    assert!(stats.verify_passed, "{json}");
    assert_eq!(stats.verify_tier1_total, 8);
    assert_eq!(stats.verify_tier1_compiles, 0);
    assert_eq!(stats.verify_pso_total, 5);
    assert_eq!(stats.verify_archive_hits, 5);
    assert_eq!(stats.verify_compiles, 0);
    play(player(), "signed-playback.json");
    signed.verify();

    // A warm archive cannot authorize a missing signed stage.
    fs::remove_file(signed.cache.join(&files[0])).unwrap();
    let out = player()
        .args(["--verify-pso-cache", "--json"])
        .output()
        .unwrap();
    let error = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(1), "{error}");
    assert!(error.contains("precompiled shader bundle"), "{error}");
    assert!(
        error.contains(files[0].file_name().unwrap().to_str().unwrap()),
        "{error}"
    );
    fs::remove_dir_all(dir).unwrap();
}
