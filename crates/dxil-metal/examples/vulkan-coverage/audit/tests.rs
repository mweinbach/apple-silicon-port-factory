use super::*;
use input::Binary;
use report::{Check, Status};

fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

#[test]
fn identity_and_declarations_survive_endianness_damage_and_unknown_models() {
    assert_eq!(
        input::sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let mut module = validator::CONTROL.to_vec();
    module.extend([
        0x5000f,
        20999,
        3,
        0x000078,
        42,
        0x40000 | spirv::Op::GraphEntryPointARM as u32,
        1,
        0x0067,
        2,
    ]);
    let le = words(&module);
    let be: Vec<_> = module.iter().flat_map(|w| w.to_be_bytes()).collect();
    let a = Binary::read(&le);
    let b = Binary::read(&be);
    assert!(a.problems.is_empty() && b.problems.is_empty());
    assert_eq!(a.points, b.points);
    assert_eq!(a.encode(&a.words), le);
    assert_eq!(b.encode(&b.words), be);
    assert_eq!(a.points[0].model, "GLCompute");
    assert_eq!(a.points[1].name, "x");
    assert_eq!(a.points[1].execution_model, Some(20999));
    assert_eq!(a.points[2].model, "GraphARM");
    assert_eq!(a.points[2].execution_model, None);
    for tail in [&[0u8][..], &[0, 0, 0, 0], &[15, 0, 8, 0]] {
        let partial = Binary::read(&[le.as_slice(), tail].concat());
        assert_eq!(partial.points, a.points);
        assert!(!partial.problems.is_empty());
    }
}

#[test]
fn flags_are_explicit_and_cannot_disable_validation() {
    let parse = |args: &[&str]| super::parse(args.iter().map(OsString::from));
    let opts = parse(&[
        "--strict",
        "--pso",
        "--target-env",
        "vulkan1.4",
        "--scalar-block-layout",
        "a",
        "b",
    ])
    .unwrap()
    .unwrap();
    assert_eq!(opts.level, Level::SyntheticLink);
    assert_eq!(opts.target_env, "vulkan1.4");
    assert_eq!(opts.flags, ["--scalar-block-layout"]);
    assert_eq!(opts.roots.len(), 2);
    assert!(opts.strict);
    for bad in [
        &["--skip-block-layout", "a"][..],
        &["--target-env", "spv1.6", "a"],
        &["--json"],
    ] {
        assert!(parse(bad).is_err());
    }
}

#[test]
fn compiler_disagreement_is_not_an_invalid_original() {
    let mut entry = report::Entry::default();
    entry.optimized_spirv = Check::unsupported("unknown stage");
    entry.msl = Check::unsupported("unknown stage");
    let mut module = report::Module {
        sha256: "test".into(),
        bytes: 1,
        paths: vec![
            input::Location {
                root: 0,
                path: "one".into()
            };
            2
        ],
        original: Check::passed(),
        declarations: Check::passed(),
        entries: vec![entry],
    };
    let status = |m: &mut report::Module, strict| {
        report::summarize(
            std::slice::from_mut(m),
            &[],
            &[],
            true,
            true,
            Level::Translation,
            strict,
        )
    };
    assert_eq!(status(&mut module, false).files.all.msl.unsupported, 2);
    assert_eq!(status(&mut module, false).unique.all.msl.unsupported, 1);
    assert_eq!(status(&mut module, false).exit_code, 0);
    assert_eq!(status(&mut module, true).exit_code, 5);
    module.entries[0].msl = Check::error("compiler failure");
    assert_eq!(status(&mut module, false).exit_code, 4);
    assert_eq!(status(&mut module, false).unique.original.invalid, 0);
    module.entries.clear();
    assert_eq!(status(&mut module, true).exit_code, 5);
    module.original = Check::new(Status::Invalid, "bad original");
    assert_eq!(status(&mut module, false).exit_code, 3);
    assert!(!status(&mut module, false).coverage_complete);
}

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = env::temp_dir().join(format!(
            "vulkan-audit-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn options(&self) -> Options {
        parse(["--strict".into(), self.0.clone().into_os_string()])
            .unwrap()
            .unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn reject_incomplete_inventory_and_broken_validator_without_charging_inputs() {
    use std::{
        fs,
        os::unix::fs::{symlink, PermissionsExt},
    };
    let dir = Temp::new();
    let mut opts = dir.options();
    opts.validator = dir.0.join("absent");
    let (s, _) = collect(&opts);
    assert!(!s.inventory_complete);
    assert_eq!(s.exit_code, 4);
    fs::write(dir.0.join("a.spv"), words(validator::CONTROL)).unwrap();
    symlink(&dir.0, dir.0.join("loop")).unwrap();
    symlink(dir.0.join("absent"), dir.0.join("unreadable.spv")).unwrap();
    let (s, r) = collect(&opts);
    assert_eq!(s.files.original.not_run, 1);
    assert_eq!(s.files.original.invalid, 0);
    assert_eq!(s.files.all.msl.passed, 0);
    assert_eq!(r["inventory_errors"].as_array().unwrap().len(), 2);
    assert!(r["roots"][0]["manifest_sha256"].is_null());
    let fake = dir.0.join("bad-validator");
    fs::write(&fake, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'SPIRV-Tools broken'; else cat >/dev/null; fi\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(validator::Validator::open(&fake, vec![])
        .err()
        .unwrap()
        .contains("expected Invalid"));
}

#[test]
#[ignore = "requires Khronos spirv-val on PATH"]
fn reports_every_path_preserves_partial_entries_and_revalidates() {
    use std::fs;
    let dir = Temp::new();
    let nested = dir.0.join("sub");
    fs::create_dir(&nested).unwrap();
    let mut original = validator::CONTROL.to_vec();
    // Define u32 %5, constant %6 = 3, then add %6 to itself inside the function.
    original[3] = 8;
    let function = original.iter().position(|&w| w == 0x50036).unwrap();
    original.splice(function..function, [0x40015, 5, 32, 0, 0x4002b, 5, 6, 3]);
    let ret = original.len() - 2;
    original.splice(ret..ret, [0x50000 | spirv::Op::IAdd as u32, 5, 7, 6, 6]);
    let bytes = words(&original);
    fs::write(dir.0.join("wrong.frag.SPV"), &bytes).unwrap();
    fs::write(nested.join("raw.bin"), &bytes).unwrap();
    fs::write(nested.join("other.txt"), b"ignored").unwrap();
    let be: Vec<_> = original.iter().flat_map(|w| w.to_be_bytes()).collect();
    fs::write(nested.join("big.spirv"), &be).unwrap();
    let mut opts = dir.options();
    opts.flags.push("--scalar-block-layout".into());
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 0, "{r}");
    assert!(s.coverage_complete);
    assert_eq!(s.files.modules, 3);
    assert_eq!(s.unique.modules, 2);
    assert_eq!(s.files.by_model["GLCompute"].changed, 3);
    assert_eq!(s.unique.all.rewrites, 2);
    assert_eq!(s.files.all.metallib.not_run, 3);
    assert_eq!(r["validator"]["flags"], json!(["--scalar-block-layout"]));
    assert_eq!(r["roots"][0]["other_files"], 1);
    for m in r["modules"].as_array().unwrap() {
        assert_eq!(
            m["entries"][0]["optimized_spirv"]["evidence"]["validation"]["status"],
            "passed"
        );
        assert_eq!(m["entries"][0]["dispatch"], "not_run");
    }
    // The partial declaration is useful for diagnosis. Neither compiler gets credit.
    fs::write(nested.join("bad.spv"), &bytes[..bytes.len() - 1]).unwrap();
    fs::write(nested.join("empty.spv"), []).unwrap();
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 3, "{r}");
    assert!(s.inventory_complete && !s.entry_inventory_complete);
    assert_eq!(s.files.original.invalid, 2);
    assert_eq!(s.files.all.original.invalid, 1);
    assert_eq!(s.files.without_entries, 1);
    assert_eq!(s.files.all.optimized_spirv.not_run, 1);
    assert_eq!(s.files.all.msl.not_run, 1);
    opts.all_files = true;
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 3, "{r}");
    assert_eq!(s.files.original.invalid, 3);
    assert_eq!(r["roots"][0]["other_files"], 0);
    assert_eq!(s.files.without_entries, 2);
}

#[test]
#[ignore = "requires Khronos spirv-val on PATH"]
fn cache_only_keeps_inventory_but_rejects_tool_discovery() {
    let dir = Temp::new();
    std::fs::write(dir.0.join("one.spv"), words(validator::CONTROL)).unwrap();
    let mut opts = dir.options();
    dxil_metal::cache::run_cache_only(|| {
        assert_eq!(collect(&opts).0.exit_code, 0);
        opts.level = Level::Metallib;
        let (s, r) = collect(&opts);
        assert_eq!(s.exit_code, 4);
        assert_eq!(s.files.all.msl.passed, 1);
        assert_eq!(s.files.all.metallib.not_run, 1);
        assert!(r["compiler"]["metal_toolchain"].is_null());
        assert!(r["setup_errors"][0]
            .as_str()
            .unwrap()
            .contains("cache-only"));
    });
}

fn spv(source: &str) -> Vec<u8> {
    encode(naga::front::wgsl::parse_str(source).unwrap())
}

fn encode(module: naga::Module) -> Vec<u8> {
    use naga::{back::spv, valid::*};
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
    let options = spv::Options {
        lang_version: (1, 3),
        flags: spv::WriterFlags::empty(),
        ..Default::default()
    };
    words(&spv::write_vec(&module, &info, &options, None).unwrap())
}

#[test]
#[ignore = "requires spirv-val, Xcode Metal tools and a physical Metal 4 device"]
fn point_coordinates_require_a_supplied_point_vertex() {
    use naga::{front::glsl, ShaderStage};
    let dir = Temp::new();
    let glsl = |stage, source: &str| {
        encode(
            glsl::Frontend::default()
                .parse(&glsl::Options::from(stage), source)
                .unwrap(),
        )
    };
    let fs = glsl(ShaderStage::Fragment,"#version 450\nlayout(location=0) out vec4 color; void main(){color=vec4(gl_PointCoord,0,1);}");
    let vertex = dir.0.join("vertex.spv");
    std::fs::write(dir.0.join("fragment.spv"), fs).unwrap();
    std::fs::write(
        &vertex,
        glsl(
            ShaderStage::Vertex,
            "#version 450\nvoid main(){gl_Position=vec4(0,0,0,1);}",
        ),
    )
    .unwrap();
    let mut opts = dir.options();
    opts.level = Level::SyntheticLink;
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 5, "{r}");
    assert_eq!(s.files.all.device_function.passed, 2);
    assert_eq!(s.ordinary_probes.passed, 0);
    std::fs::write(
        &vertex,
        glsl(
            ShaderStage::Vertex,
            "#version 450\nvoid main(){gl_Position=vec4(0,0,0,1);gl_PointSize=5.;}",
        ),
    )
    .unwrap();
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 0, "{r}");
    assert_eq!(s.ordinary_probes.passed, 1);
    assert_eq!(r["ordinary_probes"][0]["evidence"]["topology"], "point");

    // The exporter and the audit must preserve the same declared output.
    use dxil_metal::vulkan_shader::program;
    let bytes = std::fs::read(&vertex).unwrap();
    let digest = input::sha256(&bytes);
    assert_eq!(
        r["ordinary_probes"][0]["evidence"]["vertex"]["sha256"],
        digest
    );
    let m = r["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["sha256"] == digest)
        .unwrap();
    let entry = &m["entries"][0];
    let export = program::translate(&[program::Stage {
        words: &Binary::read(&bytes).words,
        model: Some(program::ExecutionModel::Vertex),
        entry: entry["name"].as_str().unwrap(),
        specialization: &[],
    }])
    .unwrap();
    let evidence = &entry["msl"]["evidence"];
    assert_eq!(evidence["reflection"]["point_size"], true);
    assert_eq!(evidence["reflection"], export.interface["reflection"]);
    assert_eq!(evidence["sha256"], input::sha256(export.msl.as_bytes()));
}

