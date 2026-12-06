//! Explicit hardware tests. These fail if prerequisites are missing.
//! Run them serially. See docs/VULKAN_STORE.md for both driver contracts.

use super::*;
use dxil_metal::{
    spirv_metal::MetalTarget,
    vulkan_shader::DirectStage,
    vulkan_store::{rebuild, Capture, Store},
};
use std::fs;

#[path = "volume.rs"]
mod volume;

const CONVERT: &str = "Convert SPIR-V to MSL source code";
const COMPILE: &str = "Compile MSL into a MTLLibrary";
const LOAD: &str = "Load pre-compiled MSL into a MTLLibrary";
const LINK: &str = "Compile MTLFunctions into a pipeline";
const IMPORT: &str = "Read MSL from pipeline cache";

fn count(log: &str, description: &str) -> usize {
    let mut rows = log
        .lines()
        .filter(|s| s.contains(description) && s.contains("count: "));
    let n = rows
        .next()
        .and_then(|s| s.rsplit_once("count: "))
        .and_then(|(_, n)| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("missing {description} counter\n{log}"));
    assert!(rows.next().is_none(), "expected one device summary\n{log}");
    n
}

pub(super) fn imports(log: &str) -> usize {
    count(log, IMPORT)
}

pub(super) fn counters(label: &str, log: &str) -> [usize; 4] {
    let counts = [CONVERT, COMPILE, LOAD, LINK].map(|description| count(log, description));
    let [converted, compiled, loaded, pipelines] = counts;
    eprintln!("{label} SPIR-V conversions={converted} source compiles={compiled} binary loads={loaded} device pipelines={pipelines}");
    counts
}

// MVKPipeline.mm writes a two-line graphics pipeline hash list even for
// direct libraries. Only MVKShaderModule::convert writes shader dumps.
// Recognize the exact former format and reject *all* other driver files.
pub(super) fn check_direct_dumps(dir: &Path) {
    if !dir.exists() {
        return;
    }
    for file in fs::read_dir(dir).unwrap() {
        let file = file.unwrap();
        let text = fs::read_to_string(file.path()).expect("unexpected driver dump");
        let mut lines = text.lines();
        let mut key = |prefix| {
            let hex = lines.next().unwrap().strip_prefix(prefix).unwrap();
            assert_eq!(hex.len(), 16);
            u64::from_str_radix(hex, 16).unwrap()
        };
        let hash = key(" VS: ").wrapping_mul(33) ^ key(" FS: ");
        assert!(lines.next().is_none());
        assert_eq!(
            file.file_name().to_str().unwrap(),
            format!("pipeline-{hash:016x}.txt")
        );
    }
}

pub(super) struct Work {
    pub(super) dir: PathBuf,
    _temp: Option<TempDirGuard>,
    zig: PathBuf,
    driver: PathBuf,
    sealed: Option<PathBuf>,
}

impl Work {
    fn new(label: &str) -> Self {
        let (zig, driver) = require_e2e_prerequisites(label).expect("need Zig and MoltenVK");
        Self::with_driver(label, zig, driver)
    }

