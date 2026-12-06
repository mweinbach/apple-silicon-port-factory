//! Exercise actual Create*Shader calls and draws through executable-relative
//! package activation and as a loose cache. Require hits in the PE process
//! itself after explicit preparation, then check the capture's exit flush.
#![cfg(all(feature = "cli", target_os = "macos", target_arch = "aarch64"))]

#[path = "sm13_guests/external.rs"]
mod external;
mod guest_corpus_common;
#[path = "shader_playback/package.rs"]
mod package;
mod shader_playback;
use shader_playback::Tools;

use dxil_metal::precompiled::{INDEX, RECIPES};
use guest_corpus_common::{compile_c_guest, find_zig, wait_with_timeout, RunResult, TempDir};
use port_factory::pso_prewarm::{parse_runner_prewarm_json, sm13::export};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

fn run(cmd: &mut Command) -> RunResult {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let result = wait_with_timeout(child, Duration::from_secs(180));
    assert!(
        result.exit_code.is_some(),
        "{:?} timed out or was signalled\n{}",
        cmd.get_program(),
        result.log
    );
    result
}

fn success(cmd: &mut Command) -> String {
    let out = run(cmd);
    assert_eq!(out.exit_code, Some(0), "{}", out.log);
    out.stdout
}

fn runner(exe: &Path, home: &Path, tools: Tools) -> Command {
    let mut cmd = shader_playback::command(exe, tools);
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
        .env("PORT_PSO_HYDRATE", "0")
        .env("MTL_DEBUG_LAYER", "1")
        .env(
            "MTL_SHADER_VALIDATION",
            std::env::var_os("MTL_SHADER_VALIDATION").unwrap_or_else(|| "0".into()),
        )
        .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
        .env("RUST_LOG", "info");
    cmd
}

struct Guest {
    exe: PathBuf,
    markers: &'static [&'static str],
    stages: u64,
    pipelines: u64,
}

#[derive(Clone, Copy, Debug)]
enum Pass {
    Capture,
    ColdPackage,
    Prepared,
    LiveArchive,
}

fn draw(home: &Path, guests: &[Guest], pass: Pass, command: impl Fn() -> Command) {
    for Guest {
        exe: guest,
        markers,
        stages,
        pipelines,
    } in guests
    {
        let work = home.join(guest.file_stem().unwrap());
        fs::create_dir_all(&work).unwrap();
        let report = work.join("report.json");
        let out = run(command()
            .env("PORT_LOG_DIR", &work)
            .arg("--pe")
            .arg(guest)
            .arg("--report-json")
            .arg(&report));
        let log = fs::read_to_string(work.join("port-runner.log")).unwrap_or_default();
        shader_playback::check_metal(&out.log);
        shader_playback::check_metal(&log);
        assert!(
            out.exit_code == Some(0)
                && markers.iter().all(|marker| log.contains(*marker))
                && log.contains("Stub Registry Summary: 0 stubs hit"),
            "{}\n{log}",
            out.log
        );
        eprintln!("{pass:?} {}", markers.join(", "));
        match pass {
            Pass::Capture => {}
            Pass::ColdPackage => {
                shader_playback::verify_stage_cache(&report, *stages);
            }
            Pass::Prepared => shader_playback::verify_playback(&report, *stages, *pipelines),
            Pass::LiveArchive => shader_playback::verify_playback(&report, 0, *pipelines),
        }
    }
}

