//! Live Win64 Vulkan 1.3 compute and presentation. The project guest runs
//! the original Khronos shaders. Keep those binaries private and unchanged.
use super::*;
use dxil_metal::{
    spirv_metal::MetalTarget,
    vulkan_shader::optimize_spirv,
    vulkan_store::{self, digest, Capture, Store},
    ShaderStage,
};
use std::{collections::BTreeSet, env, fs};

#[path = "timeline/oracle.rs"]
mod oracle;
#[path = "timeline/package.rs"]
mod package;
#[path = "timeline/sandbox.rs"]
mod sandbox;

// --drive-c selects a translator root. The guest C: is its drive_c child.
const READBACK: &str = "drive_c/drive_c/vulkan-life.rgba";

// Vulkan-Samples 65d2ec562c5d34ab025e208b4588be102b9f86b7. The oracle,
// resources and exact workgroup counts are specific to these modules.
const INPUTS: [(&str, &str, &str); 10] = [
    (
        "G_INIT",
        "glsl/game_of_life_init.comp.spv",
        "750b4cd83ef560f503269435a26b04cbad3f8ad79d20fc0a26555801dbf29162",
    ),
    (
        "G_UPDATE",
        "glsl/game_of_life_update.comp.spv",
        "866c3bb9485a44caa2aa5a5ea076f20814fcec5039d6082aba8d1b089a6df0f3",
    ),
    (
        "G_MUTATE",
        "glsl/game_of_life_mutate.comp.spv",
        "7ebc3881722dd7d7dbb84325efbfc07f66a789066f7f89093cdac66840536292",
    ),
    (
        "G_VERT",
        "glsl/render.vert.spv",
        "c2c64247e3c003305e050680ec7ab175cd2a7f377a7a65da129dcb72c2349725",
    ),
    (
        "G_FRAG",
        "glsl/render.frag.spv",
        "aaed3b8f6e834a96e35c4f3e5bdabc002214a5c5751b370cf72571d45d5fe103",
    ),
    (
        "S_INIT",
        "slang/game_of_life_init.comp.spv",
        "af953e4a63479c484fad2ae4b982ad88642455e734f17eb7067151c74e085c3a",
    ),
    (
        "S_UPDATE",
        "slang/game_of_life_update.comp.spv",
        "a2df8899b20fd97f4916cd5e070f326ecc6e61a154038673011fa1b7b633a8d3",
    ),
    (
        "S_MUTATE",
        "slang/game_of_life_mutate.comp.spv",
        "f3a309a8872217e43d917dd23938827f511c0c752183c5094040bfdd93ebaffd",
    ),
    (
        "S_VERT",
        "slang/render.vert.spv",
        "8470649487b064e572fe2887e6af40d02a34048de26f8f1c0575daf0110cf1aa",
    ),
    (
        "S_FRAG",
        "slang/render.frag.spv",
        "906d2e49d422d1c31c115e7932d21794002464e60bb3d49932270688df9b189e",
    ),
];

fn required(name: &str) -> PathBuf {
    PathBuf::from(env::var_os(name).unwrap_or_else(|| panic!("set {name}")))
        .canonicalize()
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn validate_spirv(tool: &Path, module: &Path) {
    assert!(
        Command::new(tool)
            .args(["--target-env", "vulkan1.3"])
            .arg(module)
            .status()
            .unwrap()
            .success(),
        "invalid module {}",
        module.display()
    );
}

fn inputs() -> Vec<(&'static str, Vec<u32>)> {
    let samples = required("PORT_TEST_VULKAN_SAMPLES").join("timeline_semaphore");
    let val = required("PORT_TEST_SPIRV_VAL");
    INPUTS
        .iter()
        .map(|&(name, file, sha)| {
            let path = samples.join(file);
            let bytes = fs::read(&path).unwrap();
            assert_eq!(digest(&bytes), sha, "wrong {file}");
            validate_spirv(&val, &path);
            (
                name,
                bytes
                    .chunks_exact(4)
                    .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                    .collect(),
            )
        })
        .collect()
}

fn original_hashes() -> BTreeSet<String> {
    INPUTS.iter().map(|(_, _, sha)| sha.to_string()).collect()
}

fn optimized_hashes(shaders: &[(&str, Vec<u32>)]) -> BTreeSet<String> {
    shaders
        .iter()
        .map(|(name, words)| {
            let stage = if name.ends_with("VERT") {
                ShaderStage::Vertex
            } else if name.ends_with("FRAG") {
                ShaderStage::Fragment
            } else {
                ShaderStage::Compute
            };
            let result = optimize_spirv(words, stage, "main").unwrap();
            let bytes: Vec<_> = result
                .words
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            digest(&bytes)
        })
        .collect()
}

fn driver_hashes(dir: &Path) -> BTreeSet<String> {
    let val = required("PORT_TEST_SPIRV_VAL");
    fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|s| s == "spv"))
        .map(|p| {
            validate_spirv(&val, &p);
            digest(&fs::read(p).unwrap())
        })
        .collect()
}

