//! A read-modify-write volume would accumulate on the second run if replay
//! failed to restore inputs. Its other mips are guards. The recorder checks
//! the selected mip against the fixture's CPU calculation.
#![cfg(target_os = "macos")]

mod support;

use d3d12_metal::metal::dispatch_snapshot::TimedReplay;
use d3d12_replay::dispatch::{compare, wait_for_capture, Binding, Descriptor, Runner, Snapshot, ViewDesc};
use std::{env, fs, path::Path, process::Command, time::Duration};

fn exercise(s: &Snapshot) {
    let shader = Runner::new(s).unwrap().compile_native().unwrap();
    let mut replay = TimedReplay::new(s).unwrap();
    let native = replay.prepare_native(shader.clone()).unwrap();
    let control = replay.control().unwrap();
    assert!(control.end_seconds > control.start_seconds);
    for index in [TimedReplay::RECORDED, native, native, TimedReplay::RECORDED] {
        let (time, bytes) = replay.sample(index).unwrap();
        assert!(time.end_seconds > time.start_seconds);
        let check = compare(s, &bytes).unwrap();
        assert!(check.passed(), "{check}");
    }
    assert!(replay.sample(usize::MAX).is_err());
    assert!(replay.prepare_native(shader.clone()).is_err());

    // Plane selection is absent from the Metal descriptor. Reconstruction
    // succeeds, but the actual queue admission check must reject this view.
    let mut plane = s.clone();
    let words = plane
        .bindings
        .iter_mut()
        .find_map(|b| match b {
            Binding::Table {
                descriptor: Descriptor::Texture { origin: Some(ViewDesc::Explicit(words)), .. },
                ..
            } if words[1] == 4 => Some(words),
            _ => None,
        })
        .unwrap();
    words[6] = 1;
    let mut rejected = TimedReplay::new(&plane).unwrap();
    let index = rejected.prepare_native(shader.clone()).unwrap();
    let err = rejected.sample(index).unwrap_err();
    assert!(err.contains("command buffer 0") && err.contains("unsupported SRV plane"), "{err}");
    let file = Path::new("wrong-plane.pfd");
    plane.write_new(file).unwrap();
    let r = cli(file, false, |cmd| {
        cmd.args(["--linear-msc", "--trials", "2"]);
    });
    assert!(r["error"].is_null(), "{r}");
    for name in ["native_default", "native_unoptimized"] {
        assert!(r["declines"][name].as_str().unwrap().contains("unsupported SRV plane"));
        assert!(r["samples"].as_array().unwrap().iter().all(|row| row["variant"] != name));
        assert!(r["distributions_ns"].get(name).is_none());
    }
    assert_eq!(r["distributions_ns"]["recorded"]["n"], 2);
    assert_eq!(r["distributions_ns"]["linear_msc"]["n"], 2);

    // A reference-compatible texture ID alone cannot satisfy native admission.
    let mut old = s.clone();
    for binding in &mut old.bindings {
        if let Binding::Table { descriptor: Descriptor::Texture { origin, .. }, .. } = binding {
            *origin = None;
        }
    }
    let mut replay = TimedReplay::new(&old).unwrap();
    assert!(replay.prepare_native(shader).unwrap_err().contains("original D3D view"));
    assert!(compare(&old, &replay.sample(TimedReplay::RECORDED).unwrap().1).unwrap().passed());
}

#[test]
#[ignore = "requires Metal 4, Metal Shader Converter and Xcode Metal tools"]
fn measured_dispatch() {
    if let Ok(action) = env::var("PF_MEASURE_TEST") {
        let file = Path::new("volume.pfd");
        match action.as_str() {
            "record" => {
                support::record("volume").unwrap();
                wait_for_capture(Duration::from_secs(30)).unwrap();
            }
            "replay" => {
                let s = Snapshot::load(file).unwrap();
                exercise(&s);
                exercise_cli(&s);
            }
            _ => panic!("unknown action"),
        }
        return;
    }

    // Device and capture configuration are process-global. Isolate both,
    // including the writable caches, from other tests and the user's settings.
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "measure-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    for action in ["record", "replay"] {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.current_dir(&dir)
            .args(["--ignored", "--exact", "measured_dispatch", "--test-threads=1", "--nocapture"])
            .env("PF_MEASURE_TEST", action)
            .env("MTL_DEBUG_LAYER", "1")
            .env("PORT_SHADER_BACKEND", "inprocess")
            .env("PORT_SHADER_COMPILER", "msc")
            .env("PORT_SHADER_CACHE", dir.join("shaders"))
            .env("PORT_PSO_CACHE", dir.join("pso"))
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_PSO_MANIFEST", "0")
            .env("PORT_SHADER_MANIFEST", "0")
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("PORT_SHADER_SELECTION")
            .env_remove("PORT_SHADER_TARGET")
            .env_remove("PORT_D3D12_DISPATCH_CAPTURE")
            .env_remove("PORT_D3D12_DISPATCH_TRIGGER")
            .env_remove("PORT_D3D12_DISPATCH_GROUPS")
            .env_remove("PORT_D3D12_DISPATCH_RECIPE")
            .env_remove("PORT_D3D12_DISPATCH_INDEX");
        if action == "record" {
            cmd.env("PORT_D3D12_DISPATCH_CAPTURE", dir.join("volume.pfd"))
                .env("PORT_D3D12_DISPATCH_INDEX", "1");
        }
        assert!(cmd.status().unwrap().success(), "{action}");
    }
    fs::remove_dir_all(dir).unwrap();
}