    pub(super) fn with_driver(label: &str, zig: PathBuf, driver: PathBuf) -> Self {
        let (dir, temp) = if let Some(base) = std::env::var_os("PORT_TEST_VULKAN_STORE_OUT") {
            let root = std::path::absolute(base).unwrap();
            fs::create_dir_all(&root).unwrap();
            let dir = root.join(format!("{label}-{}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            (dir, None)
        } else {
            let tmp = TempDirGuard::new(label);
            (tmp.path().to_owned(), Some(tmp))
        };
        eprintln!("Vulkan store test directory {}", dir.display());
        let work = Self {
            dir,
            _temp: temp,
            zig,
            driver,
            sealed: std::env::var_os("PORT_TEST_VULKAN_REPLAY_DYLIB").map(PathBuf::from),
        };
        // Stock 1.4.0 compiles an internal command library at device startup.
        // Measure that baseline directly, separately from guest stage work.
        let exe = work.compute("startup-guest", "#define STORE_DEVICE_ONLY\n");
        let log = work.run_raw("startup", &exe, "off", &work.dir.join("unused"), &[]);
        assert!(log.contains("STORE_DEVICE_ONLY_FINISHED"), "{log}");
        let [converted, _, _, pipelines] = counters("device only", &log);
        assert_eq!((converted, pipelines), (0, 0));
        if work.sealed.is_some() {
            let log = work.run_raw(
                "sealed-startup",
                &exe,
                "cache-only",
                &work.dir.join("unused"),
                &[],
            );
            assert!(log.contains("STORE_DEVICE_ONLY_FINISHED"), "{log}");
            let [converted, compiled, _, pipelines] = counters("sealed device only", &log);
            assert_eq!((converted, compiled, pipelines), (0, 0, 0));
        }
        work
    }

    pub(super) fn driver(&self, replay: bool) -> &Path {
        if replay {
            self.sealed.as_ref().unwrap_or(&self.driver)
        } else {
            &self.driver
        }
    }

    pub(super) fn startup(&self, replay: bool) -> (usize, usize) {
        let control = if replay && self.sealed.is_some() {
            "sealed-startup"
        } else {
            "startup"
        };
        let startup = fs::read_to_string(self.dir.join(control).join("combined.log")).unwrap();
        (count(&startup, COMPILE), count(&startup, LOAD))
    }

    fn guest(&self, label: &str, guest: Guest<'_>, extra: &str) -> PathBuf {
        self.with_compute(label, guest, fixture::COMPUTE, extra)
    }

    fn with_compute(&self, label: &str, guest: Guest<'_>, compute: &[u32], extra: &str) -> PathBuf {
        let dir = self.dir.join(label);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("store_compute.h"), include_str!("store_compute.h")).unwrap();
        fs::write(dir.join("store_probe.h"), include_str!("store_probe.h")).unwrap();
        compile_guest_with_header(
            &self.zig,
            &dir,
            guest,
            compute,
            &format!("#define STORE_TRACE\n{extra}"),
        )
    }

    fn compute(&self, name: &str, extra: &str) -> PathBuf {
        self.guest(
            name,
            Guest::Standard,
            &format!("#define STORE_COMPUTE_ONLY\n{extra}"),
        )
    }

    fn run_raw(
        &self,
        label: &str,
        exe: &Path,
        mode: &str,
        root: &Path,
        extra: &[(&str, &str)],
    ) -> String {
        let dir = self.dir.join(label);
        fs::create_dir(&dir).unwrap();
        let replay = mode == "cache-only";
        let driver = self.driver(replay);
        let (code, log, _) = run_configured(
            exe,
            driver,
            &dir,
            true,
            Duration::from_secs(120),
            Some(ShaderRun {
                mode,
                argument_buffers: false,
                cache_only: replay,
            }),
            |cmd| {
                cmd.env("HOME", &dir)
                    .env("RUST_LOG_STYLE", "never")
                    .env("PORT_VULKAN_SHADER_STORE", root)
                    .env_remove("PORT_SHADER_TARGET")
                    .env("MTL_DEBUG_LAYER", "1")
                    .env("MTL_SHADER_VALIDATION", "1")
                    .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
                    .env("MVK_CONFIG_LOG_LEVEL", "3")
                    .env("MVK_CONFIG_PERFORMANCE_TRACKING", "1")
                    .env("MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE", "2");
                if replay {
                    let empty = dir.join("empty");
                    fs::create_dir(&empty).unwrap();
                    cmd.env("PATH", &empty)
                        .env("PORT_SHADER_CACHE", "0")
                        .env("PORT_SHADER_CACHE_FALLBACK", "0")
                        .env("PORT_SHADERD", empty.join("no-helper"))
                        .env("METAL_IRCONVERTER_DYLIB", empty.join("no-converter"));
                }
                for &(name, value) in extra {
                    cmd.env(name, value);
                }
            },
        );
        fs::write(dir.join("combined.log"), &log).unwrap();
        assert_eq!(code, Some(0), "{label} exit\n{log}");
        assert!(
            log.contains(&format!(
                "Loaded Vulkan/MoltenVK backend from {} ",
                driver.display()
            )) && log.contains("MoltenVK version 1.4.0,"),
            "{label} unexpected driver\n{log}"
        );
        assert!(
            log.contains("Metal API Validation Enabled")
                && log.contains("Metal GPU Validation Enabled"),
            "{label} no Metal validation\n{log}"
        );
        for bad in [
            "FAIL:",
            "UNIMPLEMENTED",
            "Execution of the command buffer was aborted",
            "GPU Address Fault",
            "Shader Validation Error",
            "GPU Validation Error",
            "failed assertion",
            "MTLDebugCommandBufferErrorDomain",
        ] {
            assert!(!log.contains(bad), "{label} {bad}\n{log}");
        }
        log
    }

    fn run(
        &self,
        label: &str,
        exe: &Path,
        mode: &str,
        root: &Path,
        extra: &[(&str, &str)],
    ) -> String {
        let log = self.run_raw(label, exe, mode, root, extra);
        let dir = self.dir.join(label);
        let [converted, compiled, loaded, pipelines] = counters(label, &log);
        if mode == "off" {
            assert!(converted > 0 && compiled > 0);
            for ext in ["spv", "metal"] {
                assert!(fs::read_dir(dir.join("driver")).unwrap().any(|f| f
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|s| s == ext)));
            }
        } else {
            assert_eq!(converted, 0, "{log}");
            check_direct_dumps(&dir.join("driver"));
            assert!(!log.contains("PORT_VK_SHADER passthrough"), "{log}");
            let (internal_sources, internal_loads) = self.startup(mode == "cache-only");
            if mode == "cache-only" {
                assert_eq!(compiled, internal_sources, "{log}");
                assert_eq!(imports(&log), 0, "{log}");
                assert!(!log.contains("PORT_VK_STORE captured group="), "{log}");
                assert!(!log.contains("backend=msl"), "{log}");
                if log.contains("PORT_VK_STORE linked inventory=") {
                    assert!(loaded > internal_loads && pipelines > 0);
                    assert!(log.contains("backend=metallib"), "{log}");
                }
            } else {
                assert!(compiled > internal_sources && pipelines > 0);
                assert_eq!(loaded, internal_loads);
                assert!(log.contains("backend=msl"), "{log}");
            }
        }
        log
    }

