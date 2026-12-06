//! Run the Windows guest in d3d12/advanced.c on physical Metal 4.
//!
//! cargo test -p port-loader --test d3d12_advanced_e2e --target aarch64-apple-darwin -- --ignored --test-threads=1 --nocapture
//!
//! Set PORT_TEST_ADVANCED_OUT to an existing directory to retain the guests,
//! reports, logs, captured recipes and sealed inventory. Use a fresh directory
//! for each invocation. Shader validation changes indirect encoding and can
//! prevent Metal from exporting an archive. Exercise both configurations.
//!
//! Both loose and sealed playback must reuse their prepared pipelines.
//! Validate the indirect path separately from shader-instrumented execution.
#![cfg(all(feature = "cli", target_os = "macos", target_arch = "aarch64"))]

mod guest_corpus_common;

use dxil_metal::{
    cache::ray_dispatch_key,
    dxbc,
    precompiled::{self, Bundle},
    pso_cache::rtz_fp_conversion_enabled,
    pso_manifest::{PortablePsoManifest, PsoRecipe},
    ray, CompileOptions, ShaderProducer,
};
use guest_corpus_common::{find_zig, wait_with_timeout, RunResult, TempDir};
use port_factory::{
    json_output::{parse_json, JsonValue},
    pso_prewarm::parse_runner_prewarm_json,
    steam_library::compile_utility_library,
};
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

const LIBRARIES: u64 = 17;
const IMAGES: [&str; 7] = [
    "AS+MS+PS",
    "counted AS+MS+PS",
    "MS+PS",
    "VS+GS+PS",
    "tri VS+HS+DS+PS",
    "tri VS+HS+DS+GS+PS",
    "quad VS+HS+DS+PS",
];

