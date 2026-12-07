//! Verify the process status as well as the report when no target could run.

#![cfg(target_arch = "aarch64")]

#[test]
fn a_skipped_file_cannot_pass_differential_verification() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_x86-verify"))
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"), "--json"])
        .output()
        .unwrap();
    let report = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(4), "{report}");
    for field in [
        "\"ok\": false",
        "\"exit_code\": 4",
        "\"binaries_verified\": 0",
        "\"trials_executed\": 0",
        "\"skipped\": [{",
        "\"error\": \"No differential trials executed\"",
    ] {
        assert!(report.contains(field), "missing {field} in {report}");
    }
}