    // Repeat playback with immediate driver logging to establish the order
    // of the events independently of the separate lifetime counter control.
    fn trace(&self, exe: &Path, store: &Store) {
        let log = self.run_raw(
            "trace",
            exe,
            "cache-only",
            &self.dir.join("mac"),
            &[("MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE", "1")],
        );
        let (_, guest) = log
            .split_once("STORE_BEFORE_SHADERS")
            .expect("guest boundary");
        if self.sealed.is_some() {
            assert!(!log.contains(COMPILE), "{log}");
        }
        assert!(
            !guest.contains(CONVERT) && !guest.contains(COMPILE),
            "{log}"
        );
        assert!(guest.contains(LOAD) && guest.contains(LINK), "{log}");
        assert_compute(guest);
        store.verify_links(guest.as_bytes()).unwrap();
    }
}

fn load_capture(root: &Path, groups: usize) -> Capture {
    let capture = Capture::open(root).unwrap();
    assert_eq!(capture.requests().len(), groups);
    assert!(capture.unlinked().is_empty());
    if let Some(val) = std::env::var_os("PORT_TEST_SPIRV_VAL") {
        for file in fs::read_dir(root).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_some_and(|s| s == "spv") {
                assert!(Command::new(&val)
                    .args(["--target-env", "vulkan1.1"])
                    .arg(file)
                    .status()
                    .unwrap()
                    .success());
            }
        }
    }
    capture
}

