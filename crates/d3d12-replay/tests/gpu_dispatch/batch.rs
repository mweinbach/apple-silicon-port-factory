use super::isolated;
use d3d12_replay::dispatch::Snapshot;
use serde_json::{json, Value};
use std::{fs, path::Path, time::SystemTime};

#[test]
#[ignore = "requires Metal 4, Metal Shader Converter, the Xcode Metal tools and Python 3"]
fn compare_distinct_files() {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("batch-{stamp}"));
    fs::create_dir(&dir).unwrap();
    let file = dir.join("sample.pfd");
    super::checked(
        isolated(std::env::current_exe().unwrap(), &dir)
            .args([
                "--ignored",
                "--exact",
                "anisotropic_sampler_round_trip",
                "--test-threads=1",
            ])
            .current_dir(&dir)
            // Use a real, populated texture. The recorded null sample has
            // its own negative validation control in the anisotropy test.
            .env("D3D12_REPLAY_TEST_CASE", "record/static")
            .env("PORT_D3D12_DISPATCH_CAPTURE", &file)
            .env("PORT_D3D12_DISPATCH_INDEX", "0"),
    );
    let duplicate = dir.join("same bytes.pfd");
    fs::copy(&file, &duplicate).unwrap();
    let different = dir.join("changed.pfd");
    let mut capture = Snapshot::load(&file).unwrap();
    capture
        .resources
        .iter_mut()
        .find(|r| r.desc.is_buffer())
        .unwrap()
        .after[0] ^= 1;
    capture.write_new(&different).unwrap();
    let invalid = dir.join("invalid.pfd");
    fs::write(&invalid, b"incomplete").unwrap();

    // A reference mismatch must not suppress the independent no-pass control.
    let unoptimized = |input: &Path, status| {
        super::json_report(
            isolated(env!("CARGO_BIN_EXE_d3d12-replay"), &dir)
                .arg("--dispatch")
                .arg(input)
                .arg("--native-unoptimized"),
            status,
        )
    };
    let clean = unoptimized(&file, "match");
    let wrong = unoptimized(&different, "mismatch");
    assert_eq!(clean["mode"], "native-unoptimized");
    assert_eq!(clean["candidate_artifact"]["producer"], "native-dxil");
    assert_eq!(clean["candidate_artifact"], wrong["candidate_artifact"]);
    for side in ["recorded", "candidate"] {
        assert_eq!(wrong[side]["total_mismatches"], 1);
        for resource in clean[side]["resources"].as_array().unwrap() {
            assert_eq!(resource["mismatches_at_unchanged_bytes"], 0);
            assert!(resource["mismatch_extent"].is_null());
            assert_eq!(resource["capture_extent"].is_null(), resource["changed_in_capture"] == 0);
        }
        let failure = wrong[side]["resources"].as_array().unwrap()
            .iter().find(|r| r["mismatches"] == 1).unwrap();
        assert_eq!(failure["mismatch_extent"], json!({"start": 0, "end": 1, "runs": 1}));
    }
    let denied = super::json_report(
        super::cli(&dir, &file).arg("--native-unoptimized"),
        "error",
    );
    assert_eq!(denied["recorded"]["matched"], true);
    assert!(denied["candidate_artifact"].is_null());
    assert!(denied["error"].as_str().unwrap().contains("cache-only"));

    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/check_dispatches.py");
    let bin = Path::new(env!("CARGO_BIN_EXE_d3d12-replay"))
        .parent()
        .unwrap();
    let check = |name: &str, files: &[&Path], status: i32| -> Value {
        let out = dir.join(name);
        let result = isolated("python3", &dir)
            .arg(&script)
            .arg(bin)
            .arg(&out)
            .args(files)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(status),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout, fs::read(out.join("summary.json")).unwrap());
        serde_json::from_slice(&result.stdout).unwrap()
    };
    let success = check("positive", &[&file, &duplicate], 0);
    assert_eq!(success["files"], 2);
    assert_eq!(success["distinct"], 1);
    assert_eq!(success["counts"], json!({"match": 1}));
    assert_eq!(success["captures"][0]["miss_verified"], true);
    assert_eq!(success["matches_with_changed_bytes"], 1);
    assert_eq!(success["matches_without_changed_bytes"], 0);
    assert_ne!(
        success["captures"][0]["artifact"]["key"],
        clean["candidate_artifact"]["key"]
    );

    assert_eq!(success["captures"][0]["validated"]["status"], "match");
    assert_eq!(success["captures"][0]["validated"]["candidate"]["matched"], true);
    // The shader writes its samples independently of the old destination.
    // An identical preimage makes the dispatch indistinguishable from a no-op.
    let unchanged = dir.join("unchanged.pfd");
    let mut control = Snapshot::load(&file).unwrap();
    for r in &mut control.resources {
        r.before.clone_from(&r.after);
    }
    control.write_new(&unchanged).unwrap();
    let weak = check("unchanged", &[&file, &unchanged], 1);
    assert_eq!(weak["counts"], json!({"match": 2}));
    assert_eq!(weak["matches_with_changed_bytes"], 1);
    assert_eq!(weak["matches_without_changed_bytes"], 1);
    assert_eq!(weak["captures"][1]["miss_verified"], true);

    // A failed import and a completed mismatch must both survive a later match.
    let all = check("mixed", &[&invalid, &different, &file], 1);
    assert_eq!(
        all["counts"],
        json!({"error": 1, "mismatch": 1, "match": 1})
    );
    let row = &all["captures"][1];
    assert_eq!(row["miss_verified"], true);
    for mode in ["build", "replay", "validated"] {
        for producer in ["recorded", "candidate"] {
            assert_eq!(row[mode][producer]["total_mismatches"], 1);
        }
    }
}