#[test]
#[ignore = "requires spirv-val, Xcode Metal tools and a physical Metal 4 device"]
fn real_links_keep_multi_entry_identity_and_decline_unmatched_fragment() {
    let dir = Temp::new();
    let source = r#"
        struct V { @builtin(position) pos: vec4<f32>, @location(4) uv: vec2<f32> }
        @vertex fn project(@location(7) xy: vec2<f32>) -> V {
            return V(vec4<f32>(xy, 0, 1), xy);
        }
        struct Colors { @location(2) i: vec4<u32>, @location(5) rg: vec2<f32>, @location(6) rgb: vec3<f32> }
        @fragment fn color(@location(4) uv: vec2<f32>) -> Colors {
            return Colors(vec4<u32>(u32(uv.x), 2, 3, 4), uv, vec3<f32>(uv, 1));
        }
        @group(1) @binding(3) var<storage,read_write> dst: array<u32>;
        @compute @workgroup_size(4) fn store(@builtin(global_invocation_id) i: vec3<u32>) {
            dst[i.x] = i.x;
        }
    "#;
    std::fs::write(dir.0.join("three.spv"), spv(source)).unwrap();
    let mut opts = dir.options();
    opts.level = Level::SyntheticLink;
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 0, "{r}");
    assert_eq!(s.files.modules, 1);
    assert_eq!(s.files.all.synthetic_link.passed, 3);
    assert_eq!(s.files.all.device_function.passed, 3);
    assert_eq!(r["vulkan"]["application_pipeline"], "not_run");
    let entries = r["modules"][0]["entries"].as_array().unwrap();
    let fragment = entries.iter().find(|e| e["name"] == "color").unwrap();
    let index = fragment["synthetic_link"]["evidence"]["probe"]
        .as_u64()
        .unwrap() as usize;
    let link = &r["ordinary_probes"][index]["evidence"];
    assert_eq!(link["kind"], "vertex_fragment");
    assert_eq!(link["colors"]["2"]["format"], "rgba8uint");
    assert_eq!(link["colors"]["5"]["format"], "rg8unorm");
    assert_eq!(link["colors"]["6"]["write"], "rgb");
    assert_eq!(link["colors"]["6"]["format"], "rg11b10float");
    assert_eq!(link["vertex_layout"]["attributes"][0]["location"], 7);
    assert_eq!(link["vertex"]["sha256"], r["modules"][0]["sha256"]);
    let wrong = "@fragment fn no_match(@location(4) f: f32) -> @location(0) vec4<f32> { return vec4<f32>(f); }";
    std::fs::write(dir.0.join("mismatch.spv"), spv(wrong)).unwrap();
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 5, "{r}");
    assert_eq!(s.files.all.device_function.passed, 4);
    assert_eq!(s.files.all.synthetic_link.passed, 3);
    assert_eq!(s.files.all.synthetic_link.unsupported, 1);
}