#[test]
#[ignore = "requires Zig, Xcode, codesign and a macOS 27 Metal 4 device"]
fn signed_pairs_only_guests() {
    let temp = TempDir::new("sm13-sealed");
    let base = temp.path();
    shader_playback::verify_sandbox(base);
    fs::write(base.join("check.h"), include_str!("sm13_guests/check.h")).unwrap();
    fs::write(
        base.join("device9.h"),
        include_str!("sm13_guests/device9.h"),
    )
    .unwrap();
    let zig = find_zig().expect("install Zig or set ZIG");
    let mut guests = vec![
        Guest {
            exe: compile_c_guest(
                &zig,
                base,
                "draw8",
                include_str!("sm13_guests/d3d8.c"),
                &["kernel32"],
            ),
            markers: &[
                "SM13 D3D8 PASS",
                "clipped clears and masked redraw verified",
                "needs a live programmable pixel shader",
            ],
            stages: 7,
            pipelines: 6,
        },
        Guest {
            exe: compile_c_guest(
                &zig,
                base,
                "draw9",
                include_str!("sm13_guests/d3d9.c"),
                &["d3d9", "kernel32"],
            ),
            markers: &[
                "SM13 D3D9 PASS",
                "clipped clears and additive redraw verified",
                "cannot mix SM3 and earlier stages",
            ],
            stages: 7,
            pipelines: 5,
        },
    ];
    // The two external corpora are opt-in, as in sm13_e2e. Supplying a path
    // requires the original shaders to pass every draw and archive check.
    if std::env::var_os("PORT_SM13_SDL_SOURCE").is_some() {
        guests.push(Guest {
            exe: compile_c_guest(&zig, base, "yuv", &external::sdl(), &["d3d9", "kernel32"]),
            markers: &["SM13 YUV PASS"],
            stages: 4,
            pipelines: 3,
        });
    } else {
        eprintln!("SDL2 YUV omitted (set PORT_SM13_SDL_SOURCE to include it)");
    }
    if std::env::var_os("PORT_SM13_ANGLE_DIR").is_some() {
        guests.push(Guest {
            exe: compile_c_guest(
                &zig,
                base,
                "blit",
                &external::angle(),
                &["d3d9", "kernel32"],
            ),
            markers: &["SM13 BLIT PASS"],
            stages: 8,
            pipelines: 7,
        });
    } else {
        eprintln!("ANGLE blits omitted (set PORT_SM13_ANGLE_DIR to include them)");
    }
    let host = Path::new(env!("CARGO_BIN_EXE_port-runner"));
    let capture = base.join("capture");
    let pairs = capture.join(RECIPES);
    let live = base.join("live");
    draw(&live, &guests, Pass::Capture, || {
        let mut cmd = runner(host, &live, Tools::Metal);
        cmd.env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_CACHE", &capture)
            .env("PORT_PSO_CACHE", live.join("device"))
            .env("PORT_PSO_MANIFEST", &pairs)
            .env("PORT_SHADER_MANIFEST", "0");
        cmd
    });

    let root = base.join("portable");
    let report = export(&[pairs], None, &root).unwrap();
    assert_eq!(
        report.recipes as u64,
        guests.iter().map(|g| g.pipelines).sum::<u64>()
    );
    assert!(!root.join("manifest").exists());
    let signed = package::sign(
        base,
        &root,
        "draw9.exe",
        &report.namespace,
        0,
        report.recipes,
    );
    let root = &signed.cache;

    let blocked = base.join("blocked");
    fs::create_dir(&blocked).unwrap();
    let marker = base.join("tool-invoked");
    for tool in ["xcrun", "metal", "metallib", "dxil-metald"] {
        let path = blocked.join(tool);
        fs::write(&path, "#!/bin/sh\necho called > \"$MARKER\"\nexit 98\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let player_command = |binary: &Path, home: &Path, tools: Tools| {
        let mut cmd = runner(binary, home, tools);
        cmd.env("PATH", &blocked)
            .env("MARKER", &marker)
            .env("METAL_IRCONVERTER_DYLIB", base.join("absent"))
            .env("AW2_DXILCONV", base.join("absent"));
        cmd
    };
    let prepare = |mut cmd: Command| {
        let json = success(cmd.args([
            "--prewarm-shaders",
            "--verify-pso-cache",
            "--prewarm-jobs",
            "1",
            "--json",
        ]));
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
        eprintln!(
            "verified {} SM1–3 archived pipelines",
            stats.verify_archive_hits
        );
    };
    let loose = base.join("loose");
    let raw = |home: &Path, device: &Path| {
        let mut cmd = player_command(host, home, Tools::None);
        cmd.env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_FINGERPRINT", &report.namespace)
            .env("PORT_SHADER_CACHE", &root)
            .env("PORT_PSO_CACHE", device)
            .env("PORT_PSO_MANIFEST", root.join(RECIPES))
            .env("PORT_SHADER_MANIFEST", "0");
        cmd
    };
    let player_with = |home: &Path, tools| {
        let mut cmd = player_command(&signed.exe, home, tools);
        cmd.env("PORT_REQUIRED_SHADER_NAMESPACE", &report.namespace);
        cmd
    };
    let play = |home: &Path| player_with(home, Tools::None);
    // The stricter sandbox also blocks the PATH sentinels. Keep a separate
    // run in which an attempted Metal tool invocation can leave a marker.
    let watched = base.join("watched");
    draw(&watched, &guests, Pass::ColdPackage, || {
        player_with(&watched, Tools::Metal)
    });
    assert!(!marker.exists());
    // Neither live Metal objects nor a prepared device archive are available
    // in this first player. Use a second empty home for explicit preparation.
    let cold = base.join("cold");
    draw(&cold, &guests, Pass::ColdPackage, || play(&cold));
    let prepared = || raw(&loose, &loose.join("device"));
    prepare(prepared());
    draw(&loose, &guests, Pass::Prepared, prepared);
    let player = base.join("player");
    prepare(play(&player));
    draw(&player, &guests, Pass::Prepared, || play(&player));
    // Live stages use Metal source compilation and have distinct identities
    // from portable libraries. Only this pipeline cache is shared. It was
    // written by the Windows guests at ExitProcess, without explicit prewarm.
    let replay = base.join("live-archive");
    draw(&replay, &guests, Pass::LiveArchive, || {
        let mut cmd = runner(host, &replay, Tools::Metal);
        cmd.env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_CACHE", replay.join("shaders"))
            .env("PORT_PSO_CACHE", live.join("device"))
            .env("PORT_PSO_MANIFEST", "off")
            .env("PORT_SHADER_MANIFEST", "off");
        cmd
    });
    signed.verify();
    // A warm device archive must never hide damaged inputs at activation.
    let reject = |expected: &str| {
        let out = run(play(&player).args(["--verify-pso-cache", "--json"]));
        assert!(
            out.exit_code == Some(1)
                && out.log.contains("precompiled shader bundle")
                && out.log.contains(expected),
            "{}",
            out.log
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
