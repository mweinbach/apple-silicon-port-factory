//! Exercise the public command and v1 JSON envelope in isolated processes.
//! The ordinary tests cannot find Xcode, MSC or a shared shader cache.
//! Run the ignored tests serially on a build Mac with the Apple toolchains.

use dxil_metal::{
    dxbc::{build_container, Container, FOURCC_DXIL},
    hash::hash128,
    spirv_metal::sample_vulkan_compute_spirv,
    RootSignatureDesc,
};
use port_factory::json_output::{parse_json, JsonValue as Value};
use std::{fs, path::PathBuf, process::Command};

#[path = "../examples/shader_inputs/sources.rs"]
mod sources;
use sources::*;
#[path = "shader_kit/merge.rs"]
mod merge;
#[path = "shader_kit/opengl.rs"]
mod opengl;

const HULL: &[u8] = include_bytes!("../../dxil-metal/tests/fixtures/entry_hull_v2.hs.dxil");

struct Kit {
    dir: PathBuf,
    tools: bool,
    cache_only: bool,
}

impl Drop for Kit {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Kit {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "shader-kit-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&dir).unwrap();
        Self {
            dir,
            tools: false,
            cache_only: false,
        }
    }

    fn put(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.dir.join(name), bytes).unwrap();
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.dir.join(name)).unwrap()
    }

    fn run(&self, command: &str, args: &[&str], expected: i32) -> Value {
        self.run_with_policy(command, args, expected, None)
    }

    fn run_with_policy(&self, command: &str, args: &[&str], expected: i32, policy: Option<&str>) -> Value {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_port-factory"));
        cmd.current_dir(&self.dir)
            .arg(command)
            .args(args)
            .arg("--json")
            .env(
                "PORT_SHADER_BACKEND",
                if self.cache_only {
                    "cache-only"
                } else {
                    "inprocess"
                },
            )
            .env("PORT_SHADER_CACHE", self.dir.join("cache"))
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("MTL_DEBUG_LAYER", "1");
        for name in [
            "PORT_SHADER_COMPILER",
            "PORT_SHADER_TARGET",
            "PORT_SHADER_FINGERPRINT",
            "PORT_SHADER_SELECTION",
            "AW2_SHADER_FINGERPRINT",
        ] {
            cmd.env_remove(name);
        }
        if let Some(policy) = policy {
            cmd.env("PORT_SHADER_COMPILER", policy);
        }
        if self.cache_only {
            cmd.env("PORT_SHADER_TARGET", "not-a-build-target");
        }
        if !self.tools {
            cmd.env("PATH", self.dir.join("missing"))
                .env("METAL_IRCONVERTER_DYLIB", self.dir.join("missing-msc"));
        }
        let output = cmd.output().unwrap();
        let out = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{command} {args:?}\n{out}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let envelope = parse_json(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
        assert_eq!(field(&envelope, "schema_version").as_u64(), Some(1));
        assert_eq!(field(&envelope, "ok").as_bool(), Some(expected == 0));
        assert_eq!(
            field(&envelope, "exit_code").as_i64(),
            Some(expected as i64)
        );
        assert_eq!(text(&envelope, "command"), command);
        if expected != 0 {
            assert!(!text(&envelope, "error").is_empty());
            assert_ne!(
                field(&envelope, "data").get("converted"),
                Some(&Value::Bool(true))
            );
        }
        envelope
    }

    fn convert(&self, args: &[&str]) -> Value {
        field(&self.run("shader-convert", args, 0), "data").clone()
    }

    fn fail(&self, args: &[&str], expected: i32) -> Value {
        self.run("shader-convert", args, expected)
    }

    fn inspect(&self, file: &str) -> Value {
        array(
            field(&self.run("shader-inspect", &[file], 0), "data"),
            "shaders",
        )[0]
        .clone()
    }
}

fn field<'a>(v: &'a Value, k: &str) -> &'a Value {
    v.get(k).unwrap_or_else(|| panic!("missing {k} in {v:?}"))
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    field(v, k).as_str().unwrap()
}

fn array<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    field(v, k).as_array().unwrap()
}

fn metadata(v: &Value) -> &Value {
    field(field(v, "reflection"), "producer_metadata")
}

#[test]
fn precompile_help_is_available_without_tools_or_a_scan() {
    let k = Kit::new();
    for flag in ["--help", "-h"] {
        let value = k.run("precompile-shaders", &[flag], 0);
        let usage = text(field(&value, "data"), "help");
        for word in ["--native-target", "--jobs", "--strict", "--artifacts", "ios-simulator-26.0"] {
            assert!(usage.contains(word), "{usage}");
        }
    }
    k.run("precompile-shaders", &["missing.dxil", "--strict", "--help"], 2);
    k.run("precompile-shaders", &[], 2);
    assert!(!k.dir.join("cache").exists());
}

#[test]
fn strict_token_streams_keep_instruction_boundaries_and_stage_identity() {
    let k = Kit::new();
    k.put("pixel.pso", sm1());
    // END also appears as payload inside a one-word COMMENT.
    let mut commented = sm1();
    commented.splice(4..4, words(&[0x0001fffe, 0x0000ffff]));
    k.put("comment.PSO", &commented);
    k.put("wrong.vso", &commented);
    k.put("after.cso", [&commented[..], &[1u8]].concat());
    k.put("extra.pso", [&commented[..], &words(&[0xffff])].concat());
    k.put("short.pso", &commented[..commented.len() - 4]);
    let report = k.run(
        "precompile-shaders",
        &[
            "--cache",
            "private",
            "--native-target",
            "macos-27",
            "--limit",
            "0",
            ".",
        ],
        4,
    );
    let stats = field(&report, "data");
    assert_eq!(field(stats, "sm1_3").as_u64(), Some(2));
    assert_eq!(field(stats, "unique_containers").as_u64(), Some(2));
    assert_eq!(field(stats, "omitted_by_limit").as_u64(), Some(2));
    let issues = array(stats, "input_issues");
    assert_eq!(issues.len(), 4);
    for name in ["wrong.vso", "after.cso", "extra.pso", "short.pso"] {
        assert!(issues.iter().any(|x| x.as_str().unwrap().contains(name)));
    }
    // The explicit MSC producer has no token route.
    // A failed token-only batch cannot initialize a converter or fallback.
    let refusal = k.run_with_policy(
        "precompile-shaders",
        &["--cache", "private", "--strict", "pixel.pso"],
        4,
        Some("msc"),
    );
    let r = field(&refusal, "data");
    assert_eq!(field(r, "failed").as_u64(), Some(1));
    assert_eq!(field(r, "converted").as_u64(), Some(0));
    assert!(field(r, "direct3d_namespace").is_null());
    assert!(field(r, "portable_namespace").is_null());
    assert!(array(r, "failures")[0].as_str().unwrap().contains("SM1–3"));
    assert!(r.get("artifacts").is_none());
}