fn stage(bytes: &[u8], model: Option<u32>, entry: &str) -> Value {
    json!({"sha256":input::sha256(bytes), "model":model, "entry":entry})
}

fn list(dir: &Temp, name: &str, groups: Value) -> PathBuf {
    let file = dir.0.join(name);
    std::fs::write(&file, serde_json::to_vec(&groups).unwrap()).unwrap();
    file
}

#[test]
#[ignore = "requires jq, spirv-val and Xcode Metal tools"]
fn package_map_checks_the_export_and_keeps_missing_entries() {
    use dxil_metal::vulkan_store::programs::{Package, Validation};
    use std::{fs, process::Command};
    let dir = Temp::new();
    let bytes = words(validator::CONTROL);
    let digest = input::sha256(&bytes);
    fs::write(dir.0.join("original.spv"), &bytes).unwrap();
    fs::write(dir.0.join("again.spv"), &bytes).unwrap();
    // The intact declaration is useful even though the module is truncated.
    fs::write(dir.0.join("damaged.spv"), &bytes[..bytes.len() - 4]).unwrap();
    let mut opts = dir.options();
    opts.level = Level::Metallib;
    opts.programs.push(list(
        &dir,
        "one.json",
        json!([{
            "label":"selected", "stages":[stage(&bytes,Some(5),"main")]
        }]),
    ));
    let (s, report) = collect(&opts);
    assert_eq!(s.exit_code, 3, "{report}");
    assert_eq!(s.unique.original.passed, 1);
    let path = list(&dir, "audit.json", report);
    let export = dir.0.join("programs");
    let index = export.join("programs.json");
    let jq = |compare: bool| {
        let mut cmd = Command::new("jq");
        if compare {
            cmd.args(["--slurpfile", "package"]).arg(&index);
        }
        cmd.args(["-e", include_str!("../package-programs.jq")])
            .arg(&path)
            .output()
            .unwrap()
    };
    let selected = jq(false);
    assert!(
        selected.status.success(),
        "{}",
        String::from_utf8_lossy(&selected.stderr)
    );
    let groups: Vec<_> = serde_json::from_slice(&selected.stdout).unwrap();
    assert_eq!(groups.len(), 2);
    let tools = MetalToolchain::discover(native_target().unwrap()).unwrap();
    let (package, _) = Package::build(
        &groups,
        &tools,
        Validation {
            target_env: opts.target_env,
            scalar_block_layout: false,
        },
        |sha| {
            assert_eq!(sha, digest);
            Ok(bytes.clone())
        },
    )
    .unwrap();
    package.export(&export).unwrap();
    let mapped = jq(true);
    assert!(
        mapped.status.success(),
        "{}",
        String::from_utf8_lossy(&mapped.stderr)
    );
    let modules: Vec<Value> = serde_json::from_slice(&mapped.stdout).unwrap();
    assert_eq!(modules.len(), 2);
    for m in modules {
        let slots = m["entries"][0]["programs"].as_array().unwrap();
        if m["sha256"] == digest {
            assert_eq!(m["paths"].as_array().unwrap().len(), 2);
            assert_eq!(slots.len(), 2);
            assert_eq!(slots[0]["label"], "selected");
            assert_eq!(slots[1]["label"], format!("ordinary/{digest}/0"));
            assert_eq!(slots[1]["stage_index"], 0);
        } else {
            assert_eq!(m["original"], "invalid");
            assert!(slots.is_empty());
        }
    }
    let mut changed: Value = serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
    changed["inventory"]["programs"]["selected"]["metallib_sha256"] = json!("other");
    fs::write(&index, serde_json::to_vec(&changed).unwrap()).unwrap();
    assert!(!jq(true).status.success());
}

