use super::{check_file, checked, cli, isolated, support::indexed as fixture};
use d3d12_replay::dispatch::*;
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
    assert!(runner.reference().unwrap().passed());
    let native = runner.compile_native().unwrap();
    assert!(runner.run_native(&native).unwrap().passed());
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
        if case == "record" {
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
    for case in ["unknown", "replaced", "record", "verify"] {
        let dir = root.join(if case == "verify" { "record" } else { case });
        fs::create_dir_all(&dir).unwrap();
        let mut cmd = isolated(std::env::current_exe().unwrap(), &dir);
        cmd.current_dir(&dir)
            .args([
                "--exact",
                "indexed::finite_table_round_trip",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("D3D12_REPLAY_TEST_CASE", case);
        if case != "verify" {
            cmd.env("PORT_D3D12_DISPATCH_CAPTURE", dir.join("sample.pfd"))
                .env("PORT_D3D12_DISPATCH_INDEX", "0");
        }
        checked(&mut cmd);
    }
    let dir = root.join("record");
    let cached = checked(
        cli(&dir, &dir.join("sample.pfd"))
            .arg("--native")
            .env("PORT_SHADER_CACHE_FALLBACK", dir.join("shaders"))
            .env("PATH", dir.join("empty-home")),
    );
    assert!(cached.contains("producer=native-dxil"), "{cached}");
    assert_eq!(
        cached.lines().filter(|l| *l == "MATCH").count(),
        2,
        "{cached}"
    );
}
