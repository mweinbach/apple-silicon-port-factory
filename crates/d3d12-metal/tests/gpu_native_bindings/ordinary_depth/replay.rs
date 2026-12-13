//! The recorded kernel must retain its captured view even if its missing
//! channels differ from D3D. Check native independently against the oracle.
use super::*;
use d3d12_metal::metal::{dispatch_snapshot::*, resource::SWIZZLE_IDENTITY};
use std::{path::Path, time::Duration};

#[test]
#[ignore = "requires Metal 4, the reference converter and the offline Metal compiler"]
fn legacy_views() {
    const CHILD: &str = "PORT_TEST_DEPTH_REPLAY";
    if let Some(file) = env::var_os(CHILD) {
        let case = Path::new(&file).file_stem().unwrap().to_str().unwrap();
        match env::var("PORT_SHADER_COMPILER").unwrap().as_str() {
            "msc" => {
                let q = Queue::new(ListType::Direct, "record legacy depth").unwrap();
                exercise(&q, Some(case));
                assert_eq!(
                    wait_for_capture(Duration::from_secs(30)).unwrap(),
                    Path::new(&file)
                );
            }
            "native" => check(Snapshot::load(&file).unwrap(), case),
            _ => unreachable!(),
        }
        return;
    }
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "depth-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    for case in ["depth", "d16", "d32s8"] {
        let file = root.join(format!("{case}.pfd"));
        for compiler in ["msc", "native"] {
            let mut cmd = Command::new(env::current_exe().unwrap());
            cmd.args([
                "--ignored",
                "--exact",
                "ordinary_depth::replay::legacy_views",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD, &file)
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
            assert!(cmd.status().unwrap().success(), "{compiler} child failed");
        }
    }
    fs::remove_dir_all(root).unwrap();
}

fn check(mut s: Snapshot, case: &str) {
    let (_, p) = pipeline();
    let index = s.resources.iter().position(|r| r.desc.is_buffer()).unwrap();
    let recorded: Vec<_> = s.resources.iter().map(|r| r.after.clone()).collect();
    assert_eq!(
        execute(&s, &s.kernel, Layout::Compatible).unwrap(),
        recorded
    );
    let native = execute_native(&s, &p.shader).unwrap();
    for (i, r) in s.resources.iter().enumerate() {
        if i != index {
            // The complete input includes unused mips and the stencil bytes.
            assert_eq!(recorded[i], r.before);
            assert_eq!(native[i], r.before);
        }
    }
    let words: Vec<_> = native[index]
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    verify(&words, case);
    // Only the absent channels of the original depth view are unspecified.
    // Compare every red load/sample, the red gather, dimensions, comparison
    // result and guard. Replay above checked every recorded byte separately.
    let original = &recorded[index];
    for offset in (0..160).step_by(16) {
        assert_eq!(
            original[offset..offset + 4],
            native[index][offset..offset + 4]
        );
    }
    assert_eq!(original[160..176], native[index][160..176]);
    assert_eq!(original[224..], native[index][224..]);
    let differences = original
        .iter()
        .zip(&native[index])
        .filter(|(a, b)| a != b)
        .count();
    eprintln!("recorded and native differ in {differences} bytes of missing channels");

    // Both directions matter. A shared heap left on either view can still
    // pass a reference that happens to read only red.
    let mut replay = TimedReplay::new(&s).unwrap();
    let candidate = replay.prepare_native(p.shader.clone()).unwrap();
    for i in [
        TimedReplay::RECORDED,
        candidate,
        TimedReplay::RECORDED,
        candidate,
    ] {
        let (_, bytes) = replay.sample(i).unwrap();
        let expected = if i == candidate { &native } else { &recorded };
        assert_eq!(&bytes, expected);
        let mut images: Vec<_> = expected.iter().map(Vec::as_slice).collect();
        assert!(replay.sample_checked(i, &images[1..]).is_err());
        images[index] = &expected[index][1..];
        assert!(replay.sample_checked(i, &images).is_err());
        images[index] = &expected[index];
        assert!(matches!(
            replay.sample_checked(i, &images).unwrap(),
            SampleComparison::Match(_)
        ));

        // Flip a guard byte at the very end of the result. Diagnostics
        // must return every image of the failing dispatch in packed order.
        let mut wrong = expected[index].clone();
        *wrong.last_mut().unwrap() ^= 1;
        images[index] = &wrong;
        match replay.sample_checked(i, &images).unwrap() {
            SampleComparison::Mismatch(actual) => assert_eq!(&actual, expected),
            SampleComparison::Match(_) => panic!("accepted a corrupted reference"),
        }
        images[index] = &expected[index];
        assert!(matches!(
            replay.sample_checked(i, &images).unwrap(),
            SampleComparison::Match(_)
        ));
    }
    drop(replay);

    for b in &mut s.bindings {
        if let Binding::Table {
            descriptor: Descriptor::Texture { view, .. },
            ..
        } = b
        {
            assert_eq!(view.swizzle, SWIZZLE_IDENTITY);
            view.swizzle = 0x0100_0002; // already has single-channel defaults
        }
    }
    assert_eq!(execute_native(&s, &p.shader).unwrap(), native);
    // A re-encoded channel map never excuses a conflicting mip range.
    let b = s
        .bindings
        .iter_mut()
        .find(|b| matches!(b, Binding::Table { index: 0, .. }))
        .unwrap();
    let Binding::Table {
        descriptor:
            Descriptor::Texture {
                origin: Some(ViewDesc::Explicit(w)),
                view,
                ..
            },
        ..
    } = b
    else {
        panic!("missing D3D depth origin")
    };
    view.swizzle = SWIZZLE_IDENTITY;
    w[5] = 1;
    assert!(execute_native(&s, &p.shader)
        .unwrap_err()
        .contains("differs from relocated"));
}