fn validate_log(log: &str) {
    for marker in [
        "Metal API Validation Enabled",
        "Metal GPU Validation Enabled",
        "STORE_BEFORE_SHADERS",
        "LIFE_FINISHED",
        "VK_E2E_PASS",
        "MoltenVK version 1.4.0,",
    ] {
        assert!(log.contains(marker), "missing {marker}");
    }
    let lower = log.to_ascii_lowercase();
    for bad in [
        "fail:",
        "unimplemented",
        "[mvk-error]",
        "failed assertion",
        "gpu address fault",
        "gpu fault",
        "validation error",
        "validation failure",
        "execution of the command buffer was aborted",
        "command buffer error",
        "[mtldebug",
        "mtlcommandbuffererrordomain",
        "iogpucommandbuffererror",
        "port_vk_shader passthrough",
        "port_vk_shader rejected",
    ] {
        assert!(!lower.contains(bad), "unexpected {bad}");
    }
}

fn check_submitted(log: &str, backend: &str) {
    let stages: Vec<_> = log
        .lines()
        .filter(|line| line.contains("PORT_VK_SHADER submitted"))
        .collect();
    let expected = format!(" backend={backend} ");
    assert_eq!(stages.len(), INPUTS.len());
    assert!(stages
        .iter()
        .all(|line| line.contains(&expected) && line.contains(" batch_result=0 ")));
}

fn check_playback(store: &Store, log: &str, sealed: bool) {
    validate_log(log);
    store.verify_links(log.as_bytes()).unwrap();
    check_submitted(log, "metallib");
    // MoltenVK cannot count an MSL compilation in the shared Direct3D
    // startup probe. Check that the process also disabled that source path.
    assert!(log.contains("source probe disabled"));
    eprintln!("verified links and disabled startup source probe");
    // The ordinary driver compiles one startup command library. Both
    // drivers must load all ten guest stages and create eight device pipelines.
    if sealed {
        assert_eq!(store::counters("sealed", log), [0, 0, 11, 8]);
    } else {
        assert_eq!(store::counters("ordinary", log), [0, 1, 10, 8]);
    }
    assert_eq!(store::imports(log), 0);
    assert!(!log.contains("PORT_VK_STORE captured"));
}

fn readbacks(file: &Path, log: &str) -> Vec<u8> {
    let bytes = fs::read(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    oracle::check(&bytes, log).unwrap_or_else(|e| panic!("{}: {e:#}", file.display()));
    eprintln!("{} bytes sha256={}", bytes.len(), digest(&bytes));
    bytes
}

struct Run<'a> {
    exe: &'a Path,
    driver: &'a Path,
    dir: &'a Path,
    arguments: bool,
    optimized: &'a BTreeSet<String>,
}

