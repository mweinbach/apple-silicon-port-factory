use super::{check_file, checked, cli, isolated, support::subset as fixture};
use d3d12_metal::metal::dispatch_snapshot::TimedReplay;
use d3d12_replay::dispatch::*;
use dxil_metal::{native::NativeBindings, native_dxil::Binding as Location};
use std::{fs, path::Path, process::Command, sync::Arc, time::Duration};

#[test]
fn indexed_plan_keeps_the_declaration_and_independent_users() {
    use dxil_metal::{native_dxil::indexed, RootParameterKind, RootSignature};
    let dxil = fixture::shader();
    let mut desc = fixture::root(fixture::COUNT);
    let rs = RootSignature::new_deferred(desc.clone());
    let rows = indexed::source(&dxil, &rs).unwrap();
    let a = indexed::texture_range(&rows).unwrap().unwrap();
    // Adding the nonzero base to the unconstrained i32 selector can
    // wrap. Keep the complete checked interval, including the fixed read.
    assert_eq!((a.space, a.register), (3, fixture::FIRST));
    assert_eq!(a.count, Some(fixture::COUNT));
    assert!(rows
        .iter()
        .any(|a| a.space == 3 && a.register == fixture::FIRST + 1 && !a.guarded_texture));
    // The full physical interval still needs to exist. A dense plan keeps
    // its ordinary budget and an ambiguous interior cannot be skipped.
    assert!(binding_plan(&dxil, &desc.to_rts0())
        .unwrap_err()
        .contains("oversized"));
    desc = fixture::root(32);
    let slots = binding_plan(&dxil, &desc.to_rts0()).unwrap();
    assert_eq!(slots.iter().filter(|s| s.space == 3).count(), 32);
    let RootParameterKind::DescriptorTable(ranges) = &mut desc.parameters[1].kind else {
        unreachable!()
    };
    let mut middle = ranges[0].clone();
    middle.base_shader_register += 13;
    middle.num_descriptors = 1;
    ranges.push(middle);
    assert!(binding_plan(&dxil, &desc.to_rts0()).is_err());
}

