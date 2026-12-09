use super::*;
use dxil_metal::{
    dxbc, hash::xxh64, manifest::ManifestWriter, CompileOptions, CompileRequest, RootSignature,
    RootSignatureDesc, ShaderStage,
};
use serde_json::Value;
use std::{
    path::Path,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = env::temp_dir().join(format!(
            "standalone-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn compute() -> Vec<u8> {
    let words = [0x50050u32, 7, 0x0400009b, 4, 8, 1, 0x0100003e];
    let body: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    dxbc::build_container(&[(*b"SHEX", &body)])
}

fn record(dir: &Path) {
    let writer = ManifestWriter::open(dir).unwrap();
    let opts = CompileOptions::default();
    let bytes = compute();
    let req = CompileRequest::new(&bytes, None, &opts).stage(ShaderStage::Compute);
    writer.record(&req).unwrap();
    writer.record(&req.entry_point("main")).unwrap();
    let vertex = include_bytes!("../../tests/fixtures/entry_v2.vs.dxil");
    writer
        .record(&CompileRequest::new(vertex, None, &opts))
        .unwrap();
}

fn execute(dir: &Path, args: &[&str]) -> Result<(u8, Value), String> {
    let opts = Options::parse(
        args.iter()
            .map(OsString::from)
            .chain(["--json".into(), dir.into()])
            .collect(),
    )?;
    let mut out = Vec::new();
    let status = run(opts, &mut out)?;
    Ok((status, serde_json::from_slice(&out).unwrap()))
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut b = (payload.len() as u32).to_le_bytes().to_vec();
    b.extend(payload);
    b.extend(xxh64(payload, 0).to_le_bytes());
    b
}

#[test]
fn preserves_order_duplicates_and_failures_across_bad_frames() {
    let d = Temp::new();
    record(&d.0);
    let file = d.0.join("records.aw2m");
    let good = fs::read(&file).unwrap();
    let first = &good[..u32::from_le_bytes(good[..4].try_into().unwrap()) as usize + 12];
    let payload = &first[4..first.len() - 8];
    let mut broken = first.to_vec();
    broken[4] ^= 1; // bad checksum with a recoverable boundary
    let mut forged = payload.to_vec();
    forged[1] ^= 1; // valid checksum, wrong recorded key
    let mut extra = payload.to_vec();
    extra.push(0); // noncanonical even though the legacy reader accepts it
    let mut all = good.clone();
    all.extend(broken);
    all.extend(frame(&[255]));
    all.extend(frame(&forged));
    all.extend(frame(&extra));
    all.extend(first);
    all.extend([1, 0]); // truncated length, exact tail reported
    fs::write(&file, &all).unwrap();
    assert_eq!(Manifest::load(&d.0).unwrap().entries.len(), 3);
    assert!(Manifest::load_strict(&d.0).is_err());
    let a = execute(&file, &[]).unwrap();
    assert_eq!(a, execute(&d.0, &["--jobs", "2"]).unwrap());
    let (exit, r) = a;
    assert_eq!(exit, 4);
    assert_eq!(r["records_sha256"], report::digest(&all));
    assert_eq!(r["summary"]["records"], 9);
    assert_eq!(r["summary"]["passed"], 4);
    assert_eq!(
        r["summary"]["losses"],
        serde_json::json!({"frame":4,"input":1})
    );
    let rows = &r["requests"];
    assert_eq!(rows[0]["request"], rows[7]["request"]);
    assert_ne!(
        rows[0]["request"]["recorded_key"],
        rows[1]["request"]["recorded_key"]
    );
    assert_eq!(rows[0]["translation"]["producer"], "native-dxbc");
    assert_eq!(rows[2]["translation"]["producer"], "native-dxil");
    assert_eq!(rows[8]["offset"], all.len() - 2);
    assert_eq!(rows[8]["framed_bytes"], 2);
}

#[test]
fn strict_inputs_and_stage_are_checked_even_on_a_shared_key() {
    let d = Temp::new();
    let writer = ManifestWriter::open(&d.0).unwrap();
    assert_eq!(execute(&d.0, &[]).unwrap().0, 4);
    let opts = CompileOptions::default();
    let b = compute();
    let root = RootSignature::new_deferred(RootSignatureDesc::covering(&[]));
    let req = CompileRequest::new(&b, Some(&root), &opts);
    writer.record(&req.stage(ShaderStage::Compute)).unwrap();
    let file = d.0.join("records.aw2m");
    let mut bytes = fs::read(&file).unwrap();
    let mut payload = bytes[4..bytes.len() - 8].to_vec();
    // v1, key, input hash, global root, no local root, implicit entry, stage.
    payload[53..57].copy_from_slice(&ShaderStage::Fragment.to_raw().to_le_bytes());
    bytes.extend(frame(&payload));
    fs::write(&file, bytes).unwrap();
    let (code, r) = execute(&d.0, &[]).unwrap();
    assert_eq!(code, 4);
    assert_eq!(r["summary"]["translated"], 1);
    assert_eq!(r["requests"][1]["loss"]["phase"], "translation");
    fs::remove_file(d.0.join(format!("rs/{:032x}.rts0", root.hash()))).unwrap();
    assert_eq!(
        execute(&d.0, &[]).unwrap().1["summary"]["losses"]["input"],
        2
    );
    assert!(execute(&d.0, &["--expect-sha256", &"0".repeat(64)]).is_err());
    assert!(execute(&d.0, &["--jobs", "0"]).is_err());
    assert!(execute(&d.0, &["--cache-only", "cache"]).is_err());
    assert!(execute(&d.0, &["--load"]).is_err());
}

#[test]
fn corrupt_source_and_non_direct_requests_are_explicit_losses() {
    let d = Temp::new();
    record(&d.0);
    let writer = ManifestWriter::open(&d.0).unwrap();
    writer
        .record_opengl("void main() {}", ShaderStage::Vertex, true)
        .unwrap();
    let h = report::key(dxil_metal::hash::hash128(&compute()));
    fs::write(d.0.join(format!("dxil/{}/{h}.dxil", &h[..2])), b"wrong").unwrap();
    let (code, r) = execute(&d.0, &[]).unwrap();
    assert_eq!(code, 4);
    assert_eq!(r["summary"]["passed"], 1);
    assert_eq!(r["summary"]["losses"]["input"], 3);
    assert!(r["requests"][3]["loss"]["reason"]
        .as_str()
        .unwrap()
        .contains("OpenGl"));
}

#[test]
#[ignore = "requires the Xcode Metal tools and, with the metal feature, a device"]
fn offline_then_fresh_tool_free_lookup() {
    // Use this test binary as a new player so an in-memory hit cannot pass.
    if let Some(dir) = env::var_os("PORT_TEST_STANDALONE_CHILD") {
        let mut args = vec!["--cache-only", "cache", "--against", "build.json"];
        if cfg!(feature = "metal") {
            args.push("--load");
        }
        let (code, r) = execute(Path::new(&dir), &args).unwrap();
        assert_eq!(r["cache"]["compiles"], 0);
        assert_eq!(r["cache"]["memory_hits"], 0);
        assert_eq!(r["summary"]["translated"], 0);
        if code == 0 {
            assert_eq!(r["summary"]["requires_ordered_vertex"], 1);
            assert_eq!(
                r["requests"][3]["artifact"]["required_ordered_link"]["layer"],
                true
            );
        }
        fs::write("lookup.json", serde_json::to_vec(&(code, r)).unwrap()).unwrap();
        return;
    }
    let d = Temp::new();
    record(&d.0);
    let bytes = include_bytes!("../../tests/fixtures/standalone_ordered.ps.dxil");
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytes).unwrap());
    ManifestWriter::open(&d.0)
        .unwrap()
        .record(&CompileRequest::new(
            bytes,
            Some(&root),
            &CompileOptions::default(),
        ))
        .unwrap();
    let cache = d.0.join("cache");
    let mut args = vec!["--metallib", cache.to_str().unwrap(), "--jobs", "2"];
    if cfg!(feature = "metal") {
        args.push("--load");
    }
    let (code, r) = execute(&d.0, &args).unwrap();
    assert_eq!(code, 0, "{r}");
    assert_eq!(r["scope"], "standalone_stage");
    assert_eq!(r["cache"]["compiles"], 3);
    assert_eq!(r["summary"]["artifacts"], 4);
    assert_eq!(r["summary"]["requires_ordered_vertex"], 1);
    let link = serde_json::json!({
        "vertex_entry": "pf_ordered_vertex_v1",
        "layer": true, "viewport": true, "primitive_base": true
    });
    for phase in ["translation", "artifact"] {
        assert_eq!(r["requests"][3][phase]["required_ordered_link"], link);
    }
    if cfg!(feature = "metal") {
        assert_eq!(
            r["summary"]["requests_by_loaded_function"],
            serde_json::json!({"kernel":2,"vertex":1,"fragment":1})
        );
    }
    assert_eq!(r["requests"][0]["artifact"], r["requests"][1]["artifact"]);
    assert!(execute(&d.0, &args).is_err());
    let report = d.0.join("build.json");
    fs::write(&report, serde_json::to_vec(&r).unwrap()).unwrap();
    let ns = r["namespace"].as_str().unwrap();
    let child = |expected: u8, hits: u64| {
        let status = Command::new(env::current_exe().unwrap())
            .current_dir(&d.0)
            .args([
                "--ignored",
                "--exact",
                "tests::offline_then_fresh_tool_free_lookup",
                "--test-threads=1",
            ])
            .env("PORT_TEST_STANDALONE_CHILD", &d.0)
            .env("HOME", &d.0)
            .env("PATH", "")
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_FINGERPRINT", ns)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("METAL_IRCONVERTER_DYLIB", "absent")
            .env("AW2_DXILCONV", "absent")
            .env("PORT_SHADERD", "absent")
            .status()
            .unwrap();
        assert!(status.success());
        let result = d.0.join("lookup.json");
        let (code, r): (u8, Value) = serde_json::from_slice(&fs::read(&result).unwrap()).unwrap();
        fs::remove_file(result).unwrap();
        assert_eq!(code, expected, "{r}");
        assert_eq!(r["cache"]["disk_hits"], hits);
        r
    };
    let replay = child(0, 4);
    assert_eq!(
        replay["summary"]["requests_by_loaded_function"],
        r["summary"]["requests_by_loaded_function"]
    );
    if cfg!(feature = "metal") {
        let mut changed = r.clone();
        changed["requests"][0]["loaded_as"] = "unknown".into();
        fs::write(&report, serde_json::to_vec(&changed).unwrap()).unwrap();
        let failure = child(4, 4);
        assert_eq!(failure["summary"]["losses"]["device"], 1);
        // A build host may have exported the same bytes without a device.
        changed["requests"][0]["loaded_as"] = Value::Null;
        fs::write(&report, serde_json::to_vec(&changed).unwrap()).unwrap();
        let opened = child(0, 4);
        assert_eq!(
            opened["requests"][0]["loaded_as"],
            r["requests"][0]["loaded_as"]
        );
    }
    let mut wrong = r.clone();
    wrong["requests"][3]["artifact"]["required_ordered_link"] = Value::Null;
    fs::write(&report, serde_json::to_vec(&wrong).unwrap()).unwrap();
    child(4, 4);
    let mut wrong = r.clone();
    wrong["requests"][0]["artifact"]["aw2s_sha256"] = "wrong".into();
    fs::write(&report, serde_json::to_vec(&wrong).unwrap()).unwrap();
    child(4, 4);
    fs::write(&report, serde_json::to_vec(&r).unwrap()).unwrap();
    let k = r["requests"][0]["artifact"]["key"].as_str().unwrap();
    let file = cache.join(format!("{ns}/{}/{k}.aw2s", &k[..2]));
    fs::write(&file, b"damaged").unwrap();
    child(4, 2);
    assert_eq!(fs::read(&file).unwrap(), b"damaged");
    fs::remove_file(&file).unwrap();
    let miss = child(4, 2);
    assert!(miss["requests"][0]["loss"]["reason"]
        .as_str()
        .unwrap()
        .contains("precompiled shader cache miss"));
}