impl Run<'_> {
    fn launch(
        &self,
        label: &str,
        mode: &str,
        flip: bool,
        inventory: &Path,
    ) -> (Option<i32>, String) {
        let dir = self.dir.join(label);
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("driver")).unwrap();
        let capture = self.dir.join("capture");
        let replay = mode == "cache-only";
        let runner = Path::new(env!("CARGO_BIN_EXE_port-runner"));
        let mut cmd = if replay {
            sandbox::playback(&[&capture], inventory, &[runner])
        } else {
            Command::new(runner)
        };
        cmd.arg("--pe").arg(self.exe);
        let (code, log, _) = run_guest(
            cmd,
            self.driver,
            &dir,
            true,
            Duration::from_secs(120),
            Some(ShaderRun {
                mode,
                argument_buffers: self.arguments,
                cache_only: replay,
            }),
            |cmd| {
                cmd.env("HOME", &dir)
                    .env("CFFIXED_USER_HOME", &dir)
                    .env("TMPDIR", &dir)
                    .env("RUST_LOG_STYLE", "never")
                    .env("PORT_SHADER_TARGET", "macos-27.0")
                    .env(
                        "PORT_VULKAN_SHADER_STORE",
                        if replay { inventory } else { &capture },
                    )
                    .env(
                        "MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y",
                        if flip { "1" } else { "0" },
                    )
                    .env("MTL_DEBUG_LAYER", "1")
                    .env("MTL_SHADER_VALIDATION", "1")
                    .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
                    .env("MTL_SHADER_VALIDATION_ABORT_ON_FAULT", "1")
                    .env("MVK_CONFIG_LOG_LEVEL", "3")
                    .env("MVK_CONFIG_PERFORMANCE_TRACKING", "1")
                    .env("MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE", "2");
                if mode == "off" {
                    cmd.env_remove("PORT_VULKAN_SHADER_MODE")
                        .env_remove("PORT_VULKAN_SHADER_STORE");
                } else if replay {
                    let missing = dir.join("no-tools");
                    cmd.env("PATH", &missing)
                        .env("DEVELOPER_DIR", &missing)
                        .env("METAL_IRCONVERTER_DYLIB", &missing)
                        .env("PORT_SHADERD", &missing);
                }
            },
        );
        fs::write(dir.join("combined.log"), &log).unwrap();
        assert!(
            log.contains(&format!(
                "Loaded Vulkan/MoltenVK backend from {} ",
                self.driver.display()
            )),
            "wrong driver, see {}",
            dir.display()
        );
        (code, log)
    }

    fn live(&self, label: &str, mode: &str) -> Vec<u8> {
        let dir = self.dir.join(label);
        let (code, log) = self.launch(label, mode, true, &self.dir.join("store"));
        assert_eq!(code, Some(0), "see {}", dir.display());
        validate_log(&log);
        let dumps = dir.join("driver");
        if matches!(mode, "off" | "spirv-required") {
            assert_eq!(store::counters(label, &log), [10, 11, 0, 8]);
            let dumped = driver_hashes(&dumps);
            if mode == "off" {
                assert!(!log.contains("PORT_VK_SHADER submitted"));
                assert_eq!(dumped, original_hashes());
            } else {
                check_submitted(&log, "spirv");
                assert_eq!(&dumped, self.optimized);
                eprintln!(
                    "{} of {} driver inputs changed",
                    dumped.difference(&original_hashes()).count(),
                    dumped.len()
                );
            }
        } else {
            store::check_direct_dumps(&dumps);
            assert_eq!(store::counters(label, &log), [0, 11, 0, 8]);
            check_submitted(&log, "msl");
        }
        readbacks(&dir.join(READBACK), &log)
    }

    fn replay(&self, label: &str, store: &Store, sealed: bool) -> Vec<u8> {
        let dir = self.dir.join(label);
        let (code, log) = self.launch(label, "cache-only", true, &self.dir.join("store"));
        assert_eq!(code, Some(0), "see {}", dir.display());
        store::check_direct_dumps(&dir.join("driver"));
        check_playback(store, &log, sealed);
        readbacks(&dir.join(READBACK), &log)
    }

    fn reject(&self, label: &str, root: &Path, flip: bool, reason: &str) {
        let dir = self.dir.join(label);
        let (code, log) = self.launch(label, "cache-only", flip, root);
        assert_eq!(code, Some(1), "see {}", dir.display());
        assert!(
            log.contains(reason)
                && log.contains("PORT_VK_SHADER rejected index=0")
                && !log.contains("PORT_VK_SHADER submitted")
                && !log.contains("PORT_VK_SHADER passthrough")
                && !log.contains("PORT_VK_STORE linked")
                && !log.contains("LIFE_PRESENT"),
            "see {}",
            dir.display()
        );
        store::check_direct_dumps(&dir.join("driver"));
        assert!(!dir.join(READBACK).exists());
        eprintln!("rejected {label} before submission ({reason})");
    }
}