fn verify(file: &Path, discovery: bool) {
    let s = Snapshot::load(file).unwrap();
    check_file(file, &s);
    let omitted = u64::from(fixture::COUNT - if discovery { 2 } else { 6 });
    assert_eq!(s.omitted_texture_slots(), omitted);
    assert_eq!(s.unwritten_texture_slots(), usize::from(!discovery));
    assert_eq!(s.resources.len(), if discovery { 4 } else { 6 });
    assert!(s.bindings.len() < 20);
    let slots = s.slots().unwrap();
    for (slot, b) in slots.iter().zip(&s.bindings) {
        if slot.space == 3 {
            assert_eq!(slot.count, fixture::COUNT);
            let Binding::Table { index, descriptor } = b else {
                panic!()
            };
            assert_eq!(*index, fixture::BASE + slot.register - fixture::FIRST);
            match (discovery, slot.register - fixture::FIRST, descriptor) {
                (_, 1 | 2, Descriptor::Texture { .. }) => (),
                (false, 4, Descriptor::Texture { .. }) => (),
                (false, n, Descriptor::Texture { .. }) if n == fixture::COUNT - 1 => (),
                (false, 5, Descriptor::NullTextureSrv(d)) => assert_eq!(*d, fixture::NULL),
                (false, 6, Descriptor::UnwrittenTexture) => (),
                (_, _, Descriptor::OmittedTextures(_)) => (),
                _ => panic!("{slot:?} {b:?}"),
            }
        }
    }
    let output = s
        .resources
        .iter()
        .find(|r| r.before == vec![0xba; 64])
        .unwrap();
    assert_eq!(output.after, fixture::expected());
    let r = Runner::new(&s).unwrap();
    assert!(r.reference().unwrap_err().contains("guarded native"));
    assert!(r
        .compile_linear_msc()
        .unwrap_err()
        .contains("guarded native"));
    assert!(r
        .readback(&s.kernel, Layout::Linear(&[]))
        .unwrap_err()
        .contains("guarded native"));
    let mut other = s.kernel.clone();
    other.entry = "custom".into();
    assert!(r
        .run(&other, Layout::Compatible)
        .unwrap_err()
        .contains("guarded native"));
    assert!(s.requires_guarded_replay());

    let run = s
        .bindings
        .iter()
        .position(|b| {
            matches!(
                b,
                Binding::Table {
                    descriptor: Descriptor::OmittedTextures(_),
                    ..
                }
            )
        })
        .unwrap();
    for n in [0, 2, u32::MAX] {
        let mut bad = s.clone();
        let Binding::Table { descriptor, .. } = &mut bad.bindings[run] else {
            unreachable!()
        };
        *descriptor = Descriptor::OmittedTextures(n);
        assert!(bad.encode().is_err());
    }
    let mut bad = s.clone();
    let Binding::Table { index, .. } = &mut bad.bindings[run] else {
        unreachable!()
    };
    *index += 1;
    assert!(bad.validate().is_err());
    // Even single-slot subset tags belong to the one selected array.
    let mut bad = s.clone();
    let i = slots
        .iter()
        .position(|a| a.space == 0 && a.class == Class::Srv && a.register == 1)
        .unwrap();
    let Binding::Table { descriptor, .. } = &mut bad.bindings[i] else {
        unreachable!()
    };
    *descriptor = Descriptor::UnwrittenTexture;
    assert!(bad
        .slots()
        .unwrap_err()
        .contains("single Texture2D SRV array"));

    let native = r.compile_native().unwrap();
    let mut timed = TimedReplay::new(&s).unwrap();
    assert!(timed
        .sample(TimedReplay::RECORDED)
        .unwrap_err()
        .contains("guarded native"));
    assert!(timed
        .prepare_linear(&native)
        .unwrap_err()
        .contains("guarded native"));
    // Neither a copied cache key nor copied guard flags authorize another
    // library, including on the timed path sharing private heap storage.
    let mut forged = (*native).clone();
    forged.metallib = s.kernel.metallib.clone();
    assert!(r
        .readback_native(&forged)
        .unwrap_err()
        .contains("exact native artifact"));
    assert!(timed
        .prepare_native(Arc::new(forged))
        .unwrap_err()
        .contains("exact native artifact"));
    let mut forged = (*native).clone();
    let Some(NativeBindings::Dxil(rows)) = &mut forged.native_bindings else {
        unreachable!()
    };
    let mut ordinary = rows.iter().find(|a| a.guarded_texture).unwrap().clone();
    ordinary.guarded_texture = false;
    ordinary.index_value = None;
    ordinary.register = fixture::FIRST + 7;
    ordinary.count = Some(1);
    let Location::Table { index, .. } = &mut ordinary.binding else {
        unreachable!()
    };
    *index = 4 + 7;
    rows.push(ordinary);
    let err = r.readback_native(&forged).unwrap_err();
    assert!(err.contains("ordinary native selection"), "{err}");
    let mut forged = (*native).clone();
    let Some(NativeBindings::Dxil(rows)) = &mut forged.native_bindings else {
        unreachable!()
    };
    let a = rows.iter_mut().find(|a| a.guarded_texture).unwrap();
    let Location::Table { index, .. } = &mut a.binding else {
        unreachable!()
    };
    *index += 1;
    let err = r.readback_native(&forged).unwrap_err();
    assert!(err.contains("root location"), "{err}");

    let index = timed.prepare_native(native.clone()).unwrap();
    assert!(timed
        .sample(TimedReplay::RECORDED)
        .unwrap_err()
        .contains("guarded native"));
    if discovery {
        gpu_fault(r.readback_native(&native).unwrap_err(), None);
        gpu_fault(timed.sample(index).unwrap_err(), None);
        return;
    }
    let comparison = r.run_native(&native).unwrap();
    assert!(comparison.passed(), "{comparison}");
    for _ in 0..2 {
        let (_, bytes) = timed.sample(index).unwrap();
        assert!(compare(&s, &bytes).unwrap().passed());
    }
    assert!(timed
        .sample(TimedReplay::RECORDED)
        .unwrap_err()
        .contains("guarded native"));
    check_selected(&s, &native);
}

