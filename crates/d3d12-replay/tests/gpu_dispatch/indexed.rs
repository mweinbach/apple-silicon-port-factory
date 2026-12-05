use super::{check_file, checked, cli, isolated, support::indexed as fixture};
use d3d12_replay::dispatch::*;
use dxil_metal::{native::NativeBindings, native_dxil::indexed};
use std::{fs, path::Path, time::Duration};

#[test]
fn open_program_needs_a_complete_relocatable_extent() {
    let plan = |n| binding_plan(fixture::DXIL, &fixture::root(n).to_rts0());
    let slots = plan(fixture::COUNT).unwrap();
    assert_eq!(slots.len(), fixture::COUNT as usize + 2);
    assert!(slots
        .iter()
        .any(|s| s.space == 3 && s.register == fixture::FIRST + fixture::COUNT - 1));
    assert!(plan(u32::MAX).is_err());
    assert!(plan(131_072).is_err());
}

#[test]
fn shared_expression_keeps_the_independent_selector() {
    use dxil_metal::{native_dxil, CompileOptions, CompileRequest, RootSignature, ShaderStage};

    let rs = RootSignature::new_deferred(fixture::root(fixture::COUNT));
    let dxil = fixture::REPEATED;
    let original = indexed::source(dxil, &rs).unwrap();
    let options = CompileOptions::default();
    let req = CompileRequest::new(dxil, Some(&rs), &options).stage(ShaderStage::Compute);
    let mut rows = native_dxil::translate(&req).unwrap().access;
    assert_eq!(original.iter().filter(|a| a.guarded_raw).count(), 3);
    assert_eq!(rows.iter().filter(|a| a.guarded_raw).count(), 2);
    assert!(indexed::matches_optimized_access(dxil, &rs, &rows).unwrap());

    // Both read the same interval. Duplicating the first row preserves
    // the count and register union while losing a live GPU selector.
    let mut raw = rows.iter_mut().filter(|a| a.guarded_raw);
    let first = raw.next().unwrap();
    let second = raw.next().unwrap();
    assert_ne!(first.index_value, second.index_value);
    *second = first.clone();
    assert!(!indexed::matches_optimized_access(dxil, &rs, &rows).unwrap());
}

fn verify(file: &Path) {
    let mut s = Snapshot::load(file).unwrap();
    check_file(file, &s);
    let null = s
        .bindings
        .iter()
        .position(|b| {
            matches!(
                b, Binding::Table { index, descriptor: Descriptor::NullBufferSrv(d) }
                    if *index == fixture::FIRST + 1 && *d == fixture::NULL
            )
        })
        .unwrap();
    let runner = Runner::new(&s).unwrap();
    let sparse = s.unwritten_raw_slots() != 0;
    if sparse {
        assert_eq!(s.unwritten_raw_slots(), fixture::COUNT as usize - 3);
        assert!(runner
            .reference()
            .unwrap_err()
            .contains("requires guarded native replay"));
    } else {
        assert!(runner.reference().unwrap().passed());
    }
    let native = runner.compile_native().unwrap();
    assert!(runner.run_native(&native).unwrap().passed());
    if sparse {
        if s.dxil == fixture::REPEATED {
            let mut incomplete = (*native).clone();
            let Some(NativeBindings::Dxil(rows)) = &mut incomplete.native_bindings else {
                unreachable!()
            };
            rows.remove(rows.iter().position(|a| a.guarded_raw).unwrap());
            let error = runner.run_native(&incomplete).unwrap_err();
            assert!(
                error.contains("guarded selections disagree with original DXIL"),
                "{error}"
            );
        }
        let jobs = s
            .bindings
            .iter()
            .find_map(|b| match b {
                Binding::Table {
                    index: 0,
                    descriptor: Descriptor::Buffer { resource, .. },
                } => Some(*resource),
                _ => None,
            })
            .unwrap();
        // Change the second selected index from the last slot to the
        // first unwritten one. Its GPU report must defeat comparison.
        s.resources[jobs as usize].before[4..8].copy_from_slice(&2u32.to_le_bytes());
        let error = Runner::new(&s).unwrap().run_native(&native).unwrap_err();
        assert!(error.contains("no tracked"), "{error}");
        return;
    }
    for (i, value) in [(0, 39), (1, 2), (2, 7), (3, 1), (7, 8), (8, 1), (9, 1)] {
        let Binding::Table {
            descriptor: Descriptor::NullBufferSrv(d),
            ..
        } = &mut s.bindings[null]
        else {
            unreachable!()
        };
        *d = fixture::NULL;
        d[i] = value;
        assert!(s.validate().is_err(), "accepted changed word {i}");
    }
    s.bindings.remove(null);
    assert!(s.validate().is_err());
}

#[test]
#[ignore = "requires Metal 4, Metal Shader Converter and the Xcode Metal tools"]
fn finite_table_round_trip() {
    if let Ok(case) = std::env::var("D3D12_REPLAY_TEST_CASE") {
        let file = Path::new("sample.pfd");
        if case == "verify" {
            verify(file);
            return;
        }
        fixture::record(&case).unwrap();
        let result = wait_for_capture(Duration::from_secs(60));
        if matches!(case.as_str(), "record" | "sparse" | "repeated") {
            result.unwrap();
        } else {
            let e = result.unwrap_err();
            let expected = if case == "unknown" {
                "null"
            } else {
                "description changed"
            };
            assert!(e.contains(expected), "{e}");
            assert!(!file.exists());
        }
        return;
    }
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "indexed-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    for case in [
        "unknown", "replaced", "filled", "record", "sparse", "repeated",
    ] {
        let dir = root.join(case);
        fs::create_dir_all(&dir).unwrap();
        let child = |action: &str| {
            let mut cmd = isolated(std::env::current_exe().unwrap(), &dir);
            cmd.current_dir(&dir)
                .args([
                    "--exact",
                    "indexed::finite_table_round_trip",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("D3D12_REPLAY_TEST_CASE", action);
            if action != "verify" {
                cmd.env("PORT_D3D12_DISPATCH_CAPTURE", dir.join("sample.pfd"))
                    .env("PORT_D3D12_DISPATCH_INDEX", "0");
            }
            checked(&mut cmd);
        };
        child(case);
        if !matches!(case, "record" | "sparse" | "repeated") {
            continue;
        }
        child("verify");
        let cached = checked(
            cli(&dir, &dir.join("sample.pfd"))
                .arg("--native")
                .env("PORT_SHADER_CACHE_FALLBACK", dir.join("shaders"))
                .env("PATH", dir.join("empty-home")),
        );
        assert!(cached.contains("producer=native-dxil"), "{cached}");
        assert_eq!(
            cached.lines().filter(|l| *l == "MATCH").count(),
            if case == "record" { 2 } else { 1 },
            "{cached}"
        );
    }
}