#[test]
fn worker_limits_match_pipeline_coverage_before_opening_inputs() {
    fn jobs(args: &[&str]) -> Result<usize, String> {
        let mut args: Vec<_> = args.iter().map(OsString::from).collect();
        args.push(OsString::from("dir"));
        Ok(Options::parse(args)?.jobs)
    }
    assert_eq!(jobs(&[]), Ok(1));
    assert_eq!(jobs(&["--jobs", "1"]), Ok(1));
    assert_eq!(jobs(&["--jobs", "64"]), Ok(64));
    for value in ["0", "65", "-1", "many", "4294967296"] {
        assert!(jobs(&["--jobs", value]).is_err(), "{value}");
    }
    assert!(jobs(&["--jobs", "1", "--jobs", "1"]).is_err());
}

#[test]
fn source_reuse_is_only_a_build_option() {
    for args in [
        vec!["--msl-cache-mib", "1"],
        vec![
            "--msl-cache-mib",
            "1",
            "--cache-only",
            "a",
            "--against",
            "b",
        ],
        vec!["--metallib", "a", "--msl-cache-mib", "0"],
        vec!["--metallib", "a", "--msl-cache-mib", "1025"],
        vec![
            "--metallib",
            "a",
            "--msl-cache-mib",
            "2",
            "--msl-cache-mib",
            "2",
        ],
    ] {
        assert!(Options::parse(
            args.into_iter()
                .chain(["dir"])
                .map(OsString::from)
                .collect()
        )
        .is_err());
    }
}