fn rejected(log: &str) {
    assert_eq!(count(log, LINK), 0, "{log}");
    assert!(log.contains("COMPUTE_REJECTED_BOTH_NULL"), "{log}");
    assert!(!log.contains("COMPUTE_READBACK"), "{log}");
    assert!(!log.contains("PORT_VK_STORE linked inventory="), "{log}");
}

// The compiled envelope carries no local size. Reuse the exact library
// that the normal bridge submits with a 4x2x1 size, this time on its own.
fn workgroup_probe(work: &Work, capture: &Capture, store: &Store) {
    let mut matching = capture
        .requests()
        .iter()
        .filter(|(_, r)| r.sets[0].len() == 2 && r.stages[0].specialization.is_empty());
    let (key, _) = matching.next().unwrap();
    assert!(matching.next().is_none());
    let stages = store.load(&capture.request(key).unwrap()).unwrap();
    let mut header = String::from("#define STORE_PROBE_WORKGROUP\n");
    emit_stage(&mut header, "STORE_RAW", &stages[0]);
    let exe = work.compute("header-guest", &header);
    let log = work.run("header", &exe, "off", &work.dir.join("unused"), &[]);
    assert_compute(&log);
    assert_eq!(count(&log, LOAD), 1, "{log}");
    assert!(log.contains("STORE_HEADER_ONLY_REJECTED"), "{log}");
    assert_eq!(log.matches("[mvk-error]").count(), 1, "{log}");
    assert!(log.contains("VK_ERROR_INITIALIZATION_FAILED"), "{log}");
    assert!(
        log.contains("max total threads per threadgroup (8)"),
        "{log}"
    );
    assert!(
        log.contains("max total threads per threadgroup (1)"),
        "{log}"
    );
}

// Obtain the genuine source-bearing driver cache from the passthrough
// control. Import it without a single guest pipeline to establish that this
// exact input can compile source on stock MoltenVK.
fn import_probe(work: &Work, capture: &Capture, store: &Store) -> PathBuf {
    let reference = fs::read_to_string(work.dir.join("reference/combined.log")).unwrap();
    let hex = reference
        .lines()
        .find_map(|line| line.strip_prefix("STORE_CACHE_DATA "))
        .unwrap();
    assert!(hex.is_ascii() && hex.len().is_multiple_of(2));
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap().to_string())
        .collect::<Vec<_>>()
        .join(",");
    let mut header = format!("static const uint8_t STORE_CACHE_BYTES[] = {{{bytes}}};\n");
    let allowed = work.compute(
        "allow-import-guest",
        &format!("#define STORE_DEVICE_ONLY\n#define STORE_ACCEPT_IMPORT\n{header}"),
    );
    let log = work.run_raw(
        "allow-import",
        &allowed,
        "off",
        &work.dir.join("unused"),
        &[],
    );
    assert!(log.contains("STORE_CACHE_IMPORTED"), "{log}");
    let [converted, compiled, _, pipelines] = counters("import only", &log);
    let startup = fs::read_to_string(work.dir.join("startup/combined.log")).unwrap();
    assert!(compiled > count(&startup, COMPILE), "{log}");
    assert!(imports(&log) > 0, "{log}");
    assert_eq!((converted, pipelines), (0, 0));

    let key = capture.requests().keys().next().unwrap();
    let stages = store.load(&capture.request(key).unwrap()).unwrap();
    emit_stage(&mut header, "STORE_BINARY", &stages[0]);
    work.compute(
        "reject-import-guest",
        &format!("#define STORE_REJECT_IMPORT\n{header}"),
    )
}