fn gpu_fault(err: String, register: Option<u32>) {
    eprintln!("expected GPU refusal: {err}");
    assert!(
        err.contains("rejected indexed texture SRV") && err.contains("space 3"),
        "{err}"
    );
    if let Some(reg) = register {
        assert!(err.contains(&format!("t{reg} ")), "{err}");
    }
}

fn check_selected(s: &Snapshot, native: &dxil_metal::CompiledShader) {
    let mut bad = s.clone();
    let aliased = s
        .slots()
        .unwrap()
        .iter()
        .position(|a| a.space == 3 && a.register == fixture::FIRST + 2)
        .unwrap();
    let Binding::Table { descriptor, .. } = &mut bad.bindings[aliased] else {
        unreachable!()
    };
    *descriptor = Descriptor::OmittedTextures(1);
    assert!(bad.validate().unwrap_err().contains("overlaps"));

    // A forged file can omit the fixed t8 read without violating physical
    // continuity. Compact its image IDs so the independent consumer check
    // is what stops the real native shader.
    let mut bad = s.clone();
    let fixed = s
        .slots()
        .unwrap()
        .iter()
        .position(|a| a.space == 3 && a.register == fixture::FIRST + 1)
        .unwrap();
    let Binding::Table { descriptor, .. } = &mut bad.bindings[fixed] else {
        unreachable!()
    };
    let Descriptor::Texture { resource: id, .. } = *descriptor else {
        unreachable!()
    };
    *descriptor = Descriptor::OmittedTextures(1);
    bad.resources.remove(id as usize);
    for b in &mut bad.bindings {
        if let Binding::Table {
            descriptor: Descriptor::Texture { resource, .. } | Descriptor::Buffer { resource, .. },
            ..
        } = b
        {
            assert_ne!(*resource, id);
            *resource -= u32::from(*resource > id);
        }
    }
    let err = Runner::new(&bad)
        .unwrap()
        .readback_native(native)
        .unwrap_err();
    assert!(err.contains("ordinary native selection"), "{err}");
    let null = s
        .bindings
        .iter()
        .position(|b| {
            matches!(
                b,
                Binding::Table {
                    descriptor: Descriptor::NullTextureSrv(_),
                    ..
                }
            )
        })
        .unwrap();
    for (i, value) in [
        (0, 0),
        (1, 1),
        (2, 0),
        (4, 15),
        (5, 0),
        (5, 16),
        (6, 1),
        (7, 1),
        (9, 1),
    ] {
        let mut bad = s.clone();
        let Binding::Table {
            descriptor: Descriptor::NullTextureSrv(w),
            ..
        } = &mut bad.bindings[null]
        else {
            unreachable!()
        };
        w[i] = value;
        assert!(bad.validate().is_err(), "accepted changed null word {i}");
    }

    // These are separate, synthetic inputs. Change only lane zero's job
    // in private copies. A selected explicit null must sample zero, while
    // a proven hole, an omission and an out-of-bounds register must fault.
    let jobs = s
        .resources
        .iter()
        .position(|r| r.desc.is_buffer() && r.before.len() == 16)
        .unwrap();
    let output = s
        .resources
        .iter()
        .position(|r| r.before == vec![0xba; 64])
        .unwrap();
    for n in [5u32, 6, 7, fixture::COUNT + 4] {
        let mut control = s.clone();
        control.resources[jobs].before[..4].copy_from_slice(&n.to_le_bytes());
        let result = Runner::new(&control).unwrap().readback_native(native);
        if n == 5 {
            let mut expected: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
            expected[jobs] = control.resources[jobs].before.clone();
            expected[output][..4].copy_from_slice(&0f32.to_le_bytes());
            assert_eq!(result.unwrap(), expected);
        } else {
            gpu_fault(result.unwrap_err(), Some(fixture::FIRST + n));
        }
    }
}