#[test]
#[ignore = "requires paired MoltenVK, pinned Vulkan-Samples, spirv-val, Zig, Xcode Metal and an Apple GPU"]
fn compute_to_present_discrete() {
    compute_to_present(false);
}

#[test]
#[ignore = "requires paired MoltenVK, pinned Vulkan-Samples, spirv-val, Zig, Xcode Metal and tier-2 argument buffers"]
fn compute_to_present_arguments() {
    compute_to_present(true);
}

fn compute_to_present(arguments: bool) {
    let (zig, driver) = require_e2e_prerequisites("timeline").expect("set PORT_TEST_MOLTENVK=1");
    let sealed = required("PORT_TEST_VULKAN_REPLAY_DYLIB");
    let symbols = Command::new("nm").arg("-gU").arg(&sealed).output().unwrap();
    assert!(
        symbols.status.success()
            && String::from_utf8_lossy(&symbols.stdout).contains("_portSealedUtilitiesMVK1")
    );
    let layout = if arguments { "arguments" } else { "discrete" };
    let work = store::Work::with_driver(&format!("vk-timeline-{layout}"), zig.clone(), driver);
    assert_eq!(work.startup(false), (1, 0));
    assert_eq!(work.startup(true), (0, 1));
    let shaders = inputs();
    let optimized = optimized_hashes(&shaders);
    assert_ne!(optimized, original_hashes());
    let exe = compile_guest(&zig, &work.dir, Guest::Timeline(&shaders));
    let dir = &work.dir;
    let run = Run {
        exe: &exe,
        driver: work.driver(false),
        dir,
        arguments,
        optimized: &optimized,
    };
    let reference = run.live("reference", "off");
    let compare = |actual: Vec<u8>| assert!(actual == reference, "differs from passthrough");
    compare(run.live("optimized", "spirv-required"));
    compare(run.live("direct", "direct-msl-required"));
    compare(run.live("record", "capture"));
    let source = dir.join("capture");
    let capture = Capture::open(&source).unwrap();
    assert!(capture.unlinked().is_empty());
    assert_eq!((capture.requests().len(), capture.batches().len()), (8, 4));
    assert!(capture
        .requests()
        .values()
        .all(|r| r.driver.metadata_version == 1
            && r.driver.argument_buffers == arguments
            && r.driver.flip_y));
    let hashes: BTreeSet<_> = capture
        .requests()
        .values()
        .flat_map(|r| r.stages.iter().map(|s| s.words.clone()))
        .collect();
    assert_eq!(original_hashes(), hashes);
    let inventory = dir.join("store");
    let store = vulkan_store::rebuild(&capture, &inventory, MetalTarget::macos(27, 0)).unwrap();
    store.verify_rebuild(&capture).unwrap();
    eprintln!(
        "verified store {}, argument_buffers={arguments}",
        store.id()
    );
    compare(run.replay("ordinary", &store, false));
    let offline = Run {
        driver: &sealed,
        ..run
    };
    compare(offline.replay("play", &store, true));

    // Both options participate in the exact request key, including the
    // first compute batch. Reject before submitting a different group.
    offline.reject(
        "wrong-orientation",
        &inventory,
        false,
        "missing Vulkan group",
    );
    Run {
        arguments: !arguments,
        ..offline
    }
    .reject("wrong-layout", &inventory, true, "missing Vulkan group");
    let library = &store.inventory().groups.values().next().unwrap().stages[0].metallib_sha256;
    for label in ["damaged", "missing"] {
        let other = dir.join(format!("{label}-store"));
        fs::create_dir(&other).unwrap();
        for entry in fs::read_dir(&inventory).unwrap() {
            let entry = entry.unwrap();
            let dst = other.join(entry.file_name());
            if dst == other.join(format!("{library}.metallib")) {
                if label == "damaged" {
                    let mut bytes = fs::read(entry.path()).unwrap();
                    *bytes.last_mut().unwrap() ^= 1;
                    fs::write(dst, bytes).unwrap();
                }
            } else {
                fs::copy(entry.path(), dst).unwrap();
            }
        }
        offline.reject(
            label,
            &other,
            true,
            if label == "damaged" {
                "checksum mismatch"
            } else {
                "No such file"
            },
        );
    }
    // A fresh process with the original driver and default passthrough
    // must still produce the same bytes after all negative controls.
    compare(run.live("rollback", "off"));
}