#[test]
#[ignore = "requires the metadata v1 driver, an Apple GPU, Zig and the Metal SDK"]
fn metadata_volume() {
    let work = Work::new("vk-store-volume");
    let exe = work.with_compute(
        "guest",
        Guest::Standard,
        volume::VOLUME,
        "#define STORE_COMPUTE_ONLY\n#define STORE_VOLUME\n",
    );
    let input = work.dir.join("capture");
    let output = work.dir.join("mac");
    for (label, mode) in [("reference", "off"), ("live", "capture")] {
        let log = work.run(label, &exe, mode, &input, &[]);
        assert_compute(&log);
        assert!(!log.contains("[mvk-error]"), "{log}");
    }
    let capture = load_capture(&input, 4);
    let store = rebuild(&capture, &output, MetalTarget::macos(26, 0)).unwrap();
    assert!(store
        .inventory()
        .groups
        .values()
        .all(|g| g.stages[0].info.workgroup == Some([2, 2, 2])
            && g.stages[0].info.sizes_buffer.is_some()));
    let log = work.run("play", &exe, "cache-only", &output, &[]);
    assert_compute(&log);
    assert!(!log.contains("[mvk-error]"), "{log}");
    store.verify_links(log.as_bytes()).unwrap();
    work.trace(&exe, &store);
}

#[test]
#[ignore = "requires direct stock MoltenVK 1.4.0, an Apple GPU, Zig and the Metal SDK"]
fn stock_compute() {
    let work = Work::new("vk-store-stock");
    let exe = work.compute("guest", "");
    let reference = work.compute("export-guest", "#define STORE_EXPORT_CACHE\n");
    let input = work.dir.join("capture");
    let output = work.dir.join("mac");
    for (label, mode, guest) in [("reference", "off", &reference), ("live", "capture", &exe)] {
        let log = work.run(label, guest, mode, &input, &[]);
        assert_compute(&log);
        assert!(log.contains("STORE_COMPUTE_FINISHED"));
        assert!(!log.contains("[mvk-error]"), "{log}");
    }
    let capture = load_capture(&input, 4);
    assert_eq!(capture.batches().len(), 2);
    assert!(capture
        .requests()
        .values()
        .all(|r| r.driver.metadata_version == 0));
    let store = rebuild(&capture, &output, MetalTarget::macos(26, 0)).unwrap();
    assert!(store
        .inventory()
        .groups
        .values()
        .all(|g| g.stages[0].info.workgroup == Some([4, 2, 1])));
    workgroup_probe(&work, &capture, &store);
    let replay = import_probe(&work, &capture, &store);
    let log = work.run("play", &replay, "cache-only", &output, &[]);
    assert_compute(&log);
    assert!(log.contains("STORE_IMPORTS_REJECTED"), "{log}");
    assert_eq!(
        log.matches("cache-only rejected shader module").count(),
        6,
        "{log}"
    );
    assert!(
        log.contains("cache-only rejected pipeline cache initial data"),
        "{log}"
    );
    assert!(!log.contains("[mvk-error]"), "{log}");
    store.verify_links(log.as_bytes()).unwrap();
    work.trace(&replay, &store);

    let partial = work.compute("partial-guest", "#define STORE_PARTIAL_CAPTURE\n");
    let incomplete = work.dir.join("incomplete");
    let log = work.run_raw("partial", &partial, "capture", &incomplete, &[]);
    rejected(&log);
    assert!(log.contains("rejected index=1"), "{log}");
    let pending = Capture::open(&incomplete).unwrap();
    assert_eq!(pending.unlinked().len(), 1);
    assert!(pending.batches().is_empty());
    let dst = work.dir.join("partial-output");
    assert!(rebuild(&pending, &dst, MetalTarget::macos(26, 0)).is_err());
    assert!(!dst.exists());

    // The first member of the specialization control is a hit. A miss at
    // index one must still reject both and must never earn a link receipt.
    for (name, flag) in [
        ("source", "STORE_CHANGED_SOURCE"),
        ("layout", "STORE_CHANGED_LAYOUT"),
        ("second", "STORE_CHANGED_SECOND"),
    ] {
        let other = work.compute(&format!("{name}-guest"), &format!("#define {flag}\n"));
        let log = work.run(name, &other, "cache-only", &output, &[]);
        rejected(&log);
        assert!(log.contains("missing Vulkan group"), "{log}");
        if name == "second" {
            assert!(log.contains("rejected index=1"), "{log}");
            assert_eq!(count(&log, LOAD), 1, "{log}");
        }
    }
    for (name, env) in [
        ("wrong-target", ("PORT_SHADER_TARGET", "macos-27.0")),
        (
            "wrong-flip",
            (
                "MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y",
                if capture.requests().values().next().unwrap().driver.flip_y {
                    "0"
                } else {
                    "1"
                },
            ),
        ),
        (
            "wrong-config",
            ("MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS", "1"),
        ),
    ] {
        rejected(&work.run(name, &exe, "cache-only", &output, &[env]));
    }
    let mobile = work.dir.join("ios");
    rebuild(&capture, &mobile, MetalTarget::ios(26, 0)).unwrap();
    let log = work.run("wrong-platform", &exe, "cache-only", &mobile, &[]);
    rejected(&log);
    assert!(log.contains("cannot run on MacOS"), "{log}");
    rejected(&work.run("absent", &exe, "cache-only", &work.dir.join("missing"), &[]));
    let artifact = &store.inventory().groups.values().next().unwrap().stages[0];
    let file = output.join(format!("{}.metallib", artifact.metallib_sha256));
    let original = fs::read(&file).unwrap();
    let mut damaged = original.clone();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&file, damaged).unwrap();
    let log = work.run("damaged", &exe, "cache-only", &output, &[]);
    fs::write(&file, original).unwrap();
    rejected(&log);
    assert!(log.contains("checksum mismatch"), "{log}");
    Store::open(&output)
        .unwrap()
        .verify_capture(&capture)
        .unwrap();
}