fn pinned_sample(name: &str, expected: &str) -> PathBuf {
    let root = env::var_os("PORT_TEST_VULKAN_SAMPLES")
        .expect("set PORT_TEST_VULKAN_SAMPLES to the pinned Vulkan-Samples shaders directory");
    let file = PathBuf::from(root).join(name);
    assert_eq!(
        input::sha256(&std::fs::read(&file).unwrap()),
        expected,
        "{name}"
    );
    file
}

#[test]
#[ignore = "requires jq, spirv-val, Xcode Metal tools and a physical Metal 4 device"]
fn package_replay_rebuilds_every_probe_without_originals() {
    use dxil_metal::vulkan_store::programs::{Package, Validation};
    use std::{fs, process::Command};
    let bytes = spv(r#"
        struct V { @builtin(position) pos: vec4<f32>, @location(2) uv: vec2<f32> }
        @vertex fn project(@location(4) xy: vec2<f32>) -> V {
            return V(vec4<f32>(xy,0,1),xy);
        }
        @fragment fn color(@location(2) uv:vec2<f32>) -> @location(1) vec4<f32> {
            return vec4<f32>(uv,0,1);
        }
        @compute @workgroup_size(1) fn sum() {}
    "#);
    let tools = MetalToolchain::discover(native_target().unwrap()).unwrap();
    for partial in [false, true] {
        let dir = Temp::new();
        let original = dir.0.join("three.spv");
        fs::write(&original, &bytes).unwrap();
        let mut opts = dir.options();
        opts.level = Level::SyntheticLink;
        let mut selected = vec![json!({"label":"compute","stages":[stage(&bytes,Some(5),"sum")]})];
        if partial {
            // This explicit singleton has no partner of its own, even
            // though the ordinary pair links the very same fragment.
            selected.push(json!({"label":"single","stages":[stage(&bytes,Some(4),"color")]}));
        }
        opts.programs
            .push(list(&dir, "groups.json", json!(selected)));
        let (s, r) = collect(&opts);
        let strict = if partial { 5 } else { 0 };
        assert_eq!(s.exit_code, strict, "{r}");
        let report = list(&dir, "source.json", r.clone());
        let selected = Command::new("jq")
            .args(["-e", include_str!("../package-programs.jq")])
            .arg(&report)
            .output()
            .unwrap();
        assert!(selected.status.success());
        let groups: Vec<_> = serde_json::from_slice(&selected.stdout).unwrap();
        let (package, _) = Package::build(
            &groups,
            &tools,
            Validation {
                target_env: opts.target_env,
                scalar_block_layout: false,
            },
            |sha| {
                assert_eq!(sha, input::sha256(&bytes));
                Ok(bytes.clone())
            },
        )
        .unwrap();
        let root = dir.0.join("package");
        package.export(&root).unwrap();
        fs::remove_file(original).unwrap();
        fs::remove_file(&opts.programs[0]).unwrap();
        let args = vec![
            root.as_os_str().to_owned(),
            "--id".into(),
            package.id().into(),
            "--report".into(),
            report.as_os_str().to_owned(),
        ];
        let run = |tail: &[&str]| {
            replay::run(args.iter().cloned().chain(tail.iter().map(OsString::from))).unwrap()
        };
        let digest = input::sha256(&fs::read(&report).unwrap());
        assert_eq!(run(&["--report-sha256", &digest]), 0);
        assert_eq!(run(&["--strict"]), strict);
        let mut altered = r.clone();
        altered["ordinary_probes"][0]["evidence"]["kind"] = json!("other");
        fs::write(&report, serde_json::to_vec(&altered).unwrap()).unwrap();
        assert_eq!(run(&["--report-sha256", &digest]), 4);
        assert_eq!(run(&[]), 4);
        let mut altered = r.clone();
        altered["programs"][0]["msl"]["evidence"]["interface"] = json!({});
        fs::write(&report, serde_json::to_vec(&altered).unwrap()).unwrap();
        assert_eq!(run(&[]), 4);
        fs::write(&report, serde_json::to_vec(&r).unwrap()).unwrap();
        let first = &package.inventory().programs["compute"];
        fs::write(
            root.join(format!("{}.metallib", first.metallib_sha256)),
            b"damaged",
        )
        .unwrap();
        assert_eq!(run(&[]), 4);
    }
}

#[test]
#[ignore = "requires the public pin, spirv-val, Xcode Metal tools and a physical Metal 4 device"]
fn external_vulkan_triangle_table_keeps_the_host_contract() {
    let fragment = pinned_sample(
        "fragment_shader_barycentric/glsl/object.frag.spv",
        "b69f337eb93ddcbc2b1b987d0e79939f5f2eafeeee66ed40cf6d3bb18addb747",
    );
    let vertex = pinned_sample(
        "fragment_shader_barycentric/glsl/object.vert.spv",
        "95632c0b2c8a24a232e0968334653fd23e81a8117a5267406d5e7dbe112e1e15",
    );
    let dir = Temp::new();
    let mut opts = dir.options();
    opts.level = Level::SyntheticLink;
    opts.roots = vec![fragment];
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 5, "{r}");
    assert_eq!(s.files.all.device_function.passed, 1);
    assert_eq!(s.files.all.default_direct.metal_link, 0);
    let entry = &r["modules"][0]["entries"][0];
    let requirements = &entry["msl"]["evidence"]["reflection"]["requirements"];
    let table: Value =
        serde_json::from_str(requirements["triangle_table.v1"].as_str().unwrap()).unwrap();
    assert_eq!(table["topology"], "triangle_list");
    assert_eq!(table["per_vertex"][0]["location"], 0);
    assert_eq!(table["ir_affine_location"], 1);

    opts.roots.push(vertex);
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 0, "{r}");
    assert_eq!(s.ordinary_probes.passed, 1);
    let probe = &r["ordinary_probes"][0]["evidence"];
    assert_eq!(probe["topology"], "triangle");
    let inputs = &probe["fragment_interface"]["inputs"];
    assert_eq!(inputs["locations"], json!({}));
    assert_eq!(
        inputs["ir_only_locations"],
        json!({"0":"triangle_attribute","1":"affine_barycentrics"})
    );
    assert_eq!(r["device"]["draw"], "not_run");
    assert_eq!(r["vulkan"]["application_pipeline"], "not_run");
}

