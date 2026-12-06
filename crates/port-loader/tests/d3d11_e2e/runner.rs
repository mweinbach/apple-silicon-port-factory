//! Each Windows guest runs in two processes. Only its private shader and PSO
//! directories are shared. Read the installed stage and the serialized entry
//! independently so a requested policy or a namespace alone can never pass.

use super::dxbc_evidence::{check_entries, evidence, Evidence};
use super::shader_playback::{self, Tools};
use dxil_metal::{BackendKind, CompilerPolicy};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub(super) fn run_guest(
    dir: &Path,
    exe: &Path,
    headless: bool,
    expected: &[&str],
    check: impl Fn(&str, &Path),
) -> PathBuf {
    let policy = super::guest_policy();
    let cold_backend = if std::env::var_os("PORT_SHADER_BACKEND").is_some() {
        BackendKind::from_env()
    } else {
        Some(BackendKind::InProcess)
    };
    assert_ne!(
        cold_backend,
        Some(BackendKind::CacheOnly),
        "the cold pass needs a compiler"
    );
    let cache = dir.join("shaders");
    assert!(!cache.exists(), "guest requires a cold private cache");
    shader_playback::verify_sandbox(dir);
    let mut cold: Option<Evidence> = None;
    for replay in [false, true] {
        let pass = if replay { "cache-only" } else { "cold" };
        let backend = if replay {
            Some(BackendKind::CacheOnly)
        } else {
            cold_backend
        };
        let work = dir.join(pass);
        eprintln!(
            "D3D11 {pass}, policy={}, required backend={backend:?}",
            policy.as_str()
        );
        let (log, ctl) = launch(
            &work,
            dir,
            exe,
            headless,
            policy,
            cold.as_ref().map(|e| e.0.as_str()),
        );
        check(&log, &ctl);
        for line in log.lines().filter(|s| {
            s.contains("D3D11_E2E:")
                || s.contains("D3D11_SPARSE:")
                || s.contains("D3D11_MRT:")
                || s.contains("D3D11_SDL:")
                || s.contains("D3D11_INPUT:")
        }) {
            eprintln!("{line}");
        }
        let actual = evidence(&log, policy, backend, expected)
            .unwrap_or_else(|e| panic!("{pass}: {e}\n{log}"));
        check_entries(&cache, &actual);
        if let Some(first) = &cold {
            assert_eq!(&actual, first, "replay changed installed stages");
            shader_playback::verify_stage_cache(&work.join("report.json"), expected.len() as u64);
        } else {
            cold = Some(actual);
        }
    }
    dir.join("cache-only/report.json")
}

fn launch(
    work: &Path,
    dir: &Path,
    exe: &Path,
    headless: bool,
    policy: CompilerPolicy,
    replay: Option<&str>,
) -> (String, PathBuf) {
    let logs = work.join("logs");
    let drive = work.join("drive_c");
    let ctl = work.join("ctl");
    for sub in [&logs, &drive, &ctl, &work.join("aot"), &work.join("home")] {
        fs::create_dir_all(sub).unwrap();
    }
    fs::write(ctl.join("cmd.txt"), "shot d3d11_frame.png\n").unwrap();
    let runner = env!("CARGO_BIN_EXE_port-runner");
    let mut cmd = if policy == CompilerPolicy::Native || replay.is_some() {
        let tools = if replay.is_some() {
            Tools::None
        } else {
            Tools::Metal
        };
        let mut cmd = shader_playback::command(runner, tools);
        cmd.env("HOME", work.join("home"));
        cmd
    } else {
        Command::new(runner)
    };
    for key in [
        "PORT_MANIFEST",
        "PORT_GAME_DIR",
        "PORT_SHADER_SELECTION",
        "PORT_REQUIRED_SHADER_NAMESPACE",
        "PORT_SHADER_FINGERPRINT",
        "AW2_SHADER_FINGERPRINT",
        "AW2_SHADER_CACHE",
        "AW2_PSO_CACHE",
        "AW2_SHADER_MANIFEST",
        "AW2_PSO_MANIFEST",
        "AW2_SHADER_BACKEND",
        "PORT_SHADER_MANIFEST_FALLBACK",
        "PORT_PSO_MANIFEST_FALLBACK",
    ] {
        cmd.env_remove(key);
    }
    let backend = std::env::var("PORT_SHADER_BACKEND").unwrap_or_else(|_| "inprocess".into());
    cmd.arg("--pe")
        .arg(exe)
        .arg("--report-json")
        .arg(work.join("report.json"))
        .env("PORT_PREWARM_SHADERS", "off")
        .env("PORT_PSO_HYDRATE", "0")
        .env("PORT_SHADER_COMPILER", policy.as_str())
        .env("PORT_SHADER_BACKEND", backend)
        .env("PORT_SHADER_CACHE", dir.join("shaders"))
        .env("PORT_PSO_CACHE", dir.join("pso"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_MANIFEST", "off")
        .env("PORT_PSO_MANIFEST", "off")
        .env("PORT_LOG_DIR", &logs)
        .env("PORT_AOT_DIR", work.join("aot"))
        .env("PORT_CONTROL_DIR", &ctl)
        .env("AW2_DRIVE_C", &drive)
        .env("TRANSLATOR_HOME", &drive)
        .env("RUST_LOG", "info,d3d11_shader=debug")
        // File-backed output keeps verbose validation from blocking on a full pipe.
        .stdout(fs::File::create(logs.join("stdout")).unwrap())
        .stderr(fs::File::create(logs.join("stderr")).unwrap());
    if let Some(ns) = replay {
        cmd.env("PORT_SHADER_BACKEND", "cache-only")
            .env("PATH", work.join("empty-path"))
            .env("PORT_SHADERD", work.join("absent-worker"))
            .env("PORT_SHADER_FINGERPRINT", ns)
            // Exercise policy inheritance from the exact packaged namespace.
            // Evidence still has to satisfy the policy of the cold pass.
            .env_remove("PORT_SHADER_COMPILER");
    }
    if headless {
        cmd.env("PORT_HEADLESS", "1").env("AW2_HEADLESS", "1");
    } else {
        cmd.env_remove("PORT_HEADLESS").env_remove("AW2_HEADLESS");
    }
    let mut child = cmd.spawn().expect("spawn port-runner");
    let deadline = Instant::now() + Duration::from_secs(120);
    let code = loop {
        if let Some(st) = child.try_wait().expect("wait for port-runner") {
            break st.code();
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let mut log = String::new();
    for name in ["port-runner.log", "stdout", "stderr"] {
        if let Ok(bytes) = fs::read(logs.join(name)) {
            log.push_str(&String::from_utf8_lossy(&bytes));
            log.push('\n');
        }
    }
    assert_eq!(
        code,
        Some(0),
        "port-runner failed or timed out (exit={code:?})\n{log}"
    );
    shader_playback::check_metal(&log);
    for error in [
        "FAIL:",
        "PANIC",
        "UNIMPLEMENTED",
        "format conversion not implemented",
    ] {
        assert!(!log.contains(error), "guest reported {error:?}\n{log}");
    }
    (log, ctl)
}