#[test]
#[ignore = "requires the Xcode Metal tools"]
fn equal_msl_preserves_distinct_keys_and_exact_disk_contracts() {
    let d = Temp::new();
    let bytes = compute();
    let writer = ManifestWriter::open(&d.0).unwrap();
    for ignore in [true, false] {
        // There is no embedded root in this shader. Change a real request
        // option that has no effect on its generated code.
        let opts = CompileOptions {
            ignore_embedded_root_signature: ignore,
            ..Default::default()
        };
        writer
            .record(&CompileRequest::new(&bytes, None, &opts))
            .unwrap();
    }
    drop(writer);
    let plain = d.0.join("plain");
    let shared = d.0.join("shared");
    let (code, a) = execute(&d.0, &["--metallib", plain.to_str().unwrap()]).unwrap();
    assert_eq!(code, 0, "{a}");
    let (code, b) = execute(
        &d.0,
        &[
            "--metallib",
            shared.to_str().unwrap(),
            "--msl-cache-mib",
            "1",
        ],
    )
    .unwrap();
    assert_eq!(code, 0, "{b}");
    assert!(a["summary"].get("msl_reuse").is_none());
    assert_eq!(a["requests"], b["requests"]);
    assert_eq!(b["cache"]["compiles"], 2);
    let stats = &b["summary"]["msl_reuse"];
    assert_eq!(stats["build_attempts"], 1);
    assert_eq!(stats["reuses"], 1);
    let x = &b["requests"][0]["artifact"];
    let y = &b["requests"][1]["artifact"];
    assert_ne!(x["key"], y["key"]);
    assert_ne!(x["aw2s_sha256"], y["aw2s_sha256"]);
    assert_eq!(x["metallib_sha256"], y["metallib_sha256"]);
}
