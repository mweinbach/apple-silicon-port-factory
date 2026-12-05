//! Only submit matching views to the reference shader. Preserve every
//! byte of that independent readback when testing native projections.
use super::*;
use d3d12_metal::metal::dispatch_snapshot::*;
use dxil_metal::native::NativeBindings;
use std::{path::Path, time::Duration};

#[test]
#[ignore = "physical capture, offline native translation and fresh cache playback"]
fn stock_capture() {
    if let Ok(phase) = env::var("PORT_TEST_NATIVE_CHILD") {
        match phase.as_str() {
            "native" | "cache-only" | "miss" => playback(&phase),
            _ => capture(&phase),
        }
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "array-uav-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    for phase in [
        "discard",
        "hole",
        "failed",
        "untracked",
        "changed",
        "matching",
        "null",
        "native",
        "cache-only",
        "miss",
    ] {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--ignored",
            "--exact",
            "array_uav::replay::stock_capture",
            "--test-threads=1",
            "--nocapture",
        ])
        .current_dir(&dir)
        .env("PORT_TEST_NATIVE_CHILD", phase)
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
        if matches!(phase, "native" | "cache-only" | "miss") {
            cmd.env("PORT_SHADER_COMPILER", "native")
                .env("METAL_IRCONVERTER_DYLIB", dir.join("absent.dylib"));
            if phase != "native" {
                cmd.env_remove("PORT_SHADER_COMPILER")
                    .env("PORT_SHADER_BACKEND", "cache-only")
                    .env(
                        "PORT_SHADER_FINGERPRINT",
                        fs::read_to_string(dir.join("namespace")).unwrap(),
                    )
                    .env("PATH", dir.join("absent"));
            }
            if phase == "miss" {
                cmd.env("PORT_SHADER_CACHE", dir.join("empty"));
            }
        } else {
            cmd.env("PORT_SHADER_COMPILER", "msc")
                .env("PORT_D3D12_DISPATCH_CAPTURE", dir.join(phase))
                .env("PORT_D3D12_DISPATCH_INDEX", "0");
        }
        assert!(cmd.status().unwrap().success(), "{phase} child failed");
    }
    fs::remove_dir_all(dir).unwrap();
}

fn capture(phase: &str) {
    let q = Queue::new(ListType::Direct, "array UAV capture").unwrap();
    let (case, error) = match phase {
        "discard" => (
            Case::Discard,
            "recording discarded without successful submission",
        ),
        "hole" => (Case::Hole, "disagree with the recorded write"),
        "failed" => (Case::Failed, "null texture ID"),
        "untracked" => (Case::Untracked, "original tracked writes"),
        "changed" => (Case::ReplaceNull, "D3D description changed"),
        "matching" | "null" => (Case::Matching, ""),
        _ => panic!("unknown phase"),
    };
    exercise(&q, 1, true, phase != "matching", case);
    let file = env::current_dir().unwrap().join(phase);
    let capture = wait_for_capture(Duration::from_secs(30));
    if error.is_empty() {
        assert_eq!(capture.unwrap(), file);
    } else {
        let e = capture.unwrap_err();
        assert!(e.contains(error), "{phase}: {e}");
        assert!(!file.exists());
    }
}

fn slot(s: &mut Snapshot, register: u32) -> &mut Descriptor {
    s.bindings
        .iter_mut()
        .find_map(|b| match b {
            Binding::Table { index, descriptor } if *index == register + 1 => Some(descriptor),
            _ => None,
        })
        .unwrap()
}

fn project(s: &mut Snapshot) {
    for i in 0..5 {
        match slot(s, i) {
            Descriptor::Texture { view, origin, .. } => {
                view.ty = 2;
                *origin = Some(if i == 0 {
                    ViewDesc::Default
                } else {
                    ViewDesc::Explicit([10, 4, view.mips.0, 0, 0, 0, 0, 0, 0, 0])
                });
            }
            Descriptor::NullTextureUav(w) => {
                assert_eq!(*w, [28, 5, 3, 0, 1, 0, 0, 0, 0, 0]);
                *w = [28, 4, 0, 0, 0, 0, 0, 0, 0, 0];
            }
            _ => panic!("missing original array member"),
        }
    }
}