#[test]
#[ignore = "requires the public pin, spirv-val, Xcode Metal tools and a physical Metal 4 device"]
fn external_vulkan_post_tessellation_needs_a_selected_pair_and_matching_fragment() {
    let groups: Vec<Value> =
        serde_json::from_str(include_str!("../samples-programs.json")).unwrap();
    let group = groups
        .iter()
        .find(|g| g["label"] == "terrain_tessellation/glsl/terrain")
        .unwrap();
    let stages = &group["stages"];
    let dir = Temp::new();
    let mut opts = dir.options();
    opts.level = Level::SyntheticLink;
    opts.roots = vec![
        pinned_sample(
            "terrain_tessellation/glsl/terrain.tesc.spv",
            stages[0]["sha256"].as_str().unwrap(),
        ),
        pinned_sample(
            "terrain_tessellation/glsl/terrain.tese.spv",
            stages[1]["sha256"].as_str().unwrap(),
        ),
        pinned_sample(
            "terrain_tessellation/glsl/terrain.frag.spv",
            "8001ff3416608feb5533246f21d322fbfefa800b9fc44d3e0ad3a4056cc0306a",
        ),
    ];
    // Two independent stage PSOs supply no selected patch program.
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 5, "{r}");
    assert_eq!(s.automatic_programs.link.passed, 2);
    assert_eq!(s.files.all.default_direct.metal_link, 2);
    assert_eq!(s.post_tessellation_probes.passed, 0);

    opts.programs.push(list(&dir, "pair.json", json!([group])));
    // Same location, wrong width. This fragment must remain unmatched even
    // when a complete pair and another compatible fragment are available.
    let wrong = dir.0.join("scalar.spv");
    std::fs::write(&wrong, spv("@fragment fn scalar(@location(0) x:f32) -> @location(0) vec4<f32> { return vec4<f32>(x); }")).unwrap();
    let wrong_digest = input::sha256(&std::fs::read(&wrong).unwrap());
    opts.roots.push(wrong);
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 5, "{r}");
    assert_eq!(s.requested_programs.link.passed, 1);
    assert_eq!(s.automatic_programs.link.passed, 2);
    assert_eq!(s.files.all.default_direct.metal_link, 3);
    assert_eq!(s.ordinary_probes.passed, 1);
    assert_eq!(s.post_tessellation_probes.passed, 1);
    assert_eq!(r["device"]["ordinary_pipeline_builds"], 0);
    let probe = &r["ordinary_probes"][0]["evidence"];
    assert_eq!(probe["vertex_program"], 0);
    assert_eq!(
        probe["vertex_outputs"]["locations"]
            .as_object()
            .unwrap()
            .len(),
        6
    );
    assert_eq!(
        probe["vertex_metal_entry"],
        r["programs"][0]["msl"]["evidence"]["functions"][1]["name"]
    );
    assert_eq!(
        probe["fragment"]["sha256"],
        input::sha256(&std::fs::read(&opts.roots[2]).unwrap())
    );
    let m = r["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["sha256"] == wrong_digest)
        .unwrap();
    let entry = &m["entries"][0];
    assert_eq!(entry["device_function"]["status"], "passed");
    assert_eq!(entry["synthetic_link"]["status"], "unsupported");
    assert!(entry["default_direct"]["metal_link"].is_null());
    assert_eq!(r["vulkan"]["draw"], "not_run");

    // Omit the unmatched control and opt into the exact selected group.
    // Both patch stages must still appear in the linked entry inventory.
    opts.roots.pop();
    opts.no_auto_programs = true;
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 0, "{r}");
    assert!(s.optimizer_complete && s.coverage_complete);
    assert_eq!(s.requested_programs.link.passed, 1);
    assert_eq!(s.automatic_programs.groups, 0);
    assert_eq!(s.files.all.default_direct.metal_link, 3);
    opts.programs.clear();
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 5, "{r}");
    assert!(!s.default_direct_complete);
    assert_eq!(s.automatic_programs.groups, 0);
}

