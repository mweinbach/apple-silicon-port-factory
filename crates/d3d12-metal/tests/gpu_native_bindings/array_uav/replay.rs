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
    let mut phases = vec![
        "discard",
        "hole",
        "failed",
        "hole-gap",
        "failed-gap",
        "untracked",
        "changed",
        "changed-gap",
        "matching",
        "null",
        "null-gap",
    ];
    if super::super::packed::verified() {
        phases.extend(rg8::CAPTURES);
        phases.extend(r11::CAPTURES);
    } else {
        eprintln!("Skipping additional array reference dispatches on an unqualified device");
    }
    phases.extend(["native", "cache-only", "miss"]);
    for phase in phases {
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
    let file = env::current_dir().unwrap().join(phase);
    let error = if rg8::CAPTURES.contains(&phase) {
        rg8::capture(&q, phase);
        ""
    } else if r11::CAPTURES.contains(&phase) {
        r11::capture(&q, phase);
        ""
    } else {
        let (case, error) = match phase {
            "discard" => (
                Case::Discard,
                "recording discarded without successful submission",
            ),
            "hole" => (Case::Hole, "disagree with the recorded write"),
            // A tracked failed write is rejected before texture lookup.
            // A successfully created null UAV has its own passing case.
            "failed" => (Case::Failed, "D3D descriptor creation failed"),
            "hole-gap" => (Case::HoleGap, "disagree with the recorded write"),
            "failed-gap" => (Case::FailedGap, "D3D descriptor creation failed"),
            "untracked" => (Case::Untracked, "original tracked writes"),
            "changed" => (Case::ReplaceNull, "D3D description changed"),
            "changed-gap" => (Case::ReplaceGap, "D3D description changed"),
            "null-gap" => (Case::NullGap, ""),
            "matching" | "null" => (Case::Matching, ""),
            _ => panic!("unknown phase"),
        };
        exercise(&q, 1, true, phase != "matching", case);
        error
    };
    let capture = wait_for_capture(Duration::from_secs(30));
    if error.is_empty() {
        assert_eq!(capture.unwrap(), file);
    } else {
        let e = capture.unwrap_err();
        assert!(e.contains(error), "{phase}: {e}");
        if matches!(phase, "failed" | "failed-gap") {
            let register = if phase == "failed" { 4 } else { 1 };
            let slot = format!("class: Uav, space: 0, register: {register},");
            assert!(e.contains(&slot), "{phase}: {e}");
        }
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

fn project(s: &mut Snapshot, textures: u32) {
    for i in 0..textures {
        match slot(s, i) {
            Descriptor::Texture { view, origin, .. } => {
                view.ty = 2;
                *origin = Some(if i == 0 {
                    ViewDesc::Default
                } else {
                    let Some(ViewDesc::Explicit(w)) = origin else {
                        panic!()
                    };
                    ViewDesc::Explicit([w[0], 4, view.mips.0, 0, 0, 0, 0, 0, 0, 0])
                });
            }
            Descriptor::NullTextureUav(w) => {
                assert_eq!(w[1..], [5, 3, 0, 1, 0, 0, 0, 0, 0]);
                *w = [w[0], 4, 0, 0, 0, 0, 0, 0, 0, 0];
            }
            _ => panic!("missing original array member"),
        }
    }
}

fn playback(phase: &str) {
    let mut s = Snapshot::load("null").unwrap();
    assert_eq!(s.dxil, SHADER);
    assert_eq!(
        *slot(&mut s, 4),
        Descriptor::NullTextureUav([28, 5, 3, 0, 1, 0, 0, 0, 0, 0])
    );
    assert_eq!(s.null_texture_uavs(), 1);
    assert!(!s.requires_array_uav_projection().unwrap());
    assert!(s.requires_guarded_replay());
    let result = s.compile_native_identified();
    if phase == "miss" {
        let e = result.unwrap_err();
        assert!(e.contains("cache"), "{e}");
        if super::super::packed::verified() {
            for name in ["rg8-single", "rg8-range", "r11-single"] {
                let s = Snapshot::load(name).unwrap();
                let e = s.compile_native_identified().unwrap_err();
                assert!(e.contains("cache"), "{e}");
            }
        }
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
    replay_gap(&shader, &filled);
    project(&mut full, 5);
    assert!(full.requires_guarded_replay() && full.requires_array_uav_projection().unwrap());
    assert_eq!(execute_native(&full, &shader).unwrap(), bytes);

    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert_eq!(execute_native(&s, &shader).unwrap(), after);
    project(&mut s, 5);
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
    if super::super::packed::verified() {
        for name in rg8::CAPTURES.into_iter().chain(r11::CAPTURES) {
            replay_typed(name, phase);
        }
    }
    converters::assert_no_converters();
}

fn replay_gap(shader: &dxil_metal::CompiledShader, filled: &dxil_metal::CompiledShader) {
    let mut gap = Snapshot::load("null-gap").unwrap();
    assert_eq!(gap.null_texture_uavs(), 2);
    assert_eq!(
        *slot(&mut gap, 1),
        Descriptor::NullTextureUav([28, 5, 1, 0, 1, 0, 0, 0, 0, 0])
    );
    assert!(gap.requires_guarded_replay() && !gap.requires_array_uav_projection().unwrap());
    let expected: Vec<_> = gap.resources.iter().map(|r| r.after.clone()).collect();
    assert_eq!(execute_native(&gap, shader).unwrap(), expected);
    for (i, value) in [(0, 42), (1, 1), (2, 15), (3, 2048), (4, 0), (5, 1), (9, 1)] {
        let mut bad = gap.clone();
        let Descriptor::NullTextureUav(w) = slot(&mut bad, 1) else {
            panic!()
        };
        w[i] = value;
        assert!(bad.encode().is_err(), "invalid gap word {i}");
    }
    *slot(&mut gap, 1) = Descriptor::UnwrittenTexture;
    assert!(gap.encode().is_err());
    let null = Descriptor::NullTextureUav([28, 4, 0, 0, 0, 0, 0, 0, 0, 0]);
    *slot(&mut gap, 1) = null.clone();
    let mut gap = Snapshot::decode(&gap.encode().unwrap()).unwrap();
    assert_eq!(*slot(&mut gap, 1), null);
    assert!(gap.requires_array_uav_projection().unwrap());
    assert!(execute(&gap, &gap.kernel, Layout::Compatible).is_err());
    assert!(execute_native(&gap, filled)
        .unwrap_err()
        .contains("selections disagree"));
    assert_eq!(execute_native(&gap, shader).unwrap(), expected);
    *slot(&mut gap, 0) = null;
    assert!(gap.validate().unwrap_err().contains("array UAV null"));
}

fn replay_typed(name: &str, phase: &str) {
    let mut s = Snapshot::load(name).unwrap();
    let packed = r11::CAPTURES.contains(&name);
    let textures = if packed { 4 } else { 5 };
    assert_eq!(
        s.null_texture_uavs(),
        usize::from(!matches!(name, "rg8-whole" | "r11-all" | "r11-whole"))
    );
    assert!(!s.requires_array_uav_projection().unwrap());
    let (shader, _, backend) = s.compile_native_identified().unwrap();
    if phase == "cache-only" {
        assert_eq!(backend, dxil_metal::BackendKind::CacheOnly);
    }
    // The MSC capture process already compared every pixel and report
    // against the independent oracle. Keep all original descriptors.
    assert_eq!(s.bindings.len(), textures as usize + 1);
    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert_eq!(execute_native(&s, &shader).unwrap(), after);
    match name {
        "rg8-single" | "r11-single" => {
            project(&mut s, textures);
            let s = Snapshot::decode(&s.encode().unwrap()).unwrap();
            assert!(s.requires_array_uav_projection().unwrap());
            assert!(execute(&s, &s.kernel, Layout::Compatible)
                .unwrap_err()
                .contains("guarded native"));
            assert_eq!(execute_native(&s, &shader).unwrap(), after);
        }
        "rg8-range" | "r11-range" => {
            let mut bad = s.clone();
            let Descriptor::Texture { view, origin, .. } = slot(&mut bad, 3) else {
                panic!()
            };
            let Some(ViewDesc::Explicit(w)) = origin else {
                panic!()
            };
            assert_eq!(view.slices, (1, if packed { 4 } else { 2 }));
            view.slices.0 = 2;
            w[3] = 2;
            assert!(bad
                .validate()
                .unwrap_err()
                .contains("overlapping array UAV views"));

            if !packed {
                let mut bad = s.clone();
                let Descriptor::Texture { resource, .. } = *slot(&mut bad, 0) else {
                    panic!()
                };
                bad.resources[resource as usize].desc.Format = 48;
                assert!(bad
                    .validate()
                    .unwrap_err()
                    .contains("matching typed storage"));
            }

            let mut bad = s.clone();
            let Descriptor::Texture {
                origin: Some(ViewDesc::Explicit(w)),
                ..
            } = slot(&mut bad, 0)
            else {
                panic!()
            };
            w[0] = 0;
            assert!(bad
                .validate()
                .unwrap_err()
                .contains("matching typed storage"));
        }
        "rg8-null" | "r11-null" => {
            // Two ordinary slots, one of which loads. Even with no mixed
            // coherence they must not share this additional format.
            let mut bad = s.clone();
            *slot(&mut bad, 0) = slot(&mut bad, 2).clone();
            assert!(bad
                .validate()
                .unwrap_err()
                .contains("overlapping array UAV accesses"));
            for w in [
                [50, 5, 0, 0, 1, 0, 0, 0, 0, 0],
                [if packed { 26 } else { 49 }, 4, 0, 0, 0, 0, 0, 0, 0, 0],
            ] {
                let mut bad = s.clone();
                *slot(&mut bad, 3) = Descriptor::NullTextureUav(w);
                assert!(bad.validate().unwrap_err().contains("array UAV null"));
            }
        }
        "rg8-whole" | "r11-all" | "r11-whole" => {
            assert!(!s.requires_guarded_replay());
            assert_eq!(execute(&s, &s.kernel, Layout::Compatible).unwrap(), after);
        }
        _ => unreachable!(),
    }
    eprintln!("{name} {phase} matched all captured bytes");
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