fn playback(phase: &str) {
    let mut s = Snapshot::load("null").unwrap();
    assert_eq!(s.dxil, SHADER);
    assert_eq!(s.null_texture_uavs(), 1);
    assert!(!s.requires_array_uav_projection().unwrap());
    assert!(s.requires_guarded_replay());
    let result = s.compile_native_identified();
    if phase == "miss" {
        let e = result.unwrap_err();
        assert!(e.contains("cache"), "{e}");
        converters::assert_no_converters();
        return;
    }
    let (shader, namespace, backend) = result.unwrap();
    if phase == "native" {
        fs::write("namespace", namespace).unwrap();
    } else {
        assert_eq!(backend, dxil_metal::BackendKind::CacheOnly);
    }
    // Even with no projection or null tag, a missing selector can only
    // be proved against the original program and its exact translation.
    let mut full = Snapshot::load("matching").unwrap();
    assert!(!full.requires_guarded_replay());
    let bytes: Vec<_> = full.resources.iter().map(|r| r.after.clone()).collect();
    assert_eq!(execute_native(&full, &shader).unwrap(), bytes);
    let mut wrong = (*shader).clone();
    wrong.function_name.push('_');
    assert!(execute_native(&full, &wrong)
        .unwrap_err()
        .contains("exact native artifact"));
    let mut filled = (*shader).clone();
    let Some(NativeBindings::Dxil(rows)) = &mut filled.native_bindings else {
        panic!()
    };
    let mut fake = rows.iter().find(|a| a.register == 2).unwrap().clone();
    fake.register = 1;
    fake.binding = dxil_metal::native_dxil::Binding::Table {
        offset: 0,
        index: 2,
    };
    rows.push(fake);
    assert!(execute_native(&full, &filled)
        .unwrap_err()
        .contains("selections disagree"));
    project(&mut full);
    assert!(full.requires_guarded_replay() && full.requires_array_uav_projection().unwrap());
    assert_eq!(execute_native(&full, &shader).unwrap(), bytes);

    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert_eq!(execute_native(&s, &shader).unwrap(), after);
    project(&mut s);
    let s = Snapshot::decode(&s.encode().unwrap()).unwrap();
    assert_eq!(s.bindings.len(), 6);
    assert_eq!(s.resources.len(), 2);
    assert!(s.requires_guarded_replay() && s.requires_array_uav_projection().unwrap());
    for layout in [Layout::Compatible, Layout::Linear(&[])] {
        assert!(execute(&s, &s.kernel, layout)
            .unwrap_err()
            .contains("guarded native"));
    }
    assert!(execute_native(&s, &wrong)
        .unwrap_err()
        .contains("exact native artifact"));
    assert_eq!(execute_native(&s, &shader).unwrap(), after);
    // Removing a used selector must not turn it into a second gap.
    let mut missing = (*shader).clone();
    let Some(NativeBindings::Dxil(rows)) = &mut missing.native_bindings else {
        panic!()
    };
    rows.retain(|a| a.register != 2);
    assert!(execute_native(&s, &missing)
        .unwrap_err()
        .contains("selections disagree"));
    let mut timing = TimedReplay::new(&s).unwrap();
    assert!(timing.sample(TimedReplay::RECORDED).is_err());
    assert!(timing.prepare_linear(&shader).is_err());
    assert!(timing.prepare_native(Arc::new(wrong)).is_err());
    let i = timing.prepare_native(shader).unwrap();
    for _ in 0..2 {
        assert_eq!(timing.sample(i).unwrap().1, after);
    }
    drop(timing);
    reject_mutations(&s);
    converters::assert_no_converters();
}

fn reject_mutations(s: &Snapshot) {
    for (i, value) in [(0, 42), (1, 1), (2, 15), (3, 1), (4, 1), (9, 1)] {
        let mut bad = s.clone();
        let Descriptor::NullTextureUav(w) = slot(&mut bad, 4) else {
            panic!()
        };
        w[i] = value;
        assert!(bad.encode().is_err());
    }
    for i in 0..10 {
        let mut bad = s.clone();
        let Descriptor::Texture {
            origin,
            view,
            metadata,
            ..
        } = slot(&mut bad, 1)
        else {
            panic!()
        };
        let Some(ViewDesc::Explicit(w)) = origin else {
            panic!()
        };
        // Even the statically unselected member must retain an exact view.
        match i {
            0 => *origin = None,
            1 => w[0] = 42,
            2 => w[2] += 1,
            3 => w[3] = 1,
            4 => w[9] = 1,
            5 => view.ty = 3,
            6 => view.mips.1 = 2,
            7 => view.slices.0 = 1,
            8 => *metadata = 1,
            9 => view.swizzle = 0,
            _ => unreachable!(),
        }
        assert!(bad.encode().is_err(), "invalid view mutation {i}");
    }
    let mut bad = s.clone();
    *slot(&mut bad, 0) = slot(&mut bad, 3).clone();
    assert!(bad
        .validate()
        .unwrap_err()
        .contains("overlapping array UAV accesses"));
    let mut bad = s.clone();
    let Descriptor::Texture { view, origin, .. } = slot(&mut bad, 3) else {
        panic!()
    };
    view.ty = 3;
    *origin = Some(ViewDesc::Explicit([10, 5, 1, 0, 1, 0, 0, 0, 0, 0]));
    assert!(bad
        .validate()
        .unwrap_err()
        .contains("overlapping array UAV views"));
    let mut bad = s.clone();
    *slot(&mut bad, 0) = slot(&mut bad, 4).clone();
    assert!(bad.validate().unwrap_err().contains("array UAV null"));
    let mut bad = s.clone();
    *slot(&mut bad, 4) = Descriptor::UnwrittenTexture;
    assert!(bad.encode().is_err());
    let mut bad = s.clone();
    bad.bindings.remove(1);
    assert!(bad.encode().is_err());
}
