//! A read-modify-write volume would accumulate on the second run if replay
//! failed to restore inputs. Its other mips are guards. The recorder checks
//! the selected mip against the fixture's CPU calculation.
#![cfg(target_os = "macos")]

mod support;

use d3d12_metal::metal::dispatch_snapshot::TimedReplay;
use d3d12_replay::dispatch::{compare, wait_for_capture, Binding, Descriptor, Runner, Snapshot};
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
            "replay" => exercise(&Snapshot::load(file).unwrap()),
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
            .env_remove("PORT_D3D12_DISPATCH_CAPTURE")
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