#[test]
fn pinned_groups_use_the_exporters_schema_and_ordered_originals() {
    use dxil_metal::vulkan_shader::program::Group;
    use std::collections::BTreeSet;
    let groups: Vec<Group> =
        serde_json::from_str(include_str!("../samples-programs.json")).unwrap();
    let mut labels = BTreeSet::new();
    let mut requests = BTreeSet::new();
    let mut graphs = 0;
    for g in &groups {
        g.validate().unwrap();
        assert!(labels.insert(&g.label));
        assert!(requests.insert(serde_json::to_vec(&g.stages).unwrap()));
        if g.link_model().unwrap().is_none() {
            assert_eq!(g.stages.len(), 1);
            graphs += 1;
        }
    }
    assert_eq!(graphs, 3);
    assert_eq!(groups.len(), 34);
    assert_eq!(groups.iter().map(|g| g.stages.len()).sum::<usize>(), 88);

    let extra: Vec<Group> =
        serde_json::from_str(include_str!("../samples-cross-language.json")).unwrap();
    assert_eq!(extra.len(), 1);
    let composed = &extra[0];
    composed.validate().unwrap();
    assert!(composed.label.starts_with("independent composition"));
    assert!(!labels.contains(&composed.label));
    let original = |lang: &str| {
        &groups
            .iter()
            .find(|g| g.label == format!("ray_tracing_invocation_reorder/{lang}"))
            .unwrap()
            .stages
    };
    let glsl = original("glsl");
    let slang = original("slang");
    assert_eq!(glsl[0], slang[0]);
    assert_ne!(glsl[1], slang[1]);
    let mut expected = slang.clone();
    expected[1] = glsl[1].clone();
    assert_eq!(composed.stages, expected);
}

#[test]
fn bad_manifests_are_visible_even_if_another_list_parses() {
    let dir = Temp::new();
    let input = stage(b"some bytes", None, "graph");
    let files = [
        list(&dir, "empty.json", json!([])),
        list(
            &dir,
            "unexpected.json",
            json!([{"label":"g","stages":[input],"other":true}]),
        ),
        list(
            &dir,
            "missing-model.json",
            json!([{"label":"g","stages":[{"sha256":input["sha256"],"entry":"graph"}]}]),
        ),
        list(&dir, "good.json", json!([{"label":"g","stages":[input]}])),
        dir.0.join("absent.json"),
    ];
    let mut errors = vec![];
    let groups = programs::Programs::read(&files, &mut errors);
    assert_eq!(errors.len(), 4);
    assert_eq!(groups.manifests.len(), 5);
    assert_eq!(groups.rows.len(), 1);
    assert_eq!(groups.rows[0].source, Some((3, 0)));
    assert_eq!(groups.rows[0].group.stages[0].model, None);
}