#[test]
fn artifact_report_never_invents_a_library_for_a_failed_or_omitted_export() {
    use port_factory::bundle_codesign::{hex_encode, sha256_bytes};
    let k = Kit::new();
    k.put("pixel.pso", sm1());
    let mut second = sm1();
    second.splice(4..4, words(&[0x0001fffe, 0x0000ffff]));
    k.put("other.pso", &second);
    let rejected = k.run_with_policy(
        "precompile-shaders",
        &["pixel.pso", "other.pso", "--artifacts", "--jobs", "1", "--cache", "test-cache"],
        4,
        Some("msc"),
    );
    let data = field(&rejected, "data");
    let rows = array(data, "artifacts");
    assert_eq!(rows.len(), 2);
    assert_eq!(array(data, "failures").len(), 2);
    for (index, row) in rows.iter().enumerate() {
        let original = k.read(text(row, "input"));
        assert_eq!(text(row, "input_sha256"), hex_encode(&sha256_bytes(&original)));
        assert_eq!(field(row, "input_bytes").as_u64(), Some(original.len() as u64));
        assert_eq!(field(row, "offset").as_u64(), Some(0));
        assert_eq!(text(row, "format"), "sm1-3");
        assert_eq!(text(row, "requested_stage"), "Fragment");
        assert!(field(row, "entry").is_null() && field(row, "library").is_null());
        assert_eq!(field(row, "error"), &array(data, "failures")[index]);
    }
    assert_ne!(text(&rows[0], "input_sha256"), text(&rows[1], "input_sha256"));
    let limited = k.run(
        "precompile-shaders",
        &["pixel.pso", "--artifacts", "--limit", "0", "--cache", "test-cache"],
        4,
    );
    let summary = field(&limited, "data");
    assert!(array(summary, "artifacts").is_empty());
    assert_eq!(field(summary, "omitted_by_limit").as_u64(), Some(1));

    let output = Command::new(env!("CARGO_BIN_EXE_port-factory"))
        .current_dir(&k.dir)
        .args(["precompile-shaders", "--artifacts", "pixel.pso", "--cache", "unused"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--artifacts requires --json"));
    assert!(!k.dir.join("unused").exists());
}

#[test]
#[ignore = "requires Xcode Metal tools and the iPhoneOS SDK"]
fn batch_sm13_stages_load_from_their_original_bytes_without_apple_tools() {
    let mut k = Kit::new();
    k.tools = true;
    k.put("stage1.pso", sm1());
    // vs_2_0 dcl_position v2, mov oPos, v2.
    k.put(
        "stage2.VSO",
        words(&[
            0xfffe0200, 0x0200001f, 0x80000000, 0x900f0002, 0x02000001, 0xc00f0000, 0x90e40002,
            0xffff,
        ]),
    );
    // ps_3_0 mov oC0, c1.
    k.put(
        "stage3.cso",
        words(&[0xffff0300, 0x02000001, 0x800f0800, 0xa0e40001, 0xffff]),
    );
    let args = [
        ".",
        "--native-target",
        "ios-26",
        "--jobs",
        "1",
        "--cache",
        "cache",
        "--artifacts",
    ];
    let mut from_build = Vec::new();
    for (compiles, hits) in [(3, 0), (0, 3)] {
        let report = k.run("precompile-shaders", &args, 0);
        let stats = field(&report, "data");
        let rows = array(stats, "artifacts");
        assert_eq!(rows.len(), 3);
        if compiles > 0 {
            from_build = rows.to_vec();
        } else {
            assert_eq!(rows, from_build);
        }
        assert_eq!(field(stats, "sm1_3").as_u64(), Some(3));
        assert_eq!(field(stats, "selected").as_u64(), Some(3));
        assert_eq!(field(stats, "deployment_checked").as_u64(), Some(3));
        assert_eq!(field(stats, "new_compiles").as_u64(), Some(compiles));
        assert_eq!(field(stats, "disk_hits").as_u64(), Some(hits));
        assert!(field(stats, "portable_namespace").is_null());
        let stages = field(stats, "by_stage");
        assert_eq!(field(stages, "Vertex").as_u64(), Some(1));
        assert_eq!(field(stages, "Fragment").as_u64(), Some(2));
    }
    k.tools = false;
    k.cache_only = true;
    for file in ["stage1.pso", "stage2.VSO", "stage3.cso"] {
        let hit = k.convert(&[
            file,
            "--target",
            "ios-26",
            "--out",
            &format!("{file}.metallib"),
        ]);
        use port_factory::bundle_codesign::{hex_encode, sha256_bytes};
        let row = from_build.iter().find(|r| text(r, "input") == file).unwrap();
        assert!(field(row, "error").is_null());
        let library = field(row, "library");
        assert_eq!(text(row, "input_sha256"), hex_encode(&sha256_bytes(&k.read(file))));
        let bytes = k.read(&format!("{file}.metallib"));
        assert_eq!(text(library, "metallib_sha256"), hex_encode(&sha256_bytes(&bytes)));
        assert_eq!(field(library, "metallib_bytes").as_u64(), Some(bytes.len() as u64));
        assert_eq!(text(library, "key"), text(&hit, "key"));
        assert_eq!(text(library, "producer"), text(&hit, "producer"));
        assert_eq!(text(library, "stage"), text(row, "requested_stage"));
        assert_eq!(text(&hit, "producer"), "native-sm1-3");
        assert_eq!(text(&hit, "action"), "cache-hit");
        assert_eq!(
            text(&hit, "input_hash"),
            text(field(&hit, "native_bindings"), "original_hash")
        );
        k.fail(&[file, "--target", "ios-26", "--no-optimize"], 1);
    }
}

#[test]
fn targeting_rejects_bad_and_duplicate_targets_before_discovery() {
    let k = Kit::new();
    k.put("empty.spv", sample_vulkan_compute_spirv());
    for args in [
        vec!["--native-target", "macos-27.1.2", "empty.spv"],
        vec![
            "--native-target",
            "ios-26",
            "--native-target",
            "macos-27",
            "empty.spv",
        ],
    ] {
        k.run("precompile-shaders", &args, 2);
    }
    let empty = k.run(
        "precompile-shaders",
        &[
            "--cache",
            "private",
            "--native-target",
            "ios-26",
            "--limit",
            "0",
            "empty.spv",
        ],
        4,
    );
    let data = field(&empty, "data");
    assert_eq!(field(data, "workers").as_u64(), Some(0));
    assert_eq!(field(data, "deployment_checked").as_u64(), Some(0));
    assert_eq!(field(data, "omitted_by_limit").as_u64(), Some(1));
    assert!(field(data, "portable_namespace").is_null());
}

#[test]
#[ignore = "requires Xcode Metal tools and the iPhoneOS SDK"]
fn targeted_batch_rejects_checksummed_cache_hits_for_another_deployment() {
    let mut k = Kit::new();
    k.tools = true;
    k.put("group.dxbc", sm5());
    k.put("empty.spv", sample_vulkan_compute_spirv());
    let run = |expected| {
        let report = k.run(
            "precompile-shaders",
            &[
                "--native-target",
                "ios-26.0",
                "--cache",
                "private",
                "--jobs",
                "1",
                "group.dxbc",
                "empty.spv",
            ],
            expected,
        );
        field(&report, "data").clone()
    };
    let fresh = run(0);
    assert_eq!(field(&fresh, "new_compiles").as_u64(), Some(2));
    assert_eq!(field(&fresh, "deployment_checked").as_u64(), Some(2));
    for key in ["direct3d_namespace", "portable_namespace"] {
        let dir = k.dir.join("private").join(text(&fresh, key));
        let files = fs::read_dir(&dir)
            .unwrap()
            .flat_map(|d| fs::read_dir(d.unwrap().path()).unwrap())
            .map(|f| f.unwrap().path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "aw2s"))
            .collect::<Vec<_>>();
        assert_eq!(files.len(), 1);
        let file = &files[0];
        let original = fs::read(file).unwrap();
        let header = original.windows(4).position(|v| v == b"MTLB").unwrap();
        assert_eq!(&original[header + 11..header + 16], &[0x82, 26, 0, 0, 0]);
        // Preserve the key, producer, framing and checksum. A cache hit
        // alone must never certify the destination SDK or minimum OS.
        for (offset, value) in [(11, 0x87), (12, 27), (14, 1)] {
            let mut altered = original.clone();
            altered[header + offset] = value;
            let tail = altered.len() - 16;
            let digest = hash128(&altered[..tail]);
            altered[tail..].copy_from_slice(&digest.to_le_bytes());
            fs::write(file, &altered).unwrap();
            let rejected = run(4);
            assert_eq!(field(&rejected, "disk_hits").as_u64(), Some(2));
            assert_eq!(field(&rejected, "new_compiles").as_u64(), Some(0));
            assert_eq!(field(&rejected, "failed").as_u64(), Some(1));
            assert_eq!(field(&rejected, "deployment_checked").as_u64(), Some(1));
            let messages = array(&rejected, "failures");
            assert_eq!(messages.len(), 1);
            assert!(messages[0]
                .as_str()
                .unwrap()
                .contains("metallib deployment"));
            assert_eq!(fs::read(file).unwrap(), altered);
        }
        fs::write(file, &original).unwrap();
    }
    let restored = run(0);
    assert_eq!(field(&restored, "new_compiles").as_u64(), Some(0));
    assert_eq!(field(&restored, "deployment_checked").as_u64(), Some(2));
}

#[test]
fn exact_dxil_root_entry_and_source_without_apple_tools() {
    let k = Kit::new();
    let root = RootSignatureDesc::covering_dxil(DXIL).unwrap();
    k.put("original.dxil", DXIL);
    k.put("root.rts0", root.to_rts0());
    let original = k.inspect("original.dxil");
    let ranges = array(&original, "declared_ranges");
    assert_eq!(ranges.len(), 4);
    assert!(ranges.iter().any(|r| text(r, "class") == "Uav"
        && field(r, "space").as_u64() == Some(0)
        && field(r, "first_register").as_u64() == Some(0)
        && field(r, "last_register").as_u64() == Some(0)));
    let s = k.convert(&[
        "original.dxil",
        "--root-signature",
        "root.rts0",
        "--stage",
        "cs",
        "-e",
        "main",
        "--compiler",
        "native",
        "--msl-only",
        "--target",
        "ios-26.0",
        "--msl",
        "out/shader.metal",
        "--root-out",
        "root.dxbc",
        "--source-out",
        "source",
        "--reflection-out",
        "out/report.json",
    ]);
    assert_eq!(text(&s, "producer"), "native-dxil");
    assert_eq!(text(&s, "action"), "translate");
    assert_eq!(text(&s, "source_entry"), "main");
    assert_eq!(text(field(&s, "requested_target"), "sdk"), "iphoneos");
    assert_eq!(field(&s, "metallib_hash"), &Value::Null);
    let d = field(&s, "direct3d");
    assert_eq!(text(d, "root_origin"), "explicit");
    assert_eq!(array(&s, "native_bindings").len(), 4);
    assert_eq!(array(field(d, "root"), "parameters").len(), 2);
    assert_eq!(k.read("source"), DXIL);
    assert_eq!(k.read("root.dxbc"), root.to_blob());
    assert!(String::from_utf8(k.read("out/shader.metal"))
        .unwrap()
        .contains(text(field(&s, "reflection"), "metal_entry")));
    let file = parse_json(&String::from_utf8(k.read("out/report.json")).unwrap()).unwrap();
    assert_eq!(field(&file, "data"), &s);

    // Same layout, this time embedded in the original module. A bad explicit
    // override must fail instead of falling back to the embedded signature.
    let c = Container::parse(DXIL).unwrap();
    let mut parts: Vec<_> = c.parts.iter().map(|p| (p.fourcc, p.data)).collect();
    let r = root.to_rts0();
    parts.push((*b"RTS0", &r));
    k.put("embedded", build_container(&parts));
    let embedded = k.convert(&["embedded", "--msl-only"]);
    assert_eq!(
        text(field(&embedded, "direct3d"), "root_origin"),
        "embedded"
    );
    k.put("empty", RootSignatureDesc::covering(&[]).to_blob());
    k.fail(
        &[
            "embedded",
            "--root",
            "empty",
            "--msl-only",
            "--msl-out",
            "bad",
        ],
        1,
    );
    assert!(!k.dir.join("bad").exists());
    k.put("bare", c.part(FOURCC_DXIL).unwrap());
    let bare = k.convert(&["bare", "--msl-only", "--root", "root.dxbc"]);
    assert_eq!(text(&bare, "msl_hash"), text(&s, "msl_hash"));
}

#[test]
fn strict_diagnostics_and_unsupported_inputs_do_not_emit_artifacts() {
    let k = Kit::new();
    k.put("hull", HULL);
    for args in [
        vec!["hull", "--compiler", "native", "--out", "bad"],
        vec!["hull", "--msl-only"],
    ] {
        let err = k.fail(&args, 1);
        assert_eq!(text(field(&err, "data"), "kind"), "unsupported");
        assert!(text(&err, "error").contains("explicit root signature"));
    }
    let hull = k.convert(&[
        "hull",
        "--covering-root",
        "--msl-only",
        "--msl-out",
        "hull.metal",
    ]);
    assert_eq!(text(field(&hull, "reflection"), "stage"), "Hull");
    assert_eq!(text(field(&hull, "direct3d"), "root_origin"), "covering");
    k.put("sm1", sm1());
    k.put("badop", words(&[0xffff0300, 0x00001234, 0xffff]));
    let err = k.fail(&["badop", "--msl-only"], 1);
    assert_eq!(text(field(&err, "data"), "kind"), "unsupported");
    assert!(text(&err, "error").contains("word 1"));
    k.put("truncated", &sm1()[..12]);
    let err = k.fail(&["truncated", "--msl-only"], 1);
    assert_eq!(text(field(&err, "data"), "kind"), "invalid_input");
    k.put("raw.hlsl", "float4 main():SV_Target{return 0;}");
    k.put("unknown", b"ordinary text");
    k.put("bad.metallib", b"MTLB");
    for file in ["raw.hlsl", "unknown", "bad.metallib"] {
        k.fail(&[file, "--out", "bad"], 1);
    }
    k.fail(&["sm1", "--msl-only", "--stage", "vertex"], 1);
    k.fail(&["sm1", "--msl-only", "--entry", "absent"], 1);
    k.fail(&["sm1", "--compiler", "msc"], 2);
    k.fail(&["sm1", "--msl-only", "--sizes-buffer", "29"], 2);
    k.fail(&["sm1", "--sdk", "iphoneos"], 2);
    k.fail(&["sm1", "--msl-only", "--out", "bad"], 2);
    k.fail(&["sm1", "--root", "empty", "--linear"], 2);
    k.fail(&["sm1", "--msl-only", "--msl-out", "sm1"], 1);
    k.fail(
        &[
            "sm1",
            "--msl-only",
            "--msl-out",
            "bad",
            "--reflection-out",
            "./bad",
        ],
        1,
    );
    assert_eq!(k.read("sm1"), sm1());
    assert!(!k.dir.join("bad").exists());
}

#[test]
fn output_aliases_leave_originals_and_existing_sidecars_intact() {
    let k = Kit::new();
    k.put("source", sm1());
    k.put("existing", "keep");
    fs::hard_link(k.dir.join("source"), k.dir.join("alias")).unwrap();
    let attempt = |msl: &str, json: &str| {
        k.fail(
            &[
                "source",
                "--msl-only",
                "--msl-out",
                msl,
                "--reflection-out",
                json,
            ],
            1,
        );
    };
    attempt("existing", "alias");
    assert_eq!(k.read("source"), sm1());
    assert_eq!(k.read("existing"), b"keep");
    attempt("fresh", "alias");
    assert!(!k.dir.join("fresh").exists());
    if k.dir.join("SOURCE").exists() {
        attempt("fresh", "FRESH");
        assert!(!k.dir.join("fresh").exists());
    }
}

#[test]
fn library_inspection_keeps_rdat_global_root_and_declines_inferred_local_roots() {
    let k = Kit::new();
    k.put(
        "ray.dxil",
        include_bytes!("../../d3d12-metal/tests/fixtures/dispatch_rays.lib.dxil"),
    );
    let info = k.inspect("ray.dxil");
    assert!(!array(&info, "container_parts")
        .iter()
        .any(|p| p.as_str().unwrap().starts_with("RTS0")));
    assert_eq!(array(field(&info, "root_signature"), "parameters").len(), 4);
    assert!(array(&info, "entry_points")
        .iter()
        .any(|e| text(e, "name") == "RayGenMain"));
    assert!(array(&info, "library_exports").iter().any(|e| {
        text(e, "name") == "RayGenMain"
            && text(e, "stage") == "raygen"
            && text(e, "symbol").contains("RayGenMain")
    }));
    k.fail(&["ray.dxil", "--compiler", "msc"], 1);
    let failure = k.fail(
        &[
            "ray.dxil",
            "--entry",
            "RayGenMain",
            "--compiler",
            "msc",
            "--out",
            "bad",
        ],
        1,
    );
    assert_eq!(text(field(&failure, "data"), "kind"), "unsupported");
    assert!(text(&failure, "error").contains("local signatures"));
    assert!(!k.dir.join("bad").exists());
}

#[test]
fn original_token_and_container_frontends_keep_their_own_abi() {
    let k = Kit::new();
    k.put("pixel", sm1());
    k.put(
        "vertex",
        words(&[0xfffe0101, 1, 0xc00f0000, 0x90e40000, 0xffff]),
    );
    k.put("compute", sm5());
    let s = k.convert(&[
        "pixel",
        "--compiler",
        "native",
        "--msl-only",
        "--no-optimize",
    ]);
    assert_eq!(text(&s, "producer"), "native-sm1-3");
    assert_eq!(text(metadata(&s), "profile"), "ps_1_1");
    assert_eq!(array(metadata(&s), "samplers").len(), 1);
    assert!(field(metadata(&s), "constant_bytes").as_u64().unwrap() > 0);
    assert_eq!(field(field(&s, "direct3d"), "root"), &Value::Null);
    let bindings = field(&s, "native_bindings");
    assert_eq!(text(bindings, "stage_key"), text(metadata(&s), "stage_key"));
    assert_eq!(field(bindings, "optimize").as_bool(), Some(false));
    assert_eq!(field(bindings, "build"), &Value::Null);
    let v = k.convert(&["vertex", "--stage", "vs", "--msl-only"]);
    assert_eq!(text(field(&v, "reflection"), "stage"), "Vertex");
    let c = k.convert(&[
        "compute",
        "--compiler",
        "native",
        "--stage",
        "compute",
        "--linear",
        "--msl-only",
    ]);
    assert_eq!(text(&c, "producer"), "native-dxbc");
    assert_eq!(
        array(field(&c, "reflection"), "threadgroup_size")[1].as_u64(),
        Some(8)
    );
    k.fail(&["compute", "--entry", "wrong", "--msl-only"], 1);
    k.fail(&["compute", "--msl-only", "--covering-root"], 1);
}

#[test]
fn naga_selection_specialization_and_spirv_cleanup() {
    let k = Kit::new();
    k.put("multi.wgsl", WGSL);
    let legacy = k.convert(&["multi.wgsl", "--msl-only"]);
    assert_eq!(text(&legacy, "source_entry"), "first");
    assert_eq!(text(metadata(&legacy), "bounds"), "Unchecked");
    k.fail(&["multi.wgsl", "--compiler", "naga", "--msl-only"], 1);
    let s = k.convert(&[
        "multi.wgsl",
        "--compiler",
        "naga",
        "--entry",
        "store",
        "--constant",
        "value=12",
        "--bind",
        "1:2=buffer:5",
        "--msl-only",
    ]);
    assert_eq!(text(&s, "source_entry"), "store");
    assert_eq!(text(metadata(&s), "bounds"), "ReadZeroSkipWrite");
    assert_eq!(
        field(&array(metadata(&s), "bindings")[0], "index").as_u64(),
        Some(5)
    );
    assert!(text(&s, "msl").contains("buffer(5)"));
    k.fail(
        &[
            "multi.wgsl",
            "--entry",
            "store",
            "--msl-only",
            "--bind",
            "1:2=sampler:5",
        ],
        1,
    );
    k.put("shader.glsl", GLSL);
    k.fail(&["shader.glsl", "--msl-only"], 1);
    let gl = k.convert(&["shader.glsl", "--stage", "compute", "--msl-only"]);
    assert_eq!(text(metadata(&gl), "source_format"), "GLSL");
    let mut spv = sample_vulkan_compute_spirv();
    k.put("base.spv", &spv);
    let same = k.convert(&["base.spv", "--spirv-out", "copy.spv"]);
    assert_eq!(text(&same, "action"), "unchanged");
    assert_eq!(k.read("copy.spv"), spv);
    spv.splice(spv.len() - 8..spv.len() - 8, 0x00010000u32.to_le_bytes());
    k.put("nop.spv", spv);
    let clean = k.convert(&["nop.spv", "--spirv-out", "opt.spv"]);
    assert_eq!(field(&clean, "removed_nops").as_u64(), Some(1));
    assert_eq!(k.read("opt.spv"), k.read("base.spv"));
    let tr = k.convert(&[
        "opt.spv",
        "--msl-only",
        "--compiler",
        "naga",
        "--entry",
        "main",
    ]);
    assert_eq!(text(&tr, "producer"), "naga");
}

#[test]
fn cache_only_blocks_all_importers_even_for_source_only_output() {
    let mut k = Kit::new();
    k.cache_only = true;
    k.put("a.wgsl", WGSL);
    k.put("a.metal", MSL);
    k.put("a.comp", GLSL);
    k.put("a.spv", sample_vulkan_compute_spirv());
    k.put("a.dxil", DXIL);
    k.put("a.dxbc", sm5());
    k.put("ps", sm1());
    for input in ["a.wgsl", "a.comp", "a.spv", "a.dxil", "a.dxbc", "ps"] {
        let error = k.fail(&[input, "--msl-only"], 1);
        assert!(text(&error, "error").contains("cache-only"));
    }
    k.fail(&["a.metal", "--out", "bad"], 1);
    k.fail(&["a.spv", "--spirv-out", "bad"], 1);
    assert!(!k.dir.join("bad").exists());
}

fn round_trip(k: &Kit, file: &str, version: u64, original: &[u8], producer: &str) -> Value {
    let info = k.inspect(file);
    let c = field(&info, "cache");
    assert_eq!(field(c, "version").as_u64(), Some(version));
    assert_eq!(text(c, "producer"), producer);
    let s = k.convert(&[
        file,
        "--out",
        "extracted.metallib",
        "--aw2s-out",
        "copy.aw2s",
    ]);
    assert_eq!(text(&s, "action"), "extract");
    assert_eq!(field(&s, "converted"), &Value::Bool(false));
    for name in [
        "producer",
        "key",
        "reflection",
        "native_bindings",
        "metallib_hash",
    ] {
        assert_eq!(field(c, name), field(&s, name));
    }
    assert_eq!(k.read("extracted.metallib"), original);
    assert_eq!(k.read("copy.aw2s"), k.read(file));
    s
}

#[test]
#[ignore = "requires Xcode Metal tools and iPhoneOS SDK"]
fn original_tokens_share_the_exact_pipeline_key_and_cache_only_requirements() {
    use dxil_metal::{native_sm13::artifact_key, ShaderStage};
    let mut k = Kit::new();
    k.tools = true;
    k.put("pixel.pso", sm1());
    let args = ["pixel.pso", "--compiler", "native", "--target", "ios-26.0"];
    let cold = k.convert(&[&args[..], &["--aw2s-out", "pixel.aw2s", "--out", "lib"]].concat());
    assert_eq!(text(&cold, "action"), "compile");
    let ns = text(field(&cold, "direct3d"), "namespace");
    let key = artifact_key(ns, &sm1(), ShaderStage::Fragment, true);
    assert_eq!(text(&cold, "key"), format!("{key:032x}"));
    let requirements = field(&cold, "native_bindings");
    assert_eq!(
        text(requirements, "original_hash"),
        text(&cold, "input_hash")
    );
    let build = field(requirements, "build");
    assert_eq!(text(build, "namespace"), ns);
    assert_eq!(text(build, "toolchain"), text(&cold, "toolchain"));
    assert_eq!(field(build, "target"), field(&cold, "library_target"));

    k.cache_only = true;
    k.tools = false;
    let hot = k.convert(&[&args[..], &["--out", "cached"]].concat());
    assert_eq!(text(&hot, "action"), "cache-hit");
    assert_eq!(field(&hot, "native_bindings"), requirements);
    assert_eq!(field(&hot, "msl_hash"), &Value::Null);
    assert_eq!(k.read("lib"), k.read("cached"));
    let exact = round_trip(&k, "pixel.aw2s", 4, &k.read("lib"), "native-sm1-3");
    assert_eq!(field(&exact, "native_bindings"), requirements);
    k.fail(&[&args[..], &["--no-optimize"]].concat(), 1);
    k.fail(&["pixel.pso", "--target", "macos-26.0"], 1);
    k.fail(&["pixel.pso", "--msl-out", "bad"], 1);
    assert!(!k.dir.join("bad").exists());
}

#[test]
#[ignore = "requires Xcode Metal tools"]
fn actual_libraries_and_all_cache_versions_work_without_tools_after_export() {
    const COMPARE: &[u8] = include_bytes!("../../dxil-metal/src/native_dxil/fixtures/compare.dxil");
    let mut k = Kit::new();
    k.tools = true;
    k.put("source.dxil", COMPARE);
    k.put(
        "root",
        RootSignatureDesc::covering_dxil(COMPARE).unwrap().to_blob(),
    );
    k.put("source.wgsl", WGSL);
    let args = [
        "source.dxil",
        "--root",
        "root",
        "--compiler",
        "native",
        "--stage",
        "cs",
    ];
    let cold = k.convert(
        &[
            &args[..],
            &[
                "--out",
                "dx.metallib",
                "--aw2s-out",
                "typed.aw2s",
                "--msl-out",
                "native.metal",
            ],
        ]
        .concat(),
    );
    assert_eq!(text(&cold, "action"), "compile");
    // The two samplers have distinct runtime requirements. Preserve both
    // through the typed record, even on a player with no frontend tools.
    let sampler = |register| {
        array(&cold, "native_bindings")
            .iter()
            .find(|r| {
                text(r, "class") == "Sampler" && field(r, "register").as_u64() == Some(register)
            })
            .unwrap()
    };
    assert_eq!(field(sampler(0), "comparison"), &Value::Bool(true));
    assert_eq!(field(sampler(0), "zero_bias"), &Value::Bool(false));
    assert_eq!(field(sampler(1), "comparison"), &Value::Bool(false));
    assert_eq!(field(sampler(1), "zero_bias"), &Value::Bool(false));
    assert_eq!(text(sampler(1), "sampler_lod"), "Gradient");
    let warm = k.convert(&args);
    assert_eq!(text(&warm, "action"), "cache-hit");
    assert_eq!(
        field(&warm, "native_bindings"),
        field(&cold, "native_bindings")
    );
    assert_eq!(text(&warm, "msl_hash"), text(&cold, "msl_hash"));
    let w = k.convert(&[
        "source.wgsl",
        "-e",
        "store",
        "--msl",
        "wgsl.metal",
        "-o",
        "naga.metallib",
        "--aw2s-out",
        "plain.aw2s",
    ]);
    assert_eq!(text(&w, "producer"), "naga");
    assert!(!text(&w, "toolchain").is_empty());
    assert_eq!(&k.read("plain.aw2s")[..8], b"AW2SHC03");
    // Historical v2 is precisely the same untyped body without the producer
    // byte. Use a genuine emitted Metal library and recompute the checksum.
    let mut legacy = k.read("plain.aw2s");
    legacy.truncate(legacy.len() - 16);
    legacy[..8].copy_from_slice(b"AW2SHC02");
    legacy.remove(24);
    legacy.extend(hash128(&legacy).to_le_bytes());
    k.put("old.aw2s", &legacy);
    legacy[32] ^= 1;
    k.put("damaged.aw2s", &legacy);

    k.tools = false;
    k.cache_only = true;
    let replay = k.convert(&args);
    assert_eq!(text(&replay, "action"), "cache-hit");
    assert_eq!(
        field(&replay, "native_bindings"),
        field(&cold, "native_bindings")
    );
    assert_eq!(field(&replay, "msl_hash"), &Value::Null);
    k.fail(&[&args[..], &["--msl-out", "bad"]].concat(), 1);
    let miss = k.fail(&[&args[..], &["--target", "macos-26.0"]].concat(), 1);
    assert!(text(&miss, "error").contains("miss"));
    let typed = round_trip(&k, "typed.aw2s", 4, &k.read("dx.metallib"), "native-dxil");
    assert_eq!(
        field(&typed, "native_bindings"),
        field(&cold, "native_bindings")
    );
    round_trip(&k, "plain.aw2s", 3, &k.read("naga.metallib"), "naga");
    round_trip(&k, "old.aw2s", 2, &k.read("naga.metallib"), "unrecorded");
    k.run("shader-inspect", &["damaged.aw2s"], 1);
    k.fail(&["damaged.aw2s", "--out", "bad"], 1);
    k.fail(&["old.aw2s", "--out", "bad", "--msl-out", "missing"], 1);
    k.fail(&["old.aw2s"], 2);
    assert!(!k.dir.join("bad").exists());
}

#[test]
#[ignore = "requires macOS, iOS and simulator SDKs and Xcode Metal tools"]
fn target_and_public_function_selection_are_real_and_copies_stay_copies() {
    let mut k = Kit::new();
    k.tools = true;
    k.put("source.metal", MSL);
    k.fail(&["source.metal", "--out", "ambiguous"], 1);
    k.fail(
        &["source.metal", "--stage", "vertex", "--entry", "increment"],
        1,
    );
    let s = k.convert(&[
        "source.metal",
        "--compiler",
        "metal",
        "--entry",
        "yellow",
        "--target",
        "macos-26.0",
        "--out",
        "both.metallib",
        "--aw2s-out",
        "yellow.aw2s",
    ]);
    assert_eq!(text(field(&s, "reflection"), "stage"), "Fragment");
    assert_eq!(field(field(&s, "reflection"), "resources"), &Value::Null);
    let raw = k.inspect("both.metallib");
    let record = k.inspect("yellow.aw2s");
    assert_eq!(array(&raw, "entry_points").len(), 2);
    assert_eq!(field(&record, "entry_points"), field(&raw, "entry_points"));
    assert_eq!(
        text(field(field(&record, "cache"), "reflection"), "metal_entry"),
        "yellow"
    );
    k.fail(&["yellow.aw2s", "--entry", "increment", "--out", "bad"], 1);
    let copy = k.convert(&["both.metallib", "--stage", "cs", "--out", "copied.metallib"]);
    assert_eq!(text(&copy, "action"), "copy");
    assert_eq!(field(&copy, "converted"), &Value::Bool(false));
    assert_eq!(field(&copy, "key"), &Value::Null);
    assert_eq!(text(field(&copy, "reflection"), "metal_entry"), "increment");
    assert_eq!(k.read("copied.metallib"), k.read("both.metallib"));
    k.fail(
        &["both.metallib", "--out", "bad", "--target", "ios-26.0"],
        1,
    );
    k.fail(&["both.metallib", "--aw2s-out", "bad"], 2);
    k.put("shader.comp", GLSL);
    k.put("shader.spv", sample_vulkan_compute_spirv());
    k.put("pixel", sm1());
    k.put("compute", sm5());
    for (file, compiler, producer, sdk) in [
        ("shader.comp", "naga", "naga", "iphoneos"),
        ("shader.spv", "naga", "naga", "iphonesimulator"),
        ("pixel", "native", "native-sm1-3", "macosx"),
        ("compute", "native", "native-dxbc", "macosx"),
    ] {
        let s = k.convert(&[
            file,
            "--compiler",
            compiler,
            "--sdk",
            sdk,
            "--deployment",
            "26.0",
            "--out",
            "lib",
            "--msl-out",
            "shader.metal",
            "--aw2s-out",
            "record",
        ]);
        assert_eq!(text(&s, "producer"), producer);
        assert_eq!(text(field(&s, "library_target"), "sdk"), sdk);
        assert_eq!(text(field(&s, "library_target"), "deployment"), "26.0");
        assert!(k.read("lib").starts_with(b"MTLB"));
        assert!(!k.read("shader.metal").is_empty());
        assert_eq!(
            field(&k.inspect("record"), "library_target"),
            field(&s, "library_target")
        );
    }
    assert!(!k.dir.join("bad").exists());
}

#[test]
#[ignore = "requires Metal Shader Converter and Xcode Metal tools"]
fn msc_never_claims_msl_and_mixed_reports_the_actual_producer() {
    let mut k = Kit::new();
    k.tools = true;
    k.put("compute", DXIL);
    let m = k.convert(&["compute", "--compiler", "msc", "--out", "msc.metallib"]);
    assert_eq!(text(&m, "producer"), "msc");
    assert_eq!(text(field(&m, "direct3d"), "root_origin"), "covering");
    assert_eq!(field(&m, "msl_hash"), &Value::Null);
    k.fail(
        &[
            "compute",
            "--compiler",
            "msc",
            "--msl-out",
            "absent",
            "--out",
            "bad",
        ],
        1,
    );
    assert!(!k.dir.join("bad").exists());
    k.put(
        "vertex",
        include_bytes!("../../dxil-metal/tests/fixtures/entry_v2.vs.dxil"),
    );
    let mixed = k.convert(&["vertex", "--compiler", "prefer-native", "--covering-root"]);
    assert_eq!(text(&mixed, "producer"), "msc");
    assert!(text(field(&mixed, "direct3d"), "fallback").contains("MSC selected"));
}

#[test]
fn exact_embedded_selection_also_exports_unsupported_original_bytes() {
    let mut k = Kit::new();
    // The PE scanner reads a byte image. No executable or OS loader is needed.
    let mut image = vec![0; 64];
    image[..2].copy_from_slice(b"MZ");
    image.extend(sm5());
    let pos = format!("{:#x}", image.len());
    image.extend(HULL);
    k.put("image", &image);
    let tr = k.convert(&[
        "image",
        "--offset",
        "0x40",
        "--msl-only",
        "--source-out",
        "selected",
    ]);
    assert_eq!(field(&tr, "file_offset").as_u64(), Some(64));
    assert_eq!(k.read("selected"), sm5());
    k.fail(&["image", "--offset", &pos, "--msl-only"], 1);
    k.fail(&["image", "--offset", "65", "--msl-only"], 1);
    k.cache_only = true;
    k.run(
        "shader-inspect",
        &["image", "--offset", &pos, "--source-out", "original"],
        0,
    );
    assert_eq!(k.read("original"), HULL);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires a physical Metal GPU, Swift and Xcode Metal tools"]
fn exported_compute_functions_run_at_the_reported_names_and_slots() {
    let mut k = Kit::new();
    k.tools = true;
    let verify = k.dir.join("readback");
    assert!(Command::new("xcrun")
        .args(["swiftc", "-framework", "Metal"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/shader_kit/readback.swift"
        ))
        .arg("-o")
        .arg(&verify)
        .status()
        .unwrap()
        .success());
    k.put("source.metal", MSL);
    k.put("store.wgsl", WGSL);
    k.put("store.comp", GLSL);
    k.put(
        "shared.wgsl",
        "
        @group(0) @binding(0) var<storage,read_write> dst: array<u32,4>;
        var<workgroup> scratch: array<u32,5>;
        @compute @workgroup_size(4) fn shared_words(@builtin(local_invocation_index) i: u32) {
            scratch[i] = i+1u;
            workgroupBarrier();
            if i == 0u { dst[0] = scratch[3]; }
        }",
    );
    k.put("store.spv", words(VULKAN_COMPUTE));
    k.put("group.dxbc", sm5());
    k.put("guard.dxil", GUARD);
    k.put("guard.root", guard_root());
    // The empty SM5 entry checks export selection and dispatch only.
    // Each other entry writes independently expected values.
    for (args, expected) in [
        (
            vec![
                "guard.dxil",
                "--entry",
                "Guard",
                "--compiler",
                "native",
                "--root",
                "guard.root",
            ],
            ["2", "8", "1", "guard", "-"],
        ),
        (
            vec!["source.metal", "--entry", "increment"],
            ["0", "1", "1", "0", "1"],
        ),
        (
            vec![
                "store.wgsl",
                "--entry",
                "store",
                "--constant",
                "value=12",
                "--bind",
                "1:2=buffer:5",
            ],
            ["5", "1", "1", "1", "12"],
        ),
        (
            vec!["store.comp", "--bind", "0:1=buffer:3"],
            ["3", "4", "1", "0", "7"],
        ),
        (
            vec![
                "shared.wgsl",
                "--compiler",
                "naga",
                "--bind",
                "0:0=buffer:4",
            ],
            ["4", "4", "1", "0", "4"],
        ),
        (
            vec![
                "store.spv",
                "--compiler",
                "naga",
                "--bind",
                "0:3=buffer:2",
                "--bind",
                "0:7=buffer:6",
                "--push-buffer",
                "15",
                "--constant",
                "11=13",
            ],
            ["6", "4", "2", "spirv", "13"],
        ),
        (
            vec!["group.dxbc", "--compiler", "native"],
            ["-", "4", "8", "0", "0"],
        ),
    ] {
        let report = k.convert(&[args.as_slice(), &["--out", "result.metallib"]].concat());
        let name = text(field(&report, "reflection"), "metal_entry");
        if args[0] == "guard.dxil" {
            assert_eq!(text(&report, "source_entry"), "Guard");
            let bindings = array(&report, "native_bindings");
            assert_eq!(bindings.len(), 2);
            for b in bindings {
                let loc = field(b, "location");
                assert_eq!(text(loc, "kind"), "descriptor");
                assert_eq!(field(loc, "metal_buffer").as_u64(), Some(2));
                let offset = if text(b, "class") == "Srv" { 0 } else { 8 };
                assert_eq!(field(loc, "root_offset_bytes").as_u64(), Some(offset));
            }
        }
        let mut run = Command::new(&verify);
        run.current_dir(&k.dir)
            .env("MTL_DEBUG_LAYER", "1")
            .args(["result.metallib", name])
            .args(expected);
        if text(&report, "producer") == "naga" {
            let allocations = array(metadata(&report), "threadgroup_memory");
            if args[0] == "shared.wgsl" {
                assert_eq!(allocations.len(), 1);
                assert_eq!(field(&allocations[0], "length").as_u64(), Some(32));
            }
            if args[0] == "store.spv" {
                let meta = metadata(&report);
                assert_eq!(field(meta, "push_constant_buffer").as_u64(), Some(15));
                for (binding, index) in [(3, 2), (7, 6)] {
                    assert!(array(meta, "bindings").iter().any(|b| {
                        field(b, "binding").as_u64() == Some(binding)
                            && field(b, "index").as_u64() == Some(index)
                    }));
                }
            }
            for arg in allocations {
                run.arg(field(arg, "index").as_u64().unwrap().to_string())
                    .arg(field(arg, "length").as_u64().unwrap().to_string());
            }
        }
        assert!(run.status().unwrap().success(), "{args:?}");
    }
    opengl::readback(&k, &verify);
}

#[test]
fn legacy_naga_preserves_module_slots_and_runtime_length_indices() {
    let k = Kit::new();
    k.put(
        "two.wgsl",
        "
        @group(0) @binding(1) var<storage,read_write> a: array<u32>;
        @group(0) @binding(2) var<storage,read_write> b: array<u32>;
        @compute @workgroup_size(1) fn use_a() { a[0] = arrayLength(&a); }
        @compute @workgroup_size(1) fn use_b() { b[0] = arrayLength(&b); }",
    );
    let old = k.convert(&["two.wgsl", "-e", "use_b", "--msl-only"]);
    let new = k.convert(&[
        "two.wgsl",
        "--entry",
        "use_b",
        "--msl-only",
        "--compiler",
        "naga",
    ]);
    assert_eq!(field(metadata(&old), "sizes_word_count").as_u64(), Some(2));
    assert!(text(&old, "msl").contains("buffer(1)"));
    assert_eq!(field(metadata(&new), "sizes_word_count").as_u64(), Some(1));
    assert!(text(&new, "msl").contains("buffer(0)"));
}

#[test]
fn commands_have_json_help_and_report_the_actual_layout() {
    let k = Kit::new();
    for command in ["shader-formats", "shader-inspect", "shader-convert"] {
        let help = k.run(command, &["--help"], 0);
        assert!(text(field(&help, "data"), "help").contains(command));
    }
    let root = RootSignatureDesc::covering_dxil(DXIL).unwrap();
    k.put("layout.rts0", root.to_rts0());
    let info = k.inspect("layout.rts0");
    assert_eq!(
        text(field(&info, "root_signature"), "canonical_hash"),
        format!("{:032x}", root.canonical_hash())
    );
}