fn cli(file: &Path, success: bool, configure: impl FnOnce(&mut Command)) -> serde_json::Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_d3d12-replay"));
    cmd.arg("--measure-dispatch").arg(file).args(["--warmup", "1", "--seed", "311"]);
    configure(&mut cmd);
    let out = cmd.output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    eprint!("{stderr}");
    assert_eq!(out.status.success(), success, "{cmd:?}\n{stderr}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}\n{}\n{stderr}", String::from_utf8_lossy(&out.stdout)));
    assert_eq!(report["schema"], d3d12_replay::measure::SCHEMA);
    assert_eq!(report["complete"], success, "{report}");
    report
}

fn exercise_cli(s: &Snapshot) {
    let file = Path::new("volume.pfd");
    let result = cli(file, true, |cmd| {
        cmd.args(["--trials", "10", "--linear-msc", "--label", "validation"]);
    });
    assert_eq!(result["options"]["label"], "validation");
    assert_eq!(result["capture"]["recipe"], format!("{:032x}", s.identity.recipe));
    assert_eq!(result["variants"]["native_default"]["producer"], "native-dxil");
    let rebuild = &result["variants"]["native_default"]["build"]["rebuild"];
    assert!(rebuild["matches_production"].is_boolean(), "{rebuild}");
    assert!(rebuild["rewrites_by_pass"].is_object());
    assert_eq!(result["variants"]["native_unoptimized"]["producer"], "native-dxil");
    assert!(result["variants"]["native_unoptimized"]["build"]["toolchain"].is_string());
    assert_ne!(
        result["variants"]["native_unoptimized"]["key"],
        result["variants"]["native_default"]["key"]
    );
    assert_eq!(result["variants"]["linear_msc"]["producer"], "msc");
    let expected: Vec<_> =
        s.resources.iter().map(|r| format!("{:032x}", dxil_metal::hash::hash128(&r.after))).collect();
    let checks = result["preflight"].as_object().unwrap();
    assert_eq!(checks.len(), 4);
    for check in checks.values() {
        assert_eq!(check["matched"], true);
        let resources = check["resources"].as_array().unwrap();
        assert_eq!(resources.len(), expected.len());
        for (r, hash) in resources.iter().zip(&expected) {
            assert_eq!(r["actual_hash"], *hash);
            assert_eq!(r["mismatches"], 0);
        }
    }
    let samples = result["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 4 + 11 * 6);
    let trials: Vec<_> = samples.iter().filter(|s| s["phase"] == "trial").collect();
    assert_eq!(trials.len(), 60);
    for (block, rows) in trials.chunks_exact(6).enumerate() {
        let mut names = std::collections::BTreeSet::new();
        for row in rows {
            assert_eq!(row["block"], block);
            let name = row["variant"].as_str().unwrap();
            assert!(names.insert(name));
            assert_eq!(result["distributions_ns"][name]["n"], 10);
            assert!(row["gpu_end_seconds"].as_f64().unwrap() > row["gpu_start_seconds"].as_f64().unwrap());
            assert!(row["duration_ns"].as_f64().unwrap() > 0.);
        }
        assert!(names.contains("recorded_repeat") && names.contains("copy_4_bytes"));
    }
    let pairs = result["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 6);
    assert!(pairs.iter().any(|p| p["baseline"] == "recorded"
        && p["candidate"] == "recorded_repeat"
        && p["same_metallib"] == true));
    assert!(pairs.iter().any(|p| p["baseline"] == "native_unoptimized"
        && p["candidate"] == "native_default"
        && p["saved_ns"]["median_ci95"].is_array()));

    // Falsify the expected guard in the unmodified first mip and mark one
    // written byte as unchanged. The file checksum is valid. The reference
    // must catch both mismatches before any candidate is timed.
    let mut bad = s.clone();
    let image = &mut bad.resources[2];
    let written = image.before.iter().zip(&image.after).position(|(a, b)| a != b).unwrap();
    assert_ne!(written, 0);
    image.after[0] ^= 1;
    image.after[written] = image.before[written];
    let guard = Path::new("wrong-guard.pfd");
    bad.write_new(guard).unwrap();
    let r = cli(guard, false, |cmd| {
        cmd.args(["--trials", "1"]);
    });
    assert!(r["error"].as_str().unwrap().contains("first_byte=0"));
    assert_eq!(r["preflight"]["recorded"]["resources"][2]["mismatches"], 2);
    assert_eq!(r["preflight"]["recorded"]["resources"][2]["unchanged_byte_mismatches"], 1);
    assert!(r["samples"].as_array().unwrap().is_empty());
    assert!(r["pairs"].as_array().unwrap().is_empty());

    for r in &mut bad.resources {
        r.after.clone_from(&r.before);
    }
    let noop = Path::new("unchanged.pfd");
    bad.write_new(noop).unwrap();
    let r = cli(noop, false, |_| {});
    assert!(r["error"].as_str().unwrap().contains("no observable writes"));

    // A private no-pass build must not run on a cache-only host. Use a fresh
    // process with no tools or converter and keep the cached default eligible.
    let r = cli(file, false, |cmd| {
        cmd.args(["--trials", "2"])
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PATH", "/nonexistent")
            .env("METAL_IRCONVERTER_DYLIB", "/nonexistent");
    });
    assert!(r["error"].is_null(), "{r}");
    assert!(r["declines"]["native_unoptimized"].as_str().unwrap().contains("cache-only"));
    assert_eq!(r["distributions_ns"]["native_default"]["n"], 2, "{r}");
    assert!(r["distributions_ns"].get("native_unoptimized").is_none());
    assert!(r["distributions_ns"].get("linear_msc").is_none());
}