fn frames(log: &str) -> Vec<String> {
    let frames: Vec<_> = log
        .lines()
        .filter(|s| s.starts_with("FRAME_HASH "))
        .map(str::to_owned)
        .collect();
    assert_eq!(frames.len(), 2, "{log}");
    eprintln!("{frames:?}");
    frames
}

fn graphics(work: &Work, exe: &Path, external: bool) -> (Capture, Store, Vec<String>) {
    let input = work.dir.join("capture");
    let output = work.dir.join("mac");
    let reference = work.run("reference", exe, "off", &input, &[]);
    let captured = work.run("live", exe, "capture", &input, &[]);
    let capture = load_capture(&input, 6);
    assert!(capture
        .requests()
        .values()
        .all(|r| r.driver.metadata_version == 1));
    let store = rebuild(&capture, &output, MetalTarget::macos(26, 0)).unwrap();
    let replay = work.run("play", exe, "cache-only", &output, &[]);
    let hashes = frames(&reference);
    for log in [&reference, &captured, &replay] {
        assert_vulkan_e2e_markers("store", Some(0), log);
        assert_compute(log);
        assert!(!log.contains("[mvk-error]"), "{log}");
        assert_eq!(frames(log), hashes);
        if external {
            assert!(
                log.contains("PARTICLE_READBACK records=16 bytes=768"),
                "{log}"
            );
        }
    }
    for log in [&captured, &replay] {
        assert!(log.contains("GRAPHICS_REJECTED_BOTH_NULL"), "{log}");
        assert!(log.contains("DISABLE_OPTIMIZATION_REJECTED"), "{log}");
    }
    assert!(store.verify_links(captured.as_bytes()).is_err());
    store.verify_links(replay.as_bytes()).unwrap();
    work.trace(exe, &store);
    (capture, store, hashes)
}