fn verify_mixed(file: &Path, missing_second: bool) {
    let mut s = Snapshot::load(file).unwrap();
    check_file(file, &s);
    assert_eq!(s.unwritten_raw_slots(), 6);
    let retained = if missing_second { 4 } else { 5 };
    assert_eq!(
        s.omitted_texture_slots(),
        u64::from(fixture::COUNT - retained)
    );
    let r = Runner::new(&s).unwrap();
    assert!(r.reference().unwrap_err().contains("guarded native"));
    let native = r.compile_native().unwrap();
    let Some(NativeBindings::Dxil(rows)) = &native.native_bindings else {
        unreachable!()
    };
    let mut readers: Vec<_> = rows
        .iter()
        .filter(|a| a.guarded_texture)
        .map(|a| (a.register, a.count.unwrap()))
        .collect();
    readers.sort_unstable();
    assert_eq!(
        readers,
        [
            (fixture::FIRST, fixture::COUNT),
            (fixture::FIRST + 8, fixture::COUNT - 8)
        ]
    );
    assert!(rows.iter().any(|a| a.space == 4 && a.guarded_raw));
    if missing_second {
        gpu_fault(
            r.readback_native(&native).unwrap_err(),
            Some(fixture::FIRST + 12),
        );
        return;
    }
    let comparison = r.run_native(&native).unwrap();
    assert!(comparison.passed(), "{comparison}");

    // Dropping the second requirement leaves exactly the same union of
    // registers. Admission still needs that independent source reader.
    let mut incomplete = (*native).clone();
    let Some(NativeBindings::Dxil(rows)) = &mut incomplete.native_bindings else {
        unreachable!()
    };
    rows.retain(|a| !a.guarded_texture || a.register == fixture::FIRST);
    let err = r.readback_native(&incomplete).unwrap_err();
    assert!(
        err.contains("guarded selections disagree with original DXIL"),
        "{err}"
    );

    // Keep every texture operand. Select the first raw hole only, using a
    // separate synthetic job in a private preimage. Its own report is fatal.
    let jobs = s
        .resources
        .iter_mut()
        .find(|r| r.desc.is_buffer() && r.before.len() == 32)
        .unwrap();
    jobs.before[16..20].copy_from_slice(&0u32.to_le_bytes());
    let err = Runner::new(&s)
        .unwrap()
        .readback_native(&native)
        .unwrap_err();
    eprintln!("expected independent raw refusal: {err}");
    assert!(err.contains("rejected indexed raw SRV t9 space 4"), "{err}");
}

fn rejected(cmd: &mut Command, reason: &str) {
    let out = cmd.output().unwrap();
    let msg = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!("{msg}");
    assert!(
        !out.status.success() && msg.contains(reason) && !msg.lines().any(|l| l == "MATCH"),
        "{msg}"
    );
}

