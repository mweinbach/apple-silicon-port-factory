//! Exercise actual Create*Shader calls and draws through executable-relative
//! package activation. The raw cache and archive-only controls live in
//! d3d12-metal/tests/gpu_sm13_pack.rs.
#![cfg(all(feature = "cli", target_os = "macos", target_arch = "aarch64"))]

mod guest_corpus_common;

use dxil_metal::{
    precompiled::{utility_library, Bundle, INDEX, RECIPES},
    pso_cache::rtz_fp_conversion_enabled,
    CompileOptions,
};
use guest_corpus_common::{compile_c_guest, find_zig, TempDir};
use port_factory::{
    pso_prewarm::{parse_runner_prewarm_json, sm13::export},
    steam_library::compile_utility_library,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn runner(exe: &Path, home: &Path) -> Command {
    let mut cmd = Command::new(exe);
    fs::create_dir_all(home.join("drive")).unwrap();
    cmd.env_clear()
        .current_dir(home)
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("PORT_LOG_DIR", home.join("logs"))
        .env("PORT_AOT_DIR", home.join("aot"))
        .env("TRANSLATOR_HOME", home.join("drive"))
        .env("PORT_HEADLESS", "1")
        .env("PORT_AOT", "0")
        .env("PORT_AOT_GUARD", "0")
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_PREWARM_SHADERS", "0")
        .env("MTL_DEBUG_LAYER", "1")
        .env("MTL_SHADER_VALIDATION", "0")
        .env("RUST_LOG", "info");
    cmd
}

fn draw(home: &Path, guests: &[(PathBuf, [&str; 2])], command: impl Fn() -> Command) {
    for (guest, markers) in guests {
        let out = command().arg("--pe").arg(guest).output().unwrap();
        let log = fs::read_to_string(home.join("logs/port-runner.log")).unwrap_or_default();
        assert!(
            out.status.success()
                && markers.iter().all(|marker| log.contains(*marker))
                && log.contains("Stub Registry Summary: 0 stubs hit"),
            "{out:?}\n{log}"
        );
    }
}

#[test]
#[ignore = "requires Zig, Xcode, codesign and a macOS 27 Metal 4 device"]
fn signed_pairs_only_guests() {
    let temp = TempDir::new("sm13-sealed");
    let base = temp.path();
    fs::write(base.join("check.h"), include_str!("sm13_guests/check.h")).unwrap();
    fs::write(
        base.join("device9.h"),
        include_str!("sm13_guests/device9.h"),
    )
    .unwrap();
    let zig = find_zig().expect("install Zig or set ZIG");
    let guests = [
        (
            compile_c_guest(
                &zig,
                base,
                "draw8",
                include_str!("sm13_guests/d3d8.c"),
                &["kernel32"],
            ),
            ["SM13 D3D8 PASS", "needs a live programmable pixel shader"],
        ),
        (
            compile_c_guest(
                &zig,
                base,
                "draw9",
                include_str!("sm13_guests/d3d9.c"),
                &["d3d9", "kernel32"],
            ),
            ["SM13 D3D9 PASS", "cannot mix SM3 and earlier stages"],
        ),
    ];
    let host = Path::new(env!("CARGO_BIN_EXE_port-runner"));
    let capture = base.join("capture");
    let pairs = capture.join(RECIPES);
    let live = base.join("live");
    draw(&live, &guests, || {
        let mut cmd = runner(host, &live);
        cmd.env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_CACHE", &capture)
            .env("PORT_PSO_CACHE", live.join("device"))
            .env("PORT_PSO_MANIFEST", &pairs)
            .env("PORT_SHADER_MANIFEST", "0");
        cmd
    });

    let app = base.join("Draw.app");
    let contents = app.join("Contents");
    let exe = contents.join("MacOS/port-runner");
    let resources = contents.join("Resources");
    let root = resources.join("ShaderCache");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::copy(host, &exe).unwrap();
    fs::write(
        contents.join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>port-runner</string>
<key>CFBundleIdentifier</key><string>test.port.sm13</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>"#,
    )
    .unwrap();
    let report = export(&[pairs], None, &root).unwrap();
    assert!(report.recipes > 0 && !root.join("manifest").exists());
    fs::write(
        resources.join("game.toml"),
        "[app]\nid = \"draw\"\nname = \"Draw\"\nexe = \"draw9.exe\"\n",
    )
    .unwrap();
    let utilities = base.join("utilities");
    let rtz = rtz_fp_conversion_enabled();
    let name = utility_library(rtz);
    compile_utility_library(
        &utilities,
        &d3d12_metal::metal::clear::bundled_source(),
        rtz,
    )
    .unwrap();
    fs::copy(utilities.join(name), root.join(name)).unwrap();
    Bundle {
        root: root.clone(),
        namespace: report.namespace.clone(),
        gpu_family: CompileOptions::default().min_gpu_family as u32,
        moltenvk: false,
        requests: 0,
        recipes: report.recipes,
    }
    .seal()
    .unwrap();
    let sign = |flags: &[&str]| {
        success(
            Command::new("/usr/bin/codesign")
                .args(flags)
                .arg(&app)
                .output()
                .unwrap(),
        );
    };
    sign(&["--force", "--sign", "-"]);
    sign(&["--verify", "--deep", "--strict"]);

    let blocked = base.join("blocked");
    fs::create_dir(&blocked).unwrap();
    let marker = base.join("tool-invoked");
    for tool in ["xcrun", "metal", "metallib", "dxil-metald"] {
        let path = blocked.join(tool);
        fs::write(&path, "#!/bin/sh\necho called > \"$MARKER\"\nexit 98\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let play = |home: &Path| {
        let mut cmd = runner(&exe, home);
        cmd.env("PORT_REQUIRED_SHADER_NAMESPACE", &report.namespace)
            .env("PATH", &blocked)
            .env("MARKER", &marker)
            .env("METAL_IRCONVERTER_DYLIB", base.join("absent"))
            .env("AW2_DXILCONV", base.join("absent"));
        cmd
    };
    // Neither live Metal objects nor a prepared device archive are available
    // in this first player. Use a second empty home for explicit preparation.
    let cold = base.join("cold");
    draw(&cold, &guests, || play(&cold));
    let player = base.join("player");
    let json = success(
        play(&player)
            .args([
                "--prewarm-shaders",
                "--verify-pso-cache",
                "--prewarm-jobs",
                "1",
                "--json",
            ])
            .output()
            .unwrap(),
    );
    let stats = parse_runner_prewarm_json(&json).unwrap();
    assert_eq!(stats.shader_namespace, report.namespace);
    assert_eq!(stats.shader_compiler, "native");
    assert_eq!(stats.shader_backend, "cache-only");
    assert!(stats.verify_passed, "{json}");
    assert!(stats.verify_archives_loaded > 0);
    assert_eq!(stats.verify_pso_total, report.recipes);
    assert_eq!(stats.verify_archive_hits, report.recipes as u64);
    assert_eq!(stats.verify_memory_hits, 0);
    assert_eq!(stats.verify_tier1_total, 0);
    assert_eq!(stats.tier1_new_compiles, 0);
    assert_eq!(stats.verify_tier1_compiles, 0);
    assert_eq!(stats.verify_compiles, 0);
    draw(&player, &guests, || play(&player));
    sign(&["--verify", "--deep", "--strict"]);
    // A warm device archive must never hide damaged inputs at activation.
    let reject = |expected: &str| {
        let out = play(&player)
            .args(["--verify-pso-cache", "--json"])
            .output()
            .unwrap();
        let diagnostic = format!(
            "{}{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
            fs::read_to_string(player.join("logs/port-runner.log")).unwrap_or_default(),
        );
        assert!(
            !out.status.success()
                && diagnostic.contains("precompiled shader bundle")
                && diagnostic.contains(expected),
            "{diagnostic}"
        );
    };
    let index = fs::read_to_string(root.join(INDEX)).unwrap();
    let stage = index
        .split_whitespace()
        .find(|s| s.ends_with(".aw2s"))
        .unwrap();
    let saved = fs::read(root.join(stage)).unwrap();
    fs::write(root.join(stage), b"damaged").unwrap();
    reject("cache entry: bad magic");
    fs::write(root.join(stage), saved).unwrap();
    fs::remove_file(root.join(INDEX)).unwrap();
    reject(INDEX);
    assert!(!marker.exists());
}
