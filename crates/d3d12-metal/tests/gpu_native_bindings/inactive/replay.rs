//! Capture has to wait for the GPU copies before it can accept a mismatch.
//! Even a caller editing a decoded snapshot must pass the proof again.
use super::*;
use d3d12_metal::metal::dispatch_snapshot::*;
use std::{path::Path, time::Duration};

#[test]
#[ignore = "requires Metal 4, the reference converter and the offline Metal compiler"]
fn captured_predicate() {
    if let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") {
        let file = Path::new(&file);
        if env::var_os("PORT_D3D12_DISPATCH_CAPTURE").is_some() {
            capture(file);
        } else {
            replay(Snapshot::load(file).unwrap());
        }
        return;
    }
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "predicate-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    for case in [
        "dimension",
        "stride",
        "stale",
        "both",
        "float-only",
        "integer-only",
        "stale-float",
    ] {
        let file = root.join(case);
        for compiler in ["msc", "native"] {
            let mut cmd = Command::new(env::current_exe().unwrap());
            cmd.args([
                "--ignored",
                "--exact",
                "inactive::replay::captured_predicate",
                "--test-threads=1",
                "--nocapture",
            ])
            .env("PORT_TEST_NATIVE_CHILD", &file)
            .env("PORT_SHADER_COMPILER", compiler)
            .env("PORT_SHADER_BACKEND", "inprocess")
            .env("PORT_SHADER_CACHE", root.join("shaders"))
            .env("PORT_PSO_CACHE", root.join("psos"))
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
            }
            assert!(cmd.status().unwrap().success(), "{compiler} {case}");
            if case.starts_with("stale") {
                assert!(!file.exists());
                break;
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

fn capture(file: &Path) {
    let q = Queue::new(ListType::Direct, "record conditional inputs").unwrap();
    if ["both", "float-only", "integer-only", "stale-float"]
        .iter()
        .any(|case| file.ends_with(case))
    {
        return independent(&q, file);
    }
    let f = Fixture::new();
    if file.ends_with("stride") {
        f.structured(12);
    } else {
        f.texture(false);
    }
    let stale = file.ends_with("stale");
    // The negative case exits before the test on every lane. Never ask the
    // reference kernel to read an incompatible descriptor. Its capture still
    // needs the stronger preimage proof, even when no bytes changed.
    let first = if stale { 2 } else { 0 };
    let dst = f.destination_cb();
    f.params(first, 2, u32::from(!stale));
    let list = f.record_with_copy(false, Some(&dst));
    f.params(first, 2, u32::from(stale));
    f.expect(&q, &list, if stale { [GUARD; 2] } else { [10, 11] });
    let result = wait_for_capture(Duration::from_secs(30));
    if stale {
        let e = result.unwrap_err();
        assert!(e.contains("cannot prove inactive SRV"), "{e}");
    } else {
        assert_eq!(result.unwrap(), file);
    }
}

fn independent(q: &Queue, file: &Path) {
    let f = Fixture::with_shader(INDEPENDENT);
    let stale = file.ends_with("stale-float");
    let array = file.ends_with("integer-only");
    let structured = file.ends_with("float-only");
    f.texture(array);
    f.structured(if structured { 8 } else { 12 });
    let dst = f.destination_cb();
    let list = f.record_with_copy(false, Some(&dst));
    // A stale capture must fail publication even if all lanes return
    // without reaching the incompatible texture in the reference kernel.
    let weight = if array || stale {
        0.125f32.to_bits()
    } else {
        0x8000_0000
    };
    f.words(if stale { 2 } else { 0 }, 2, u32::from(structured), weight);
    let base = 10 + if array { 9 } else { 0 } + if structured { 31 } else { 0 };
    f.expect(q, &list, if stale { [GUARD; 2] } else { [base, base + 1] });
    let result = wait_for_capture(Duration::from_secs(30));
    if stale {
        let e = result.unwrap_err();
        assert!(
            e.contains("cannot prove inactive SRV") && e.contains("byte 20"),
            "{e}"
        );
    } else {
        assert_eq!(result.unwrap(), file);
    }
}

fn descriptor(s: &mut Snapshot, i: u32) -> &mut Descriptor {
    s.bindings
        .iter_mut()
        .find_map(|b| match b {
            Binding::Table { index, descriptor } if *index == i => Some(descriptor),
            _ => None,
        })
        .unwrap()
}

fn replay(mut s: Snapshot) {
    assert!(!s.requires_slice_projection().unwrap());
    assert!(s.dxil == DXIL || s.dxil == INDEPENDENT);
    let p = ComputePipeline::new_with_all_opts(
        signature_for_test(),
        &s.dxil,
        "conditional",
        true,
        false,
    )
    .unwrap();
    let after: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert_eq!(execute(&s, &s.kernel, Layout::Compatible).unwrap(), after);
    assert_eq!(execute_native(&s, &p.shader).unwrap(), after);
    let mut timing = TimedReplay::new(&s).unwrap();
    assert!(timing
        .prepare_linear(&p.shader)
        .unwrap_err()
        .contains("conditional"));
    let candidate = timing.prepare_native(p.shader.clone()).unwrap();
    for i in [candidate, TimedReplay::RECORDED, candidate] {
        assert_eq!(timing.sample(i).unwrap().1, after);
    }
    drop(timing);

    let mut other = s.kernel.clone();
    other.entry.push('_');
    for (k, layout) in [
        (&other, Layout::Compatible),
        (&s.kernel, Layout::Linear(&[])),
    ] {
        assert!(execute(&s, k, layout).unwrap_err().contains("conditional"));
    }

    let Descriptor::Buffer {
        resource,
        offset: 256,
        ..
    } = *descriptor(&mut s, 3)
    else {
        panic!("expected the exact predicate subrange")
    };
    let id = resource as usize;
    if s.dxil == INDEPENDENT {
        // Only mismatched groups constrain the capture. For either one,
        // revalidate the raw preimage and exact postimage on every replay.
        for (at, wrong) in [
            (12, 1u32),
            (20, 0),
            (20, 1),
            (20, 0x7fc0_0000),
            (20, 1f32.to_bits()),
        ] {
            let byte = 256 + at;
            let range = byte..byte + 4;
            let mut bad = s.clone();
            let old = u32::from_le_bytes(s.resources[id].before[range.clone()].try_into().unwrap());
            if old != if at == 12 { 0 } else { 0x8000_0000 } {
                continue; // This group's compatible active arm ran above.
            }
            bad.resources[id].after[range.clone()].copy_from_slice(&wrong.to_le_bytes());
            assert!(bad
                .encode()
                .unwrap_err()
                .contains("cannot prove inactive SRV"));
            if wrong != 0 {
                bad.resources[id].before[range].copy_from_slice(&wrong.to_le_bytes());
            }
            assert!(execute(&bad, &bad.kernel, Layout::Compatible)
                .unwrap_err()
                .contains("cannot prove inactive SRV"));
            assert!(execute_native(&bad, &p.shader)
                .unwrap_err()
                .contains("cannot prove inactive SRV"));
            assert!(TimedReplay::new(&bad).is_err());
        }
        return;
    }
    let byte = 256 + 12;
    assert_eq!(s.resources[id].before[byte], 0);
    s.resources[id].after[byte] = 1;
    assert!(s
        .encode()
        .unwrap_err()
        .contains("cannot prove inactive SRV"));
    s.resources[id].before[byte] = 1;
    assert!(execute(&s, &s.kernel, Layout::Compatible)
        .unwrap_err()
        .contains("cannot prove inactive SRV"));
    assert!(execute_native(&s, &p.shader)
        .unwrap_err()
        .contains("cannot prove inactive SRV"));
    assert!(TimedReplay::new(&s).is_err());
    s.resources[id].before[byte] = 0;
    s.resources[id].after[byte] = 0;

    let mut short = s.clone();
    let Descriptor::Buffer { metadata, .. } = descriptor(&mut short, 3) else {
        unreachable!()
    };
    *metadata = 16;
    assert!(short
        .validate()
        .unwrap_err()
        .contains("predicate CBV extent"));

    let mut alias = s.clone();
    let Descriptor::Buffer {
        resource: output,
        offset,
        ..
    } = descriptor(&mut alias, 4)
    else {
        unreachable!()
    };
    *output = resource;
    *offset = 256;
    assert!(alias.validate().unwrap_err().contains("writable alias"));

    let dimension = matches!(
        descriptor(&mut s, 1),
        Descriptor::Texture {
            origin: Some(ViewDesc::Explicit([_, 4, ..])),
            ..
        }
    );
    for field in [2, if dimension { 5 } else { 6 }] {
        let mut wrong = s.clone();
        let origin = match descriptor(&mut wrong, if dimension { 1 } else { 2 }) {
            Descriptor::Texture { origin, .. } | Descriptor::Buffer { origin, .. } => origin,
            _ => unreachable!(),
        };
        let Some(ViewDesc::Explicit(words)) = origin else {
            unreachable!()
        };
        if field == 2 {
            words[2] &= 0xfff; // invalid mapping, even if the hardware swizzle happens to match
        } else {
            words[field] += 1;
        }
        assert!(wrong.validate().unwrap_err().contains("original SRV"));
    }
    if dimension {
        let Descriptor::Texture { origin, .. } = descriptor(&mut s, 1) else {
            unreachable!()
        };
        *origin = None;
        assert!(s.validate().unwrap_err().contains("original SRV"));
    } else {
        let Descriptor::Buffer { origin, .. } = descriptor(&mut s, 2) else {
            unreachable!()
        };
        *origin = None;
        assert!(s.validate().unwrap_err().contains("original SRV"));
        // A legacy reference can still describe two whole elements with
        // bytes alone. Native replay needs the actual original write.
        let Descriptor::Buffer { metadata, .. } = descriptor(&mut s, 2) else {
            unreachable!()
        };
        *metadata = 16;
        assert_eq!(execute(&s, &s.kernel, Layout::Compatible).unwrap(), after);
        assert!(execute_native(&s, &p.shader)
            .unwrap_err()
            .contains("original D3D view"));
    }
}