#[test]
#[ignore = "requires Khronos spirv-val on PATH"]
fn group_inputs_must_match_the_exact_validated_entry() {
    let dir = Temp::new();
    let bytes = words(validator::CONTROL);
    let broken = &bytes[..bytes.len() - 1];
    std::fs::write(dir.0.join("first.spv"), &bytes).unwrap();
    std::fs::write(dir.0.join("second.spv"), &bytes).unwrap();
    std::fs::write(dir.0.join("broken.spv"), broken).unwrap();
    let a = stage(&bytes, Some(5), "main");
    let mut duplicate_spec = a.clone();
    duplicate_spec["specialization"] = json!([[7, 2], [7, 3]]);
    let mut options = dir.options();
    options.programs.push(list(
        &dir,
        "groups.json",
        json!([
            {"label":"bad input","stages":[stage(broken,Some(5),"main")]},
            {"label":"not present","stages":[stage(b"other",Some(5),"main")]},
            {"label":"wrong model","stages":[stage(&bytes,Some(4),"main")]},
            {"label":"wrong entry","stages":[stage(&bytes,Some(5),"other")]},
            {"label":"duplicate spec","stages":[duplicate_spec]},
            {"label":"good","stages":[a]},
        ]),
    ));
    let (s, r) = collect(&options);
    assert_eq!(s.exit_code, 4, "{r}");
    assert_eq!(s.requested_programs.inputs.invalid, 1);
    assert_eq!(s.requested_programs.inputs.error, 4);
    assert_eq!(s.requested_programs.msl.passed, 1);
    assert_eq!(s.requested_programs.msl.not_run, 5);
    assert_eq!(r["programs"][0]["inputs"]["status"], "invalid");
    assert_eq!(r["programs"][5]["source"], json!([0, 5]));
    assert_eq!(s.files.original.invalid, 1);
    assert_eq!(s.files.all.default_direct.msl, 2);
    assert_eq!(s.unique.all.default_direct.msl, 1);
    assert_eq!(s.files.all.default_direct.metal_link, 0);
}

#[test]
#[ignore = "requires Khronos spirv-val on PATH"]
fn a_specialized_request_cannot_fill_default_or_optimizer_gaps() {
    let dir = Temp::new();
    let bytes = words(validator::CONTROL);
    std::fs::write(dir.0.join("module.spv"), &bytes).unwrap();
    let mut input = stage(&bytes, Some(5), "main");
    input["specialization"] = json!([[27, 5]]);
    let mut opts = dir.options();
    opts.programs.push(list(
        &dir,
        "spec.json",
        json!([{"label":"unknown constant","stages":[input]}]),
    ));
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 5, "{r}");
    assert!(s.default_direct_complete && s.optimizer_complete);
    assert!(!s.requested_programs_complete);
    assert_eq!(s.requested_programs.msl.unsupported, 1);
    assert_eq!(
        r["programs"][0]["group"]["stages"][0]["specialization"],
        json!([[27, 5]])
    );
    assert_eq!(r["modules"][0]["entries"][0]["programs"], json!([0]));
}

