//! Exercise the installed CLI interface with the same authored data as the library tests.

#[path = "../src/frame_report/fixtures.rs"]
mod fixtures;
use dxil_metal::{
    hash::hash128,
    pso_manifest::{blob_path, RECORDS_FILE},
};
use fixtures::*;
use port_factory::{
    bundle_common::TempDirGuard,
    json_output::{parse_json, JsonValue as J},
};
use std::{fs, process::Command};

#[test]
fn cli_preserves_legacy_shape_filters_frames_and_fails_closed_on_manifest_damage() {
    let f = Fixture::new();
    let dir = f.dir.path();
    let records = dir.join(RECORDS_FILE);
    let one = c(1, &key(&f.a, 10, 101), 1);
    let raw = breakdown(&format!(r#"{{"top_shaders":[{}]}}"#, group(&one, 1, 1., 1.)), &frame(7, &one, 1));
    let report = dir.join("breakdown.json");
    fs::write(&report, &raw).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_port-factory"))
            .arg("breakdown-report")
            .arg(&report)
            .args(args)
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .output()
            .unwrap()
    };
    let json = |args: &[&str], ok: bool| {
        let result = run(args);
        assert_eq!(result.status.success(), ok, "{:?}", result);
        let j = parse_json(std::str::from_utf8(&result.stdout).unwrap()).unwrap();
        assert_eq!(at(&j, "ok"), &J::Bool(ok));
        check(&j, "command", r#""frame-report""#);
        j
    };
    let plain = json(&["--json"], true);
    assert_eq!(at(&plain, "data"), &parse_json(&raw).unwrap());
    let filtered = json(&["--frame", "7", "--json"], true);
    assert!(at(&filtered, "data").get("pso_join").is_none());
    check(&filtered, "data.correlated_frame.frame", "7");
    let p = records.to_str().unwrap();
    let joined =
        json(&["--pso-manifest", p, "--scene", "route A", "--frame", "7", "--top", "0", "--json"], true);
    check(&joined, "data.pso_join.rows.0.scene", r#""route A""#);
    check(&joined, "data.pso_join.rows.0.exclusive_excl_ms", "0.8");
    check(&joined, "data.pso_join.cs_shortlist", "null");
    check(&joined, "data.pso_join.rows.0.cs_shortlisted", "null");
    assert_eq!(at(&joined, "data.pso_join.manifest.unmatched_keys.0").as_str().unwrap(), f.b);
    assert_eq!(
        at(&joined, "data.pso_join.rows.0.original.root_signature_hash").as_str().unwrap(),
        format!("{:032x}", f.root)
    );
    let human = run(&["--pso-manifest", p]);
    assert!(human.status.success());
    let text = String::from_utf8(human.stdout).unwrap();
    for expected in [&f.a[..], "metadata_candidate", "submit#88", "encoder#9"] {
        assert!(text.contains(expected), "{text}");
    }
    check(&json(&["--scene", "x", "--json"], false), "exit_code", "2");
    check(&json(&["--pso-manifest", "--json"], false), "exit_code", "2");
    check(&json(&["--pso-manifest", p, "--scene", "--json"], false), "exit_code", "2");
    let shortlist = dir.join("selected.txt");
    let selection = ["--pso-manifest", p, "--cs-shortlist", shortlist.to_str().unwrap(), "--json"];
    fs::write(&shortlist, format!("{:032X}\n", hash128(SAMPLERS))).unwrap();
    check(&json(&selection, true), "data.pso_join.pilot_row_ids", "[0]");
    fs::write(&shortlist, &f.a).unwrap();
    check(&json(&selection, true), "data.pso_join.pilot_row_ids", "[]");
    fs::write(&shortlist, "short").unwrap();
    check(&json(&selection, false), "exit_code", "2");
    let args = ["--pso-manifest", p, "--json"];
    let clean = fs::read(&records).unwrap();
    fs::write(&records, [clean.as_slice(), b"torn"].concat()).unwrap();
    check(&json(&args, false), "exit_code", "4");
    assert!(at(&json(&args, false), "error").as_str().unwrap().contains("torn"));
    fs::write(&records, clean).unwrap();
    // The unused recipe must verify too.
    let unused = blob_path(dir, hash128(FP64));
    fs::write(&unused, b"wrong").unwrap();
    assert!(at(&json(&args, false), "error").as_str().unwrap().contains("hash mismatch"));
    fs::remove_file(&unused).unwrap();
    assert!(at(&json(&args, false), "error").as_str().unwrap().contains(".bin"));
}