fn emit_stage(header: &mut String, name: &str, stage: &DirectStage) {
    use std::fmt::Write;
    assert_eq!(stage.words[0], 0x1998_1215);
    writeln!(
        header,
        "#define {name}_BYTES {}",
        stage.code_size().unwrap()
    )
    .unwrap();
    writeln!(header, "#define {name}_ENTRY {:?}", stage.info.metal_entry).unwrap();
    write!(header, "static const uint32_t {name}_WORDS[] = {{").unwrap();
    for word in &stage.words {
        write!(header, "{word}u,").unwrap();
    }
    writeln!(header, "}};").unwrap();
}

#[test]
#[ignore = "requires the metadata v1 driver, stock 1.4.0, an Apple GPU, Zig and the Metal SDK"]
fn metadata_graphics() {
    let mut work = Work::new("vk-store-graphics");
    let exe = work.guest("guest", Guest::Standard, "");
    let (capture, store, reference) = graphics(&work, &exe, false);

    // Feed those same compiled modules directly to the stock driver, bypassing
    // the bridge's deliberate rejection of unsupported direct vertex metadata.
    let mut header = String::from("#define STORE_PROBE_STOCK\n");
    for (id, group) in &store.inventory().groups {
        if group.request.graphics.is_none() {
            continue;
        }
        let stages = store.load(&capture.request(id).unwrap()).unwrap();
        match group.request.stages[1].specialization.as_slice() {
            [(3, 4)] => {
                emit_stage(&mut header, "STORE_VERTEX", &stages[0]);
                emit_stage(&mut header, "STORE_FRAGMENT_A", &stages[1]);
            }
            [(3, 1)] => emit_stage(&mut header, "STORE_FRAGMENT_B", &stages[1]),
            spec => panic!("unexpected authored specialization {spec:?}"),
        }
    }
    let probe = work.guest("probe", Guest::Standard, &header);
    work.driver = std::env::var_os("PORT_TEST_VULKAN_STOCK_DYLIB")
        .expect("stock 1.4.0 dylib")
        .into();
    work.sealed = None;
    let compute = work.compute("wrong-abi-guest", "");
    let log = work.run_raw(
        "wrong-abi",
        &compute,
        "cache-only",
        &work.dir.join("mac"),
        &[],
    );
    rejected(&log);
    assert!(log.contains("missing Vulkan group"), "{log}");
    let log = work.run("stock", &probe, "off", &work.dir.join("unused"), &[]);
    assert!(log.contains("STORE_STOCK_VERTEX_REJECTED"), "{log}");
    assert!(
        log.contains("Failed to get vertex outputs") && log.contains("SPIRV file too small"),
        "{log}"
    );
    assert_eq!(frames(&log), reference);
    assert!(log.contains("VK_E2E_PASS"));
}

#[test]
#[ignore = "requires the metadata v1 driver, pinned Vulkan-Samples shaders, an Apple GPU, Zig and the Metal SDK"]
fn metadata_external() {
    let work = Work::new("vk-store-external");
    let root = PathBuf::from(std::env::var_os("PORT_TEST_VULKAN_SAMPLES").unwrap());
    let sample = |name: &str, hash: u128| {
        let data = fs::read(root.join(name)).unwrap();
        assert_eq!(
            dxil_metal::hash::hash128(&data),
            hash,
            "wrong Vulkan-Samples revision"
        );
        data.chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect::<Vec<_>>()
    };
    let particle = sample(
        "compute_nbody/glsl/particle_integrate.comp.spv",
        0xd0105d3f9c19c6842a387cbbcf4587d5,
    );
    let color = sample(
        "extended_dynamic_state2/glsl/tess.frag.spv",
        0x668d863e9170163a9b6e4a0b80aff841,
    );
    let exe = work.guest(
        "guest",
        Guest::Samples {
            particle: &particle,
            color: &color,
        },
        "",
    );
    let (_, store, _) = graphics(&work, &exe, true);
    assert!(store.inventory().groups.values().any(|g| {
        g.stages[0].info.workgroup == Some([4, 1, 1]) && g.stages[0].info.sizes_buffer.is_some()
    }));
}
