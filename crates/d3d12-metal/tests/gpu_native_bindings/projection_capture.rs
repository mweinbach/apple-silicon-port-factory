//! Capture legal reference outputs in a separate process. The stock
//! observer can check the mismatched write on a discarded recording
//! without ever submitting the mismatched reference kernel.
use super::*;
use d3d12_metal::metal::dispatch_snapshot::*;
use std::{path::Path, time::Duration};

pub fn run(
    name: &str,
    check_untracked: bool,
    observe: impl Fn(&Queue, bool),
    reference: impl Fn(&Queue),
    replay: impl Fn(Snapshot),
) {
    run_with_error(
        name,
        check_untracked.then_some("requires the original tracked 2D or array SRV write"),
        observe,
        reference,
        replay,
    );
}

pub fn run_with_error(
    name: &str,
    untracked_error: Option<&str>,
    observe: impl Fn(&Queue, bool),
    reference: impl Fn(&Queue),
    replay: impl Fn(Snapshot),
) {
    if let Ok(phase) = env::var("PORT_TEST_NATIVE_CHILD") {
        let file = env::current_dir().unwrap().join("matching.pfd");
        let wait = || wait_for_capture(Duration::from_secs(30));
        match phase.as_str() {
            "discard" | "untracked" => {
                let tracked = phase == "discard";
                let q = Queue::new(ListType::Direct, "discard projection capture").unwrap();
                observe(&q, tracked);
                // Only a validated recording attaches the pending copies.
                let reason = if tracked {
                    "recording discarded without successful submission"
                } else {
                    untracked_error.unwrap()
                };
                let err = wait().unwrap_err();
                assert!(err.contains(reason), "{err}");
                assert!(!file.exists());
            }
            "record" => {
                let q = Queue::new(ListType::Direct, "legal capture").unwrap();
                reference(&q);
                assert_eq!(wait().unwrap(), file);
            }
            "replay" => {
                replay(Snapshot::load(&file).unwrap());
                converters::assert_no_converters();
            }
            _ => panic!("unknown phase"),
        }
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "projection-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let file = dir.join("matching.pfd");
    for phase in ["untracked", "discard", "record", "replay"] {
        if phase == "untracked" && untracked_error.is_none() {
            continue;
        }
        let compiler = if phase == "replay" { "native" } else { "msc" };
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--ignored",
            "--exact",
            name,
            "--test-threads=1",
            "--nocapture",
        ])
        .current_dir(&dir)
        .env("PORT_TEST_NATIVE_CHILD", phase)
        .env("PORT_SHADER_COMPILER", compiler)
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env("PORT_SHADER_CACHE", dir.join("shaders"))
        .env("PORT_PSO_CACHE", dir.join("psos"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_MANIFEST", "0")
        .env("PORT_PSO_MANIFEST", "0")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("PORT_D3D12_DISPATCH_CAPTURE")
        .env_remove("PORT_D3D12_DISPATCH_TRIGGER")
        .env_remove("PORT_D3D12_DISPATCH_GROUPS")
        .env_remove("PORT_D3D12_DISPATCH_RECIPE");
        if compiler == "msc" {
            cmd.env("PORT_D3D12_DISPATCH_CAPTURE", &file)
                .env("PORT_D3D12_DISPATCH_INDEX", "0");
        } else {
            cmd.env("METAL_IRCONVERTER_DYLIB", dir.join("missing"));
        }
        assert!(cmd.status().unwrap().success(), "{phase} child failed");
    }
    fs::remove_dir_all(dir).unwrap();
}

pub fn descriptor(s: &mut Snapshot, index: u32) -> &mut Descriptor {
    s.bindings
        .iter_mut()
        .find_map(|b| match b {
            Binding::Table {
                index: i,
                descriptor,
            } if *i == index => Some(descriptor),
            _ => None,
        })
        .unwrap()
}

pub fn guarded_only(s: &Snapshot) {
    assert!(s.requires_guarded_replay());
    let shader = s.compile_native_identified().unwrap().0;
    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    for layout in [Layout::Compatible, Layout::Linear(&[])] {
        assert!(execute(s, &s.kernel, layout)
            .unwrap_err()
            .contains("guarded native"));
    }
    let mut wrong = (*shader).clone();
    wrong.function_name.push('_');
    assert!(execute_native(s, &wrong)
        .unwrap_err()
        .contains("exact native artifact"));
    assert_eq!(execute_native(s, &shader).unwrap(), after);
    let mut timing = TimedReplay::new(s).unwrap();
    assert!(timing.sample(TimedReplay::RECORDED).is_err());
    assert!(timing.prepare_linear(&shader).is_err());
    assert!(timing.prepare_native(Arc::new(wrong)).is_err());
    let test = timing.prepare_native(shader).unwrap();
    for _ in 0..2 {
        assert_eq!(timing.sample(test).unwrap().1, after);
    }
}

// Rebuild the recipe for the alias control. Rejection must come from
// checking every consumer of the private slot, even on snapshot load.
pub fn shared_table_error(mut bad: Snapshot, shared: &RootSignature) -> String {
    use dxil_metal::{
        hash::hash128,
        pso_manifest::{encode_recipe, PsoRecipe},
    };
    bad.root_signature = shared.desc().to_rts0();
    bad.root.truncate(shared.layout().size as usize);
    bad.identity.recipe = hash128(&encode_recipe(&PsoRecipe::Compute {
        rs_hash: hash128(&bad.root_signature),
        cs_hash: hash128(&bad.dxil),
        pin_tg: bad.identity.pin_tg,
        immut_opt: bad.identity.immutable,
    }));
    bad.validate().unwrap_err()
}
