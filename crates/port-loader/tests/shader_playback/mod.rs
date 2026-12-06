//! Shared checks for Windows shader guests on macOS. Block converters by
//! filename even when a loader searches absolute paths outside HOME and PATH.
use port_factory::json_output::{parse_json, JsonValue};
use std::{fs, path::Path, process::Command};

#[derive(Clone, Copy)]
pub enum Tools {
    Metal,
    None,
}

pub fn command(exe: impl AsRef<Path>, tools: Tools) -> Command {
    let mut profile = String::from(
        r#"(version 1)
(allow default)
(deny file-read* (regex #"/(libmetalirconverter|libdxilconv|libdxcompiler)([.][^/]*)?[.]dylib$"))
(deny file-read* process-exec (regex #"/(metal-shaderconverter|dxilconv|dxc)(-[0-9.]+)?$"))
"#,
    );
    if matches!(tools, Tools::None) {
        profile.push_str(
            r#"(deny file-read* process-exec (regex #"/(xcrun|metal|metallib|metal-ar|metal-link|dxil-metald)$"))"#,
        );
    }
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    cmd.args(["-p", &profile]).arg(exe.as_ref());
    for key in ["METAL_IRCONVERTER_DYLIB", "AW2_DXILCONV", "DXC_DYLIB"] {
        cmd.env_remove(key);
    }
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("DYLD_") {
            cmd.env_remove(key);
        }
    }
    cmd
}

// Inert files with the exact basenames exercise both denial and a positive
// control. A broken profile or an unavailable sandbox must fail the test.
pub fn verify_sandbox(dir: &Path) {
    let probes = dir.join("sandbox-probes");
    fs::create_dir(&probes).unwrap();
    for (name, always, metal_only) in [
        ("control", true, false),
        ("libmetalirconverter.dylib", false, false),
        ("libdxilconv.dylib", false, false),
        ("libdxcompiler.3.7.dylib", false, false),
        ("dxc-3.7", false, false),
        ("xcrun", false, true),
        ("metal", false, true),
        ("metallib", false, true),
        ("dxil-metald", false, true),
    ] {
        let file = probes.join(name);
        fs::write(&file, b"probe").unwrap();
        for tools in [Tools::Metal, Tools::None] {
            let out = command("/bin/cat", tools)
                .env("LC_ALL", "C")
                .arg(&file)
                .output()
                .expect("macOS sandbox-exec");
            let allowed = always || metal_only && matches!(tools, Tools::Metal);
            assert_eq!(
                out.status.success(),
                allowed,
                "sandbox probe {name}: {out:?}"
            );
            if allowed {
                assert_eq!(out.stdout, b"probe");
            } else {
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("Operation not permitted"),
                    "unexpected reason for denying {name}: {out:?}"
                );
            }
        }
    }
}

// Validation can report a fault to stderr even when the guest returns zero.
pub fn check_metal(log: &str) {
    for marker in [
        "MTLDebugRenderCommandEncoder",
        "MTLDebugComputeCommandEncoder",
        "failed assertion",
        "Shader Validation Error",
        "GPU Address Error",
        "IOGPUCommandBufferError",
    ] {
        assert!(!log.contains(marker), "Metal reported {marker}\n{log}");
    }
    for line in log.lines().filter(|l| l.contains("Validation Enabled")) {
        eprintln!("{line}");
    }
}

// Ordinary stage playback may still build device pipelines. Report that
// separately from a prepared run, which must use archived pipelines too.
pub fn verify_stage_cache(report: &Path, min_stage_hits: u64) -> JsonValue {
    let text = fs::read_to_string(report).unwrap_or_else(|e| panic!("{}: {e}", report.display()));
    let root = parse_json(&text).unwrap();
    let stats = root.get("shaders").expect("guest shader counters");
    let count = |key| stats.get(key).unwrap().as_u64().unwrap();
    eprintln!(
        "guest stage disk hits {}, stage compiles {}, pipeline archive hits {}, memory hits {}, pipeline compiles {}",
        count("tier1_disk_hits"),
        count("tier1_compiles"),
        count("pso_archive_hits"),
        count("pso_memory_hits"),
        count("pso_compiles")
    );
    assert_eq!(count("tier1_compiles"), 0, "{text}");
    assert!(count("tier1_disk_hits") >= min_stage_hits, "{text}");
    if min_stage_hits != 0 {
        assert_eq!(count("tier1_failures"), 0, "{text}");
    }
    stats.clone()
}

// Check the guest process itself. A successful standalone prewarm alone
// cannot show whether the Windows draw installed the same device pipelines.
pub fn verify_playback(report: &Path, min_stage_hits: u64, min_archive_hits: u64) {
    let stats = verify_stage_cache(report, min_stage_hits);
    let count = |key| stats.get(key).unwrap().as_u64().unwrap();
    assert_eq!(count("pso_compiles"), 0, "{stats:?}");
    assert_eq!(count("pso_failures"), 0, "{stats:?}");
    assert!(count("pso_archive_hits") >= min_archive_hits, "{stats:?}");
}