// Embed the same project-owned programs used by the lower-level GPU tests.
// Fill in missing DXBC checksums locally. No DXC install or generated header
// in the checkout is required.
fn build_guest(dir: &Path) {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut header = String::new();
    for (name, file) in [
        ("native_ray", "native_ray"),
        ("ray_query", "rayquery.cs"),
        ("mesh_as", "mesh.as"),
        ("mesh_ms", "mesh.ms"),
        ("mesh_direct", "mesh_direct.ms"),
        ("mesh_ps", "mesh.ps"),
        ("gs_vs", "geometry/VS"),
        ("gs_tri", "geometry/Triangles"),
        ("gs_ps", "geometry/Color"),
        ("tri_vs", "tess_tri.vs"),
        ("tri_hs", "tess_tri.hs"),
        ("tri_ds", "tess_tri.ds"),
        ("quad_vs", "tess_quad.vs"),
        ("quad_hs", "tess_quad.hs"),
        ("quad_ds", "tess_quad.ds"),
        ("tess_gs", "tess_swizzle.gs"),
        ("tess_ps", "tess_color.ps"),
    ] {
        let krate = if file.starts_with("geometry/") {
            "dxil-metal"
        } else {
            "d3d12-metal"
        };
        let mut bytes =
            fs::read(crates.join(format!("{krate}/tests/fixtures/{file}.dxil"))).unwrap();
        if bytes[4..20] == [0; 16] {
            dxbc::sign_container(&mut bytes).unwrap();
        }
        assert!(dxbc::verify_checksum(&bytes), "{file}");
        writeln!(header, "static const unsigned char {name}[] = {{").unwrap();
        for chunk in bytes.chunks(32) {
            for byte in chunk {
                write!(header, "{byte},").unwrap();
            }
            header.push('\n');
        }
        header.push_str("};\n");
    }
    fs::write(dir.join("shaders.h"), header).unwrap();
    fs::write(dir.join("advanced.c"), include_str!("d3d12/advanced.c")).unwrap();
    let zig = find_zig().expect("install Zig with recent MinGW headers or set ZIG");
    let compile = |args: &[&str]| {
        let out = Command::new(&zig)
            .current_dir(dir)
            .env("ZIG_LOCAL_CACHE_DIR", dir.join("zig"))
            .args(["cc", "-target", "x86_64-windows-gnu"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "zig cc {args:?}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    // Compile with the SDK headers, then link only the three needed DLLs.
    // This avoids pulling an unused exception handler into the guest startup.
    compile(&[
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-c",
        "advanced.c",
        "-o",
        "advanced.o",
    ]);
    compile(&[
        "-nostdlib",
        "-Wl,-e,mainCRTStartup",
        "-Wl,--subsystem,console",
        "advanced.o",
        "-ld3d12",
        "-lkernel32",
        "-lucrtbase",
        "-o",
        "advanced.exe",
    ]);
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Build,
    Loose,
    Sealed,
}

struct Fixture {
    base: PathBuf,
    validation: bool,
    _temp: Option<TempDir>,
}

impl Fixture {
    fn new(validation: bool) -> Self {
        let label = if validation { "validation" } else { "archive" };
        let (base, temp) = if let Some(parent) = std::env::var_os("PORT_TEST_ADVANCED_OUT") {
            let dir = fs::canonicalize(parent).unwrap().join(label);
            fs::create_dir(&dir).expect("use a fresh PORT_TEST_ADVANCED_OUT");
            (dir, None)
        } else {
            let tmp = TempDir::new("d3d12-advanced");
            (tmp.path().to_owned(), Some(tmp))
        };
        for sub in ["home", "drive", "empty", "Contents/Resources/ShaderCache"] {
            fs::create_dir_all(base.join(sub)).unwrap();
        }
        build_guest(&base);
        Self {
            base,
            validation,
            _temp: temp,
        }
    }

    fn store(&self) -> PathBuf {
        self.base.join("Contents/Resources/ShaderCache")
    }

    fn runner(&self, label: &str, mode: Mode) -> Command {
        // Deny reads even if the build machine has system-wide converters.
        // On playback also deny absolute invocations of the offline tools.
        let mut profile = String::from(
            r#"(version 1)
            (allow default)
            (deny network-outbound (remote ip "*:*"))
            (deny process-exec (regex #"/(metal-shaderconverter|dxilconv|dxil-metald)$"))
            (deny file-read* (regex #"/(libmetalirconverter|libdxilconv)([.][^/]*)?[.]dylib$"))
        "#,
        );
        if mode != Mode::Build {
            profile.push_str(
                r#"(deny process-exec (regex #"/(metal|metal-tt|metal-ar|metallib|xcrun|dxc)$"))"#,
            );
        }
        let host = if mode == Mode::Sealed {
            self.base.join("Contents/MacOS/port-runner")
        } else {
            PathBuf::from(env!("CARGO_BIN_EXE_port-runner"))
        };
        let mut cmd = Command::new("/usr/bin/sandbox-exec");
        cmd.args(["-p", &profile])
            .arg(host)
            .env_clear()
            .current_dir(&self.base)
            .env("HOME", self.base.join("home"))
            .env("CFFIXED_USER_HOME", self.base.join("home"))
            .env("TMPDIR", std::env::temp_dir())
            .env("TRANSLATOR_HOME", self.base.join("drive"))
            .env("PORT_AOT_DIR", self.base.join("aot"))
            .env("PORT_AOT", "0")
            .env("PORT_LOG_DIR", self.base.join(label))
            .env("PORT_CONTROL_DIR", self.base.join("control"))
            .env("PORT_HEADLESS", "1")
            .env("PORT_CHILD_STDIO", "1")
            .env("AW2_NO_ACTIVATE", "1")
            .env("AW2_RAYTRACING", "1")
            .env("PORT_EI_ICB", "1")
            .env("PORT_PREWARM_SHADERS", "off")
            // Measure this guest's requests independently of a concurrent
            // background archive scan, including in the bad-record process.
            .env("PORT_PSO_HYDRATE", "0")
            .env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_TARGET", "macos-27.0")
            .env("PORT_SHADER_CACHE", self.store())
            .env("PORT_PSO_CACHE", self.base.join("pso"))
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADER_MANIFEST", "off")
            .env("PORT_PSO_MANIFEST", "off")
            .env("METAL_IRCONVERTER_DYLIB", self.base.join("absent"))
            .env("AW2_DXILCONV", self.base.join("absent"))
            .env("MTL_DEBUG_LAYER", "1")
            .env(
                "MTL_SHADER_VALIDATION",
                if self.validation { "1" } else { "0" },
            )
            .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
            .env("RUST_LOG", "info");
        if self.validation {
            cmd.env("PORT_PSO_CACHE", "off");
        }
        if mode == Mode::Build {
            cmd.env("PATH", "/usr/bin:/bin")
                .env("PORT_SHADER_BACKEND", "inprocess")
                .env("PORT_PSO_MANIFEST", self.store().join(precompiled::RECIPES));
        } else {
            cmd.env("PATH", self.base.join("empty"))
                .env("PORT_SHADER_BACKEND", "cache-only");
        }
        if mode == Mode::Loose && !self.validation {
            cmd.env("PORT_METAL_UTILITY_DIR", self.base.join("utility-cache"));
        }
        if mode == Mode::Sealed {
            // The bundle owns the utility library even in a parent environment
            // that selected a different, missing development cache.
            cmd.env("PORT_METAL_UTILITY_DIR", self.base.join("missing-cache"));
            cmd.env("PORT_REQUIRED_SHADER_NAMESPACE", self.namespace());
        }
        cmd
    }

    fn namespace(&self) -> String {
        let names: Vec<_> = fs::read_dir(self.store())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|s| s.starts_with("pf2-native-"))
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        names[0].clone()
    }

    fn run(&self, label: &str, cmd: &mut Command, status: i32) -> RunResult {
        let dir = self.base.join(label);
        fs::create_dir(&dir).unwrap();
        let child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut result = wait_with_timeout(child, Duration::from_secs(180));
        fs::write(dir.join("stdout"), &result.stdout).unwrap();
        fs::write(dir.join("stderr"), &result.stderr).unwrap();
        if let Ok(log) = fs::read_to_string(dir.join("port-runner.log")) {
            result.log.push_str(&log);
        }
        assert_eq!(result.exit_code, Some(status), "{label}\n{}", result.log);
        for error in [
            "failed assertion",
            "GPU Address Fault",
            "IOGPUCommandBufferError",
            "Shader Validation Error",
            "Invalid Metal usage",
            "Error detected in dispatch",
            "Invalid device load",
            "Invalid device store",
            "UNIMPLEMENTED",
            "FAIL ",
        ] {
            assert!(
                !result.log.contains(error),
                "{label}: {error}\n{}",
                result.log
            );
        }
        result
    }

    fn play(&self, label: &str, mode: Mode, fault: bool) {
        let report = self.base.join(label).join("boot.json");
        let mut cmd = self.runner(label, mode);
        cmd.arg("--pe")
            .arg(self.base.join("advanced.exe"))
            .arg("--report-json")
            .arg(&report);
        if fault {
            cmd.args(["--", "--bad-sbt"]);
        }
        let result = self.run(label, &mut cmd, 0);
        let log = &result.log;
        assert!(log.contains("Metal API Validation Enabled"), "{log}");
        assert_eq!(
            log.contains("Metal GPU Validation Enabled"),
            self.validation,
            "{log}"
        );
        let mut expected = Vec::new();
        if fault {
            expected
                .push("ADVANCED rejected damaged shader identifier and retired fence".to_owned());
            assert!(
                log.lines().any(
                    |s| s.contains("native DispatchRays GPU fault") && s.contains("identifier")
                ),
                "{log}"
            );
        } else {
            expected.push("ADVANCED DXR matched 24 ray payloads and both guards".to_owned());
            expected
                .push("ADVANCED RayQuery matched 16 rays through table and root SRVs".to_owned());
            expected.extend(
                IMAGES.map(|stage| format!("ADVANCED {stage} matched all 1024 RGBA8 pixels")),
            );
            expected.push("ADVANCED PASS".to_owned());
            assert!(!log.contains("native DispatchRays GPU fault"), "{log}");
        }
        let actual: Vec<_> = result
            .stdout
            .lines()
            .filter(|s| s.starts_with("ADVANCED "))
            .collect();
        assert_eq!(actual, expected, "{label}\n{log}");
        for line in actual {
            eprintln!("{line}");
        }
        let data = parse_json(&fs::read_to_string(report).unwrap()).unwrap();
        assert_eq!(
            data.get("exit")
                .unwrap()
                .get("kind")
                .and_then(JsonValue::as_str),
            Some("clean_exit")
        );
        assert!(data
            .get("unresolved_imports")
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty());
        assert_eq!(
            data.get("stubs")
                .unwrap()
                .get("total_hits")
                .and_then(JsonValue::as_u64),
            Some(0)
        );
        let stats = data.get("shaders").unwrap();
        eprintln!("{label} {}", stats.to_json_compact());
        let n = |name| stats.get(name).and_then(JsonValue::as_u64).unwrap();
        assert_eq!(n("tier1_failures") + n("pso_failures"), 0);
        if mode == Mode::Build {
            assert_eq!(n("tier1_compiles"), LIBRARIES);
            assert_eq!(n("tier1_disk_hits"), 0);
            assert!(n("pso_compiles") >= 8);
        } else {
            assert_eq!(n("tier1_disk_hits"), if fault { 1 } else { LIBRARIES });
            assert_eq!(n("tier1_compiles"), 0);
            if !self.validation {
                assert_eq!(n("pso_compiles"), 0);
                assert!(n("pso_archive_hits") >= if fault { 1 } else { 9 });
            }
        }
    }

    // Even a fully prepared device archive must not hide a missing or
    // damaged dispatch library. Identify that exact link using the recorded
    // state and restore it before checking successful guest execution.
    fn reject_damaged_dispatch(&self) {
        let manifest = PortablePsoManifest::load(self.store().join(precompiled::RECIPES)).unwrap();
        let name = self.namespace();
        let key = manifest
            .entries
            .iter()
            .find_map(|entry| {
                let PsoRecipe::Raytracing { state } = &entry.recipe else {
                    return None;
                };
                let options = CompileOptions {
                    ray_tracing: Some(ray::configuration(
                        state.shader_config,
                        state.pipeline_config,
                    )),
                    ..Default::default()
                };
                Some(ray_dispatch_key(entry.key, &name, &options))
            })
            .unwrap();
        let filename = format!("{key:032x}.aw2s");
        let index = fs::read_to_string(self.store().join(precompiled::INDEX)).unwrap();
        let entry = index
            .split_whitespace()
            .find(|s| s.ends_with(&filename))
            .unwrap();
        let file = self.store().join(entry);
        let saved = self.base.join("withheld");
        fs::rename(&file, &saved).unwrap();
        for label in ["missing-dispatch", "corrupt-dispatch"] {
            if label == "corrupt-dispatch" {
                fs::write(&file, b"truncated").unwrap();
            }
            let mut cmd = self.runner(label, Mode::Sealed);
            cmd.arg("--pe").arg(self.base.join("advanced.exe"));
            let result = self.run(label, &mut cmd, 1);
            let log = &result.log;
            assert!(
                log.contains("precompiled shader bundle")
                    && log.contains("DXR recipe")
                    && log.contains(&filename)
                    && !log.contains("ADVANCED "),
                "{log}"
            );
        }
        fs::rename(saved, file).unwrap();
    }

    // A rasterization-disabled vertex expander can be listed by an archive
    // without being loadable. Prepare the shared compute expansion path,
    // then require a real archive hit with the default in-pass preference.
    fn prepare_loose(&self, recipes: usize) {
        let root = self.base.join("utility-cache");
        for (label, mode, action) in [
            ("prepare-loose", Mode::Build, "--prewarm-shaders"),
            ("verify-loose", Mode::Loose, "--verify-pso-cache"),
        ] {
            let out = self.run(
                label,
                self.runner(label, mode)
                    .env("PORT_METAL_UTILITY_DIR", &root)
                    .args([action, "--prewarm-jobs", "1", "--json", "--pso-manifest"])
                    .arg(self.store().join(precompiled::RECIPES)),
                0,
            );
            let s = parse_runner_prewarm_json(&out.stdout).unwrap();
            eprintln!("{label} {s:?}");
            assert_eq!(s.shader_namespace, self.namespace());
            assert_eq!(s.shader_compiler, "native");
            assert_eq!(s.tier1_new_compiles + s.tier1_failed + s.pso_failed, 0);
            if mode == Mode::Build {
                assert!(s.utility_pipelines > 0);
                assert_eq!(s.pso_new_compiles, 0, "the guest manifest was already warm");
                assert!(s.archive_written.as_ref().is_some_and(|p| p.is_file()));
            } else {
                assert_eq!(s.shader_backend, "cache-only");
                assert!(s.verify_passed);
                assert_eq!(s.verify_pso_hits, recipes);
                assert_eq!(s.verify_archive_hits, recipes as u64);
                assert_eq!(s.verify_compiles + s.verify_tier1_compiles, 0);
            }
        }
        let files: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        let lib = files[0].join(precompiled::utility_library(rtz_fp_conversion_enabled()));
        let original = fs::read(&lib).unwrap();
        let mut damaged = original.clone();
        *damaged.last_mut().unwrap() ^= 1;
        fs::remove_file(&lib).unwrap();
        for label in ["missing-utility", "corrupt-utility"] {
            if label == "corrupt-utility" {
                fs::write(&lib, &damaged).unwrap();
            }
            let out = self.run(
                label,
                self.runner(label, Mode::Loose)
                    .arg("--pe")
                    .arg(self.base.join("advanced.exe")),
                1,
            );
            assert!(
                out.log.contains("invalid or missing loose Metal utilities"),
                "{}",
                out.log
            );
            assert!(!out.log.contains("ADVANCED "));
        }
        fs::write(&lib, &original).unwrap();
        let receipt = files[0].join("receipt.txt");
        let saved = fs::read(&receipt).unwrap();
        fs::write(&receipt, b"stale receipt\n").unwrap();
        for (label, mode, action) in [
            ("stale-verify", Mode::Loose, "--verify-pso-cache"),
            ("stale-prepare", Mode::Build, "--prewarm-shaders"),
        ] {
            let out = self.run(
                label,
                self.runner(label, mode)
                    .env("PORT_METAL_UTILITY_DIR", &root)
                    .args([action, "--pso-manifest"])
                    .arg(self.store().join(precompiled::RECIPES)),
                1,
            );
            assert!(
                out.log.contains("invalid or missing loose Metal utilities"),
                "{}",
                out.log
            );
            assert_eq!(fs::read(&receipt).unwrap(), b"stale receipt\n");
            assert_eq!(fs::read(&lib).unwrap(), original);
        }
        fs::write(&receipt, saved).unwrap();
    }

    fn recipes(&self) -> usize {
        let s = PortablePsoManifest::load(self.store().join(precompiled::RECIPES))
            .unwrap()
            .inspect(true);
        eprintln!("advanced recipes {s:?}");
        assert!(s.clean_tail && s.missing_blobs + s.corrupt_blobs == 0);
        assert_eq!(
            (s.raytracing, s.compute, s.mesh, s.geometry, s.tessellation),
            (1, 1, 2, 1, 3)
        );
        // Shader validation uses expanded arguments. Ordinary playback must
        // capture and prepare the extra indirect mesh render descriptor.
        assert_eq!(s.mesh_icb, usize::from(!self.validation));
        assert_eq!(s.unique_recipes, 8 + s.mesh_icb);
        s.unique_recipes
    }
}

#[test]
#[ignore = "requires Zig, Xcode Metal tools and a ray-capable Metal 4 device"]
fn advanced_guest_execution() {
    let f = Fixture::new(true);
    f.play("build", Mode::Build, false);
    f.recipes();
    f.play("loose", Mode::Loose, false);
    f.play("bad-record", Mode::Loose, true);
}

#[test]
#[ignore = "requires Zig, Xcode Metal tools and a ray-capable Metal 4 device"]
fn advanced_guest_archive() {
    let f = Fixture::new(false);
    f.play("build", Mode::Build, false);
    let recipes = f.recipes();
    f.prepare_loose(recipes);
    f.play("loose", Mode::Loose, false);

    // Force independent destination preparation using only the linked recipes.
    // Activation chooses a new device cache by the sealed inventory hash.
    let resources = f.store().parent().unwrap().to_owned();
    fs::write(
        resources.join("game.toml"),
        "[app]\nid = \"advanced\"\nname = \"Advanced\"\nexe = \"advanced.exe\"\n",
    )
    .unwrap();
    let player = f.base.join("Contents/MacOS/port-runner");
    fs::create_dir_all(player.parent().unwrap()).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_port-runner"), &player).unwrap();
    let rtz = rtz_fp_conversion_enabled();
    let tmp = f.base.join("utilities");
    compile_utility_library(&tmp, &d3d12_metal::metal::clear::bundled_source(), rtz).unwrap();
    let name = precompiled::utility_library(rtz);
    fs::copy(tmp.join(name), f.store().join(name)).unwrap();
    let bundle = Bundle {
        root: f.store(),
        namespace: f.namespace(),
        gpu_family: CompileOptions::default().min_gpu_family as u32,
        moltenvk: false,
        requests: 0,
        recipes,
    };
    bundle.seal().unwrap();
    let verified = Bundle::verify_for(&f.store(), precompiled::Platform::MacOS).unwrap();
    assert_eq!(verified.producers.len(), 1);
    assert_eq!(
        verified.producers[ShaderProducer::NativeDxil.as_str()] as u64,
        LIBRARIES
    );

    for (label, action) in [
        ("prepare", "--prewarm-shaders"),
        ("verify", "--verify-pso-cache"),
    ] {
        let out = f.run(
            label,
            f.runner(label, Mode::Sealed)
                .args([action, "--prewarm-jobs", "1", "--json"]),
            0,
        );
        let s = parse_runner_prewarm_json(&out.stdout).unwrap();
        eprintln!("{label} {s:?}");
        assert_eq!(s.shader_namespace, bundle.namespace);
        assert_eq!(s.shader_compiler, "native");
        assert_eq!(s.shader_backend, "cache-only");
        assert_eq!(s.tier1_new_compiles + s.tier1_failed + s.pso_failed, 0);
        if label == "prepare" {
            assert!(s.was_cold_device && s.utility_pipelines > 0);
            assert_eq!(s.pso_new_compiles, recipes);
        } else {
            assert!(s.verify_passed);
            assert_eq!(s.verify_pso_hits, recipes);
            assert_eq!(s.verify_archive_hits, recipes as u64);
            assert_eq!(s.verify_compiles + s.verify_tier1_compiles, 0);
        }
    }
    f.reject_damaged_dispatch();
    f.play("sealed", Mode::Sealed, false);
    f.play("sealed-bad-record", Mode::Sealed, true);
    Bundle::verify(&f.store()).unwrap();
}
