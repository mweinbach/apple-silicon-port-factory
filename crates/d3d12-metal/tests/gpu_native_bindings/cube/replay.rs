//! Observe the mismatch at recording and discard it. Submit only matching
//! dimensions to the reference producer, keeping that legal output oracle
//! for isolated native replay.
use super::*;
use d3d12_metal::metal::dispatch_snapshot::*;
use std::{path::Path, time::Duration};

#[test]
#[ignore = "requires Metal 4, the reference converter and offline Metal tools"]
fn projected_capture() {
    if let Ok(phase) = env::var("PORT_TEST_NATIVE_CHILD") {
        let file = env::current_dir().unwrap().join("matching.pfd");
        let wait = || wait_for_capture(Duration::from_secs(30));
        match phase.as_str() {
            "discard" => {
                let q = Queue::new(ListType::Direct, "discard unsubmitted cube capture").unwrap();
                exercise(&q, Case::RecordOnly);
                // This error is only possible after metadata validation
                // and attachment of the pending GPU copies.
                let err = wait().unwrap_err();
                assert!(
                    err.contains("recording discarded without successful submission"),
                    "{err}"
                );
                assert!(!file.exists());
            }
            "record" => {
                let q = Queue::new(ListType::Direct, "legal cube capture").unwrap();
                exercise(&q, Case::Reference);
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
        "cube-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let file = dir.join("matching.pfd");
    for (phase, compiler) in [("discard", "msc"), ("record", "msc"), ("replay", "native")] {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--ignored",
            "--exact",
            "cube::replay::projected_capture",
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

fn descriptor(s: &mut Snapshot, index: u32) -> &mut Descriptor {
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

fn replay(mut s: Snapshot) {
    assert_eq!(s.dxil, SHADER);
    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert!(!s.requires_guarded_replay());
    assert_eq!(execute(&s, &s.kernel, Layout::Compatible).unwrap(), after);
    let shader = s.compile_native_identified().unwrap().0;
    assert_eq!(execute_native(&s, &shader).unwrap(), after);
    let array = descriptor(&mut s, 0).clone();
    *descriptor(&mut s, 1) = array;
    // Keep separate slots for the mutation tests. Otherwise a rejection
    // could simply mean the two descriptions of one heap entry disagree.
    let separate = s.clone();
    separate.validate().unwrap();
    // Both parameters now address the same guest slot. The second one
    // must retain its original CubeArray view throughout replay.
    for b in &mut s.bindings {
        if let Binding::Table { index, .. } = b {
            if *index == 0 {
                *index = 1;
            }
        }
    }
    let s = Snapshot::decode(&s.encode().unwrap()).unwrap();
    assert!(s.requires_guarded_replay() && s.requires_cube_projection().unwrap());
    for layout in [Layout::Compatible, Layout::Linear(&[])] {
        assert!(execute(&s, &s.kernel, layout)
            .unwrap_err()
            .contains("guarded native"));
    }
    let mut wrong = (*shader).clone();
    wrong.function_name.push('_');
    assert!(execute_native(&s, &wrong)
        .unwrap_err()
        .contains("exact native artifact"));
    assert_eq!(execute_native(&s, &shader).unwrap(), after);
    let mut timing = TimedReplay::new(&s).unwrap();
    assert!(timing.sample(TimedReplay::RECORDED).is_err());
    assert!(timing.prepare_linear(&shader).is_err());
    assert!(timing.prepare_native(Arc::new(wrong)).is_err());
    let test = timing.prepare_native(shader).unwrap();
    for _ in 0..2 {
        assert_eq!(timing.sample(test).unwrap().1, after);
    }
    drop(timing);
    for n in 0..10 {
        let mut bad = separate.clone();
        let Descriptor::Texture {
            origin,
            view,
            metadata,
            ..
        } = descriptor(&mut bad, 1)
        else {
            panic!()
        };
        let Some(ViewDesc::Explicit(w)) = origin else {
            panic!()
        };
        match n {
            0 => *origin = None,
            1 => w[7] = 2,
            2 => view.slices.0 = 6,
            3 => view.mips = (1, 5),
            4 => w[8] = 0.25f32.to_bits(),
            5 => w[2] = 0x1a0a,
            6 => *metadata = 1,
            7 => w[9] = 123,  // non-canonical origin
            8 => view.ty = 5, // disguise the array as a Metal cube
            9 => w[1] = 9,    // disguise it in the D3D write instead
            _ => unreachable!(),
        }
        assert!(bad.requires_guarded_replay());
        let err = bad.encode().unwrap_err();
        assert!(
            err.contains("projected cube"),
            "mutation {n} failed with {err}"
        );
    }
    // Putting both declarations at the same offset in *one* parameter
    // leaves no place for two different Metal types. Reject on load too.
    use dxil_metal::{
        hash::hash128,
        pso_manifest::{encode_recipe, PsoRecipe},
    };
    let mut bad = s;
    let shared = overlapping(RootSignatureDesc::from_rts0(&bad.root_signature).unwrap());
    bad.root_signature = shared.desc().to_rts0();
    bad.root.truncate(shared.layout().size as usize);
    bad.identity.recipe = hash128(&encode_recipe(&PsoRecipe::Compute {
        rs_hash: hash128(&bad.root_signature),
        cs_hash: hash128(&bad.dxil),
        pin_tg: bad.identity.pin_tg,
        immut_opt: bad.identity.immutable,
    }));
    assert!(bad
        .validate()
        .unwrap_err()
        .contains("original cube-array slot"));
}
