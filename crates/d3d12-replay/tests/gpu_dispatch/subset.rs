use super::{check_file, checked, cli, isolated, support::subset as fixture};
use d3d12_metal::metal::dispatch_snapshot::TimedReplay;
use d3d12_replay::dispatch::*;
use std::{fs, path::Path, time::Duration};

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
            let Binding::Table { index, descriptor } = b else { panic!() };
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
    let output = s.resources.iter().find(|r| r.before == vec![0xba; 64]).unwrap();
    assert_eq!(output.after, fixture::expected());
    let r = Runner::new(&s).unwrap();
    assert!(r.reference().unwrap_err().contains("guarded native"));
    assert!(r.readback(&s.kernel, Layout::Linear(&[])).unwrap_err().contains("guarded native"));
    let mut other = s.kernel.clone();
    other.entry = "custom".into();
    assert!(r.run(&other, Layout::Compatible).unwrap_err().contains("guarded native"));
    assert!(TimedReplay::new(&s).is_err());

    let run = s
        .bindings
        .iter()
        .position(|b| matches!(b, Binding::Table { descriptor: Descriptor::OmittedTextures(_), .. }))
        .unwrap();
    for n in [0, 2, u32::MAX] {
        let mut bad = s.clone();
        let Binding::Table { descriptor, .. } = &mut bad.bindings[run] else { unreachable!() };
        *descriptor = Descriptor::OmittedTextures(n);
        assert!(bad.encode().is_err());
    }
    let mut bad = s.clone();
    let Binding::Table { index, .. } = &mut bad.bindings[run] else { unreachable!() };
    *index += 1;
    assert!(bad.validate().is_err());
}

#[test]
#[ignore = "requires Metal 4 and the reference converter"]
fn texture_subset_round_trip() {
    if let Ok(case) = std::env::var("D3D12_REPLAY_TEST_CASE") {
        fixture::record(&case).unwrap();
        let result = wait_for_capture(Duration::from_secs(60));
        match case.as_str() {
            "discovery" | "selected" => {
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
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    for case in
        ["discovery", "selected", "unknown", "changed", "filled", "bytes", "outside", "wrong", "default"]
    {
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
                "outside" => format!("3:7={}", fixture::FIRST + fixture::COUNT),
                "wrong" => "0:1=none".to_string(),
                _ => format!("3:7=11,12,13,{}", fixture::FIRST + fixture::COUNT - 1),
            };
            cmd.env("PORT_D3D12_DISPATCH_TEXTURE_SUBSET", select);
        }
        eprintln!("{}", checked(&mut cmd));
        if matches!(case, "discovery" | "selected") {
            verify(&file, case == "discovery");
            let inspect = checked(cli(&dir, &file).arg("--inspect"));
            assert!(
                inspect.contains("omitted_texture_slots=") && inspect.contains("OmittedTextures("),
                "{inspect}"
            );
        }
    }
}