#[test]
#[ignore = "requires Metal 4, the reference converter and Xcode Metal tools"]
fn texture_subset_round_trip() {
    if let Ok(case) = std::env::var("D3D12_REPLAY_TEST_CASE") {
        if let Some(label) = case.strip_prefix("verify/") {
            let file = Path::new("sample.pfd");
            match label {
                "mixed" | "missing-second" => verify_mixed(file, label == "missing-second"),
                _ => verify(file, label == "discovery"),
            }
            return;
        }
        fixture::record(&case).unwrap();
        let result = wait_for_capture(Duration::from_secs(60));
        match case.as_str() {
            "discovery" | "selected" | "mixed" | "missing-second" => {
                result.unwrap();
            }
            _ => {
                let err = result.unwrap_err();
                let expected = match case.as_str() {
                    "unknown" => "null texture ID",
                    "filled" | "changed" => "description changed",
                    "bytes" => "changed between recording and GPU execution",
                    "outside" => "outside the declared extent",
                    "wrong" => "does not name",
                    "default" => "oversized",
                    _ => unreachable!(),
                };
                assert!(err.contains(expected), "{err}");
                assert!(!Path::new("sample.pfd").exists());
            }
        }
        return;
    }
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "subset-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    for case in [
        "discovery",
        "selected",
        "mixed",
        "missing-second",
        "unknown",
        "changed",
        "filled",
        "bytes",
        "outside",
        "wrong",
        "default",
    ] {
        let dir = root.join(case);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.pfd");
        let mut cmd = isolated(std::env::current_exe().unwrap(), &dir);
        cmd.current_dir(&dir)
            .args([
                "--ignored",
                "--exact",
                "subset::texture_subset_round_trip",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("D3D12_REPLAY_TEST_CASE", case)
            .env("PORT_D3D12_DISPATCH_CAPTURE", &file);
        if case != "default" {
            let select = match case {
                "discovery" => "3:7=none".to_string(),
                "mixed" => format!("3:7=11,19,{}", fixture::FIRST + fixture::COUNT - 1),
                "missing-second" => format!("3:7=11,{}", fixture::FIRST + fixture::COUNT - 1),
                "outside" => format!("3:7={}", fixture::FIRST + fixture::COUNT),
                "wrong" => "0:1=none".to_string(),
                _ => format!("3:7=11,12,13,{}", fixture::FIRST + fixture::COUNT - 1),
            };
            cmd.env("PORT_D3D12_DISPATCH_TEXTURE_SUBSET", select);
        }
        eprintln!("{}", checked(&mut cmd));
        if matches!(case, "discovery" | "selected" | "mixed" | "missing-second") {
            eprintln!(
                "{}",
                checked(
                    cmd.env_remove("PORT_D3D12_DISPATCH_CAPTURE")
                        .env_remove("PORT_D3D12_DISPATCH_TEXTURE_SUBSET")
                        .env("D3D12_REPLAY_TEST_CASE", format!("verify/{case}"))
                )
            );
            let inspect = checked(cli(&dir, &file).arg("--inspect"));
            assert!(
                inspect.contains("omitted_texture_slots=") && inspect.contains("OmittedTextures("),
                "{inspect}"
            );
            for args in [
                &[][..],
                &["--linear-msc"],
                &["--metallib", "absent", "--entry", "custom"],
            ] {
                rejected(cli(&dir, &file).args(args), "requires --native");
            }
            rejected(
                isolated(env!("CARGO_BIN_EXE_d3d12-replay"), &dir)
                    .arg("--measure-dispatch")
                    .arg(&file),
                "paired timing needs recorded execution",
            );
            // First use an empty cache. Then supply only the saved result
            // while the converter is missing and PATH has no Metal tools.
            let cached = || {
                let mut cmd = cli(&dir, &file);
                cmd.arg("--native").env("PATH", dir.join("empty-home"));
                cmd
            };
            rejected(&mut cached(), "compiling strict native candidate");
            let mut cached = cached();
            cached.env("PORT_SHADER_CACHE_FALLBACK", dir.join("shaders"));
            let fault = matches!(case, "discovery" | "missing-second");
            if fault {
                rejected(&mut cached, "rejected indexed texture SRV");
            } else {
                let text = checked(&mut cached);
                eprintln!("{text}");
                let omitted = fixture::COUNT - if case == "mixed" { 5 } else { 6 };
                assert!(
                    text.contains("producer=native-dxil")
                        && text.contains(&format!("omitted_texture_slots={omitted}"))
                );
                assert!(text.contains("Recorded replay unavailable"));
                assert_eq!(text.lines().filter(|l| *l == "MATCH").count(), 1);
            }
            let report = super::json_report(&mut cached, if fault { "error" } else { "match" });
            assert_eq!(report["mode"], "native");
            assert_eq!(report["capture"]["guarded_native_required"], true);
            assert_eq!(report["recorded_skipped"], true);
            assert!(report["recorded"].is_null());
            assert_eq!(report["candidate_artifact"]["producer"], "native-dxil");
            if fault {
                assert!(report["candidate"].is_null());
                assert!(report["error"]
                    .as_str()
                    .unwrap()
                    .contains("rejected indexed texture SRV"));
            } else {
                assert_eq!(report["candidate"]["matched"], true);
                assert_eq!(report["candidate"]["total_mismatches"], 0);
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}