#[test]
#[ignore = "requires spirv-val, Xcode Metal tools and a physical Metal 4 device"]
fn byte_identical_program_replays_with_a_reflected_slot_and_guard_words() {
    use dxil_metal::{cache::run_cache_only, vulkan_shader::program};
    use objc2_foundation::NSString;
    use objc2_metal::*;
    let dir = Temp::new();
    let bytes = spv(r#"
        @group(2) @binding(11) var<storage,read_write> values: array<u32, 6>;
        @compute @workgroup_size(4) fn transform(@builtin(local_invocation_index) i: u32) {
            values[i+1] = 3u * values[i+1] + i;
        }
    "#);
    std::fs::write(dir.0.join("kernel.spv"), &bytes).unwrap();
    let mut opts = dir.options();
    opts.level = Level::SyntheticLink;
    opts.programs.push(list(
        &dir,
        "program.json",
        json!([{
            "label":"readback", "stages":[stage(&bytes,Some(5),"transform")]
        }]),
    ));
    let (s, r) = collect(&opts);
    assert_eq!(s.exit_code, 0, "{r}");
    assert!(s.coverage_complete);
    assert_eq!(s.requested_programs.link.passed, 1);
    assert_eq!(
        r["modules"][0]["entries"][0]["default_direct"]["metal_link"],
        "entry"
    );
    assert_eq!(s.ordinary_probes.passed, 1);
    assert_eq!(s.unique.all.default_direct.metal_link, 1);
    assert_eq!(r["vulkan"]["dispatch"], "not_run");
    let row = &r["programs"][0];
    let binary = Binary::read(&bytes);
    let model = Some(program::ExecutionModel::GLCompute);
    let t = program::translate(&[program::Stage {
        words: &binary.words,
        model,
        entry: "transform",
        specialization: &[],
    }])
    .unwrap();
    assert_eq!(
        input::sha256(t.msl.as_bytes()),
        row["msl"]["evidence"]["sha256"]
    );
    let tools = MetalToolchain::discover(native_target().unwrap()).unwrap();
    let library = tools.compile(&t.msl).unwrap();
    assert_eq!(
        input::sha256(&library),
        row["metallib"]["evidence"]["sha256"]
    );
    let interface = &row["msl"]["evidence"]["interface"];
    let binding = &interface["reflection"]["bindings"][0];
    assert_eq!(binding["set"], 2);
    assert_eq!(binding["binding"], 11);
    assert_eq!(binding["metal"], "buffer");
    let slot = binding["index"].as_u64().unwrap() as usize;
    // Only this authored, fixed-size fixture has an execution oracle. Its
    // command buffer is deliberately outside the inventory and its totals.
    run_cache_only(|| {
        assert!(MetalToolchain::discover(native_target().unwrap()).is_err());
        let device = MTLCreateSystemDefaultDevice().unwrap();
        eprintln!(
            "Checking byte-identical program readback on {}",
            device.name()
        );
        let lib = program::load_library(&device, &library).unwrap();
        let mut wrong = t.functions.clone();
        wrong[0].kind = program::FunctionKind::Vertex;
        assert!(program::check_functions(&lib, &wrong).is_err());
        wrong[0].name.push_str("_missing");
        assert!(program::link(&device, &lib, model, &wrong, interface).is_err());
        program::link(&device, &lib, model, &t.functions, interface).unwrap();
        let f = lib
            .newFunctionWithName(&NSString::from_str(&t.functions[0].name))
            .unwrap();
        let pso = device
            .newComputePipelineStateWithFunction_error(&f)
            .unwrap();
        let queue = device.newCommandQueue().unwrap();
        let data = [0xdeadbeef_u32, 5, 11, 19, 23, 0x87654321];
        let buffer = device
            .newBufferWithLength_options(
                std::mem::size_of_val(&data),
                MTLResourceOptions::StorageModeShared,
            )
            .unwrap();
        let ptr = buffer.contents().as_ptr().cast::<[u32; 6]>();
        // The shared allocation holds all six words. CPU accesses occur only
        // before submission and after successful command-buffer completion.
        unsafe { ptr.write_unaligned(data) };
        let cb = queue.commandBuffer().unwrap();
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(&pso);
        // The reflected index names this shader's only buffer. It remains
        // allocated through completion and the entire fixed array is bound.
        unsafe { enc.setBuffer_offset_atIndex(Some(&buffer), 0, slot) };
        let size = |width| MTLSize {
            width,
            height: 1,
            depth: 1,
        };
        enc.dispatchThreadgroups_threadsPerThreadgroup(size(1), size(4));
        enc.endEncoding();
        cb.commit();
        cb.waitUntilCompleted();
        assert_eq!(
            cb.status(),
            MTLCommandBufferStatus::Completed,
            "{:?}",
            cb.error()
        );
        assert_eq!(
            unsafe { ptr.read_unaligned() },
            [data[0], 15, 34, 59, 72, data[5]]
        );
    });
}

#[test]
#[ignore = "requires Khronos spirv-val on PATH"]
fn default_credit_names_the_actual_program_and_excludes_other_specializations() {
    // Add a uint SpecId 27 with default 7 to the control module.
    let mut module = validator::CONTROL.to_vec();
    module[3] = 7;
    let before_types = module.iter().position(|&w| w == 0x20013).unwrap();
    module.splice(
        before_types..before_types,
        [
            0x40047, 6, 1, 27, // OpDecorate %6 SpecId 27
            0x40015, 5, 32, 0, // %5 = OpTypeInt 32 0
            0x40032, 5, 6, 7, // %6 = OpSpecConstant %5 7
        ],
    );
    let bytes = words(&module);
    let plain = stage(&bytes, Some(5), "main");
    let mut variant = plain.clone();
    variant["specialization"] = json!([[27, 41]]);
    let dir = Temp::new();
    let validator = validator::Validator::open(
        std::path::Path::new("spirv-val"),
        vec!["--target-env".into(), "vulkan1.3".into()],
    )
    .unwrap();
    for with_default in [false, true] {
        let mut groups = vec![json!({"label":"variant","stages":[variant]})];
        if with_default {
            groups.push(json!({"label":"default","stages":[plain]}));
        }
        let mut errors = vec![];
        // Isolate the real program route. No ordinary emission or device probe
        // is requested here, so neither can accidentally supply the evidence.
        let mut audit = compile::Audit {
            validator: Some(&validator),
            target: None,
            tools: None,
            device: None,
            functions: Default::default(),
            programs: programs::Programs::read(
                &[list(&dir, "requests.json", json!(groups))],
                &mut errors,
            ),
        };
        assert!(errors.is_empty());
        let mut modules = [audit.inspect(&input::sha256(&bytes), &bytes)];
        modules[0].paths.push(input::Location {
            root: 0,
            path: "compute".into(),
        });
        let patches = audit.programs.run(&mut modules, None, None, &mut errors);
        assert!(patches.is_empty() && errors.is_empty());
        let s = report::summarize(
            &mut modules,
            &audit.programs.rows,
            &[],
            true,
            true,
            Level::Translation,
            true,
        );
        assert_eq!(
            s.requested_programs.msl.passed,
            groups.len(),
            "{}",
            json!(audit.programs.rows)
        );
        assert_eq!(s.exit_code, if with_default { 0 } else { 5 });
        assert_eq!(s.files.all.msl.not_run, 1);
        assert_eq!(s.files.all.default_direct.msl, usize::from(with_default));
        let evidence = json!(modules[0].entries[0].default_direct);
        assert_eq!(
            evidence["msl"],
            if with_default {
                json!({"program":1})
            } else {
                Value::Null
            }
        );
        assert!(evidence["metal_link"].is_null());
    }
}
