//! Exercise production packaging and the signed launcher with the authored
//! Win64 Vulkan guests. See docs/VULKAN_PACKAGING.md for the private inputs.
//! The opt-in tests keep all apps, original logs and hashes for inspection.

use super::precompiled;
use dxil_metal::{
    spirv_metal::MetalTarget,
    vulkan_bundle::{Package, DRIVER, NOTICES, ROOT, STORE},
    vulkan_store::{Capture, Store, INDEX},
};
use port_factory::{bundle_codesign::sha256_file, bundle_common::extract_plist_string};
use std::{
    collections::BTreeMap,
    env, fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
};

#[test]
fn direct_options_require_explicit_inputs() {
    for (options, error) in [
        ("--moltenvk M", "supply --vulkan-store or --vulkan-capture"),
        ("--vulkan-store S", "requires --moltenvk FILE"),
        ("--vulkan-capture C --moltenvk M", "requires --moltenvk-notices FILE"),
        ("--vulkan-store S --vulkan-store S", "duplicate --vulkan-store"),
        ("--moltenvk --vulkan-store S", "--moltenvk requires a path"),
        ("--vulkan-store S --moltenvk M --moltenvk-notices N --with-moltenvk --precompiled-shaders", "--with-moltenvk searches the host"),
        ("--vulkan-capture C --moltenvk M --moltenvk-notices N --no-shaders", "requires app output and full replay"),
        ("--vulkan-store S --moltenvk M --moltenvk-notices N --pso-manifest P", "add --precompiled-shaders"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_port-factory"))
            .args(["steam-convert", "unused"])
            .args(options.split_whitespace())
            .output().unwrap();
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success() && text.contains(error), "{options}: {text}");
    }
}

fn record(dir: &Path, tag: &str, cmd: &mut Command, error: Option<&str>) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("{tag}: {e}"));
    fs::write(dir.join(format!("{tag}.stdout")), &out.stdout).unwrap();
    fs::write(dir.join(format!("{tag}.stderr")), &out.stderr).unwrap();
    fs::write(dir.join(format!("{tag}.status")), out.status.to_string()).unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    fs::write(dir.join(format!("{tag}.log")), &text).unwrap();
    let ok = match error {
        Some(s) => !out.status.success() && text.contains(s),
        None => out.status.success(),
    };
    assert!(
        ok,
        "{tag}, expected error {error:?}, got {}. See {}/{}.log\n{}",
        out.status,
        dir.display(),
        tag,
        text.lines().rev().take(16).collect::<Vec<_>>().join("\n")
    );
    text
}

fn hashes(dir: &Path, app: &Path, label: &str) -> BTreeMap<PathBuf, [u8; 32]> {
    record(
        dir,
        &format!("signature-{label}"),
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict", "--verbose=2"])
            .arg(app),
        None,
    );
    let mut todo = vec![app.to_owned()];
    let mut files = BTreeMap::new();
    while let Some(folder) = todo.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let file = entry.unwrap().path();
            if file.is_dir() {
                todo.push(file);
            } else {
                files.insert(
                    file.strip_prefix(app).unwrap().to_owned(),
                    sha256_file(&file).unwrap(),
                );
            }
        }
    }
    let sums = files
        .iter()
        .map(|(file, sha)| {
            let hex = sha.iter().map(|b| format!("{b:02x}")).collect::<String>();
            format!("{hex}  {}\n", file.display())
        })
        .collect::<String>();
    fs::write(dir.join(format!("{label}.sha256")), sums).unwrap();
    files
}

fn launcher(app: &Path) -> PathBuf {
    let plist = fs::read_to_string(app.join("Contents/Info.plist")).unwrap();
    app.join("Contents/MacOS")
        .join(extract_plist_string(&plist, "CFBundleExecutable").unwrap())
}

fn env_for_guest(cmd: &mut Command, home: &Path) {
    fs::create_dir_all(home.join("logs")).unwrap();
    cmd.current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("CFFIXED_USER_HOME", home)
        .env("TMPDIR", home)
        .env("PATH", home.join("no-tools"))
        .env("TRANSLATOR_HOME", home.join("drive"))
        .env("PORT_HEADLESS", "1")
        .env("PORT_CHILD_STDIO", "1")
        .env("PORT_CHILD_LOG_STDERR", "1")
        .env("AW2_NO_ACTIVATE", "1")
        .env("PORT_LOG_DIR", home.join("logs"))
        .env("PORT_PREWARM_SHADER_THREADS", "1")
        .env("RUST_LOG", "warn,vulkan=info")
        .env("MTL_DEBUG_LAYER", "1")
        .env("MTL_SHADER_VALIDATION", "1")
        .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
        .env("MVK_CONFIG_LOG_LEVEL", "3")
        .env("MVK_CONFIG_PERFORMANCE_TRACKING", "1")
        .env("MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE", "2");
}

// No device archives, developer binaries, loose driver, private capture,
// network or writable bundle. System frameworks and Metal services remain
// available for actual device pipeline creation and validation.
fn isolated(dir: &Path, app: &Path, home: &str, binary: &Path) -> Command {
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    env_for_guest(&mut cmd, &dir.join(home));
    for (k, file) in [
        ("APP", app.to_owned()),
        ("INPUT", dir.join("private")),
        (
            "TOOLS",
            PathBuf::from(env::var_os("PORT_RUNNER").unwrap())
                .canonicalize()
                .unwrap()
                .parent()
                .unwrap()
                .to_owned(),
        ),
    ] {
        cmd.arg("-D").arg(format!("{k}={}", file.display()));
    }
    cmd.arg("-p").arg(r#"(version 1)
        (allow default)
        (deny network*)
        (deny file-read* (require-all
            (regex #"/(libMoltenVK|driver)\.dylib$")
            (require-not (subpath (param "APP")))))
        (deny file-write* (subpath (param "APP")))
        (deny file-read* (subpath (param "INPUT")) (subpath (param "TOOLS"))
            (subpath "/opt/homebrew") (subpath "/usr/local")
            (regex #"/(libmetalirconverter|libdxilconv)[^/]*\.dylib$"))
        (deny process-exec
            (regex #"/(xcrun|xcodebuild|metal|metal-tt|metallib|metal-ar|metal-shaderconverter|dxil-metald|dxil-metal|vulkan-store|dxc|spirv-[^/]+|glslangValidator|glslc)$"))
    "#).arg(binary)
        // These must never redirect or re-enable translation.
        .env("PORT_GAME_DIR", dir.join("wrong-game"))
        .env("PORT_VULKAN_SHADER_MODE", "capture")
        .env("PORT_VULKAN_SHADER_STORE", dir.join("wrong-store"))
        .env("PORT_VULKAN_DYLIB", dir.join("missing.dylib"))
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env("MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS", "1")
        .env("METAL_IRCONVERTER_DYLIB", dir.join("missing-msc"))
        .env("PORT_SHADERD", dir.join("missing-helper"))
        .env("PORT_SHADER_CACHE_FALLBACK", dir.join("wrong-cache"))
        .env("PORT_PSO_MANIFEST_FALLBACK", dir.join("wrong-recipes"));
    cmd
}

fn count(log: &str, event: &str) -> usize {
    // Require a measured driver total, including for zero. A missing message
    // cannot establish that a conversion never ran.
    let mut rows = log
        .lines()
        .filter(|s| s.contains(event) && s.contains("count: "));
    let row = rows
        .next()
        .unwrap_or_else(|| panic!("no MoltenVK statistic for {event}"));
    assert!(
        rows.next().is_none(),
        "expected one device summary for {event}"
    );
    row.rsplit_once("count: ")
        .unwrap()
        .1
        .trim()
        .parse()
        .unwrap()
}

fn readbacks(log: &str, graphics: bool, gpu_validation: bool) {
    for marker in [
        "STATIC_IMPORT_OK",
        "DYNAMIC_LOAD_OK",
        "STORE_BEFORE_SHADERS",
        "Metal API Validation Enabled",
    ] {
        assert!(log.contains(marker), "missing {marker}");
    }
    if gpu_validation {
        assert!(log.contains("Metal GPU Validation Enabled"));
    }
    for layout in 0..2 {
        for spec in 0..2 {
            assert!(log.contains(&format!(
                "COMPUTE_READBACK layout={layout} spec={spec} words=192"
            )));
        }
    }
    if graphics {
        for marker in [
            "PIXEL_READBACK pre_resize_corner",
            "PIXEL_READBACK pre_resize_center",
            "PRE_RESIZE_READBACK_OK",
            "PIXEL_READBACK post_resize_corner",
            "PIXEL_READBACK post_resize_center",
            "POST_RESIZE_READBACK_OK",
            "VK_E2E_PASS",
        ] {
            assert!(log.contains(marker), "{marker}");
        }
    } else {
        assert!(log.contains("STORE_COMPUTE_FINISHED"));
    }
    for error in [
        "FAIL:",
        "[mvk-error]",
        "failed assertion",
        "GPU Address Fault",
        "Shader Validation Error",
        "IOGPUCommandBufferError",
        "Execution of the command buffer was aborted",
    ] {
        assert!(!log.contains(error), "unexpected {error}");
    }
}

fn direct_readbacks(log: &str, graphics: bool, gpu_validation: bool) {
    readbacks(log, graphics, gpu_validation);
    assert!(log.contains("DISABLE_OPTIMIZATION_REJECTED"));
    assert!(!log.contains("DISABLE_OPTIMIZATION_FORWARDED"));
    if graphics {
        assert!(log.contains("GRAPHICS_REJECTED_BOTH_NULL"));
    }
}

fn frame_hashes(log: &str) -> [u64; 2] {
    ["pre", "post"].map(|label| {
        let prefix = format!("FRAME_HASH {label} ");
        let hex = log
            .lines()
            .find_map(|line| line.trim().strip_prefix(&prefix))
            .unwrap();
        u64::from_str_radix(hex, 16).unwrap()
    })
}

const CONVERT: &str = "Convert SPIR-V to MSL source code";
const SOURCE: &str = "Compile MSL into a MTLLibrary";
const LOAD: &str = "Load pre-compiled MSL into a MTLLibrary";
const LINK: &str = "Compile MTLFunctions into a pipeline";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Driver {
    Stock,
    Metadata,
    Offline,
    OfflineArguments,
}

impl Driver {
    fn offline(self) -> bool {
        matches!(self, Self::Offline | Self::OfflineArguments)
    }

    fn arguments(self) -> bool {
        self == Self::OfflineArguments
    }
}

fn check_app(
    dir: &Path,
    app: &Path,
    capture: &Capture,
    source_log: &str,
    driver: Driver,
    combined: bool,
) {
    let graphics = driver != Driver::Stock;
    let offline = driver.offline();
    let name = if combined { "combined" } else { "vulkan" };
    let evidence = dir.join(name);
    fs::create_dir(&evidence).unwrap();
    let before = hashes(&evidence, app, "before");
    let contents = app.join("Contents");
    let package = Package::verify(&contents, Path::new("guest.exe")).unwrap();
    assert_eq!(package.has_direct3d, combined);
    assert_eq!(package.abi.metadata_version != 0, graphics);
    assert_eq!(package.abi.argument_buffers, driver.arguments());
    package.store.verify_capture(capture).unwrap();
    // Reproduce offline on this same builder. No compilation in any verifier
    // or player run below.
    package.store.verify_rebuild(capture).unwrap();
    assert_eq!(
        fs::read(contents.join(ROOT).join(NOTICES)).unwrap(),
        fs::read(dir.join("private/notices.txt")).unwrap()
    );
    assert!(!contents.join("MacOS/dxil-metald").exists());
    assert!(!contents
        .join("Frameworks/libmetalirconverter.dylib")
        .exists());
    assert_eq!(
        contents
            .join("Resources/ShaderCache/precompiled.tsv")
            .exists(),
        combined
    );

    let verify = record(
        &evidence,
        "verify",
        precompiled::factory(dir, "native")
            .arg("bundle-verify")
            .arg(app)
            .args(["--full", "--json"]),
        None,
    );
    assert!(verify.contains("vulkan_startup") && verify.contains(&package.id));
    let launch = launcher(app);
    let run = |home: &str| {
        let mut cmd = isolated(dir, app, &format!("{name}-{home}"), &launch);
        cmd.env(
            "MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS",
            if driver.arguments() { "0" } else { "1" },
        );
        cmd
    };
    let preflight = record(
        &evidence,
        "preflight",
        run("preflight").args(["--verify-vulkan-package", "--json"]),
        None,
    );
    assert!(preflight.contains(&package.id));
    assert!(verify.contains(&format!("sealed_utilities_v1={offline}")));
    assert!(preflight.contains("Metal API Validation Enabled"));
    assert!(preflight.contains("Metal GPU Validation Enabled"));
    // On macOS 27.3 GPU instrumentation serializes a thin device image
    // during MTL4 archive preparation. Keep API validation and strict
    // archive checks here, then exercise the guest with both layers below.
    let prepare = |home: &str| {
        let mut cmd = run(home);
        if combined {
            cmd.env_remove("MTL_SHADER_VALIDATION")
                .env_remove("MTL_SHADER_VALIDATION_REPORT_TO_STDERR");
        }
        cmd
    };
    let log = record(&evidence, "play", &mut prepare("play"), None);
    direct_readbacks(&log, graphics, !combined);
    assert!(log.contains(&format!(
        "PORT_VK_PACKAGE active package={} mode=cache-only sealed_utilities_v1={offline} driver={}",
        package.id,
        contents.join(DRIVER).display()
    )));
    if graphics {
        assert_eq!(frame_hashes(&log), frame_hashes(source_log));
    }
    package.store.verify_links(log.as_bytes()).unwrap();
    assert!(!log.contains("backend=msl") && !log.contains("PORT_VK_STORE captured"));
    assert!(!log.contains("PORT_VK_SHADER passthrough"));
    assert_eq!(count(&log, CONVERT), 0);
    assert_eq!(count(&log, "Read MSL from pipeline cache"), 0);
    let stages = package
        .store
        .inventory()
        .groups
        .values()
        .map(|g| g.stages.len())
        .sum::<usize>();
    assert_eq!(log.matches("backend=metallib").count(), stages);
    // The authored graphics negative control prepares both stages of
    // pipeline zero before rejecting pipeline one. Neither gets linked.
    let prepared = stages + if graphics { 2 } else { 0 };
    assert_eq!(count(&log, LOAD), prepared + usize::from(offline));
    assert_eq!(count(&log, LINK), package.store.inventory().groups.len());
    // Upstream 1.4.0 builds a private command library at device creation.
    // Distinguish it from the source stages measured on the live capture.
    assert_eq!(count(&log, SOURCE), usize::from(!offline));
    assert_eq!(count(source_log, SOURCE), prepared + 1);
    assert_eq!(count(source_log, LOAD), 0);
    assert!(!dir.join("wrong-store").exists());
    if combined {
        let warm = record(
            &evidence,
            "warm",
            prepare("d3d").args(["--prewarm-shaders", "--json"]),
            None,
        );
        assert!(warm.contains("Metal API Validation Enabled") && !warm.contains("flush failed"));
        let built = port_factory::pso_prewarm::parse_runner_prewarm_json(
            &fs::read_to_string(evidence.join("warm.stdout")).unwrap(),
        )
        .unwrap();
        assert_eq!(built.shader_backend, "cache-only");
        assert!(built.pso_total > 0 && built.utility_pipelines > 0);
        assert_eq!(built.pso_failed, 0);
        assert_eq!(built.tier1_failed, 0);
        assert_eq!(built.tier1_new_compiles, 0);
        let replay = record(
            &evidence,
            "strict",
            prepare("d3d").args(["--verify-pso-cache", "--json"]),
            None,
        );
        let stats = port_factory::pso_prewarm::parse_runner_prewarm_json(
            &fs::read_to_string(evidence.join("strict.stdout")).unwrap(),
        )
        .unwrap();
        assert!(replay.contains("Metal API Validation Enabled"));
        assert_eq!(stats.shader_backend, "cache-only");
        assert!(stats.verify_passed && stats.verify_pso_hits > 0 && stats.verify_archive_hits > 0);
        assert_eq!(stats.verify_compiles, 0);
        assert_eq!(stats.verify_tier1_compiles, 0);
        let gpu = record(&evidence, "play-gpu", &mut run("d3d"), None);
        direct_readbacks(&gpu, graphics, true);
        package.store.verify_links(gpu.as_bytes()).unwrap();
        for event in [CONVERT, SOURCE, LOAD, LINK, "Read MSL from pipeline cache"] {
            assert_eq!(count(&gpu, event), count(&log, event), "{event}");
        }
    } else {
        record(
            &evidence,
            "d3d-disabled",
            run("reject").arg("--prewarm-shaders"),
            Some("no Direct3D pipeline inventory"),
        );
        // Use one file description for both streams so we can place driver
        // events relative to the flushed guest marker. The main run above
        // also retains the two original streams separately.
        let trace = evidence.join("events.log");
        let file = fs::File::create(&trace).unwrap();
        let status = run("events")
            .env("MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE", "1")
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .status()
            .unwrap();
        fs::write(evidence.join("events.status"), status.to_string()).unwrap();
        assert!(status.success(), "inspect {}", trace.display());
        let events = fs::read_to_string(&trace).unwrap();
        direct_readbacks(&events, graphics, true);
        let (startup, guest) = events.split_once("STORE_BEFORE_SHADERS").unwrap();
        assert_eq!(startup.matches(SOURCE).count(), count(&log, SOURCE));
        assert_eq!(startup.matches(LOAD).count(), usize::from(offline));
        assert!(!startup.contains(LINK));
        assert!(!events.contains(CONVERT));
        assert!(!guest.contains(SOURCE));
        assert_eq!(guest.matches(LOAD).count(), prepared);
        if graphics {
            let (rejected, _) = guest
                .split_once("PORT_VK_SHADER rejected index=1:")
                .expect("negative graphics control");
            assert_eq!(rejected.matches(LOAD).count(), 2);
            assert!(!rejected.contains(LINK));
        }
        assert!(guest.contains(LINK));
        package.store.verify_links(guest.as_bytes()).unwrap();
    }
    assert_eq!(before, hashes(&evidence, app, "after"));
}

fn controls(dir: &Path, original: &Path) {
    let copy = dir.join("Damaged.app");
    let app = copy.as_path();
    record(
        dir,
        "copy",
        Command::new("/usr/bin/ditto").arg(original).arg(app),
        None,
    );
    let launch = launcher(app);
    let check = || {
        let mut cmd = isolated(dir, app, "negative", &launch);
        cmd.arg("--verify-vulkan-package");
        cmd
    };
    let reject = |tag: &str, expected: &str| {
        record(dir, tag, &mut check(), Some(expected));
    };
    let contents = app.join("Contents");
    let runner = contents.join("MacOS/port-runner");
    let root = contents.join(ROOT);
    let store = root.join(STORE);
    let direct = || {
        let mut cmd = isolated(dir, app, "direct", &runner);
        cmd.arg("--game-dir")
            .arg(contents.join("Resources/Game"))
            .arg("--verify-vulkan-package");
        cmd
    };
    record(dir, "direct", &mut direct(), None);
    // On Darwin current_exe can name the link itself. Verify both entry
    // points still find the exact package through links outside the app.
    let alias = dir.join("linked-launcher");
    symlink(&launch, &alias).unwrap();
    record(
        dir,
        "linked-launcher",
        isolated(dir, app, "linked-home", &alias).arg("--verify-vulkan-package"),
        None,
    );
    let alias = dir.join("linked-runner");
    symlink(&runner, &alias).unwrap();
    record(
        dir,
        "linked-runner",
        isolated(dir, app, "linked-home", &alias)
            .arg("--manifest")
            .arg(contents.join("Resources/game.toml"))
            .arg("--game-dir")
            .arg(contents.join("Resources/Game"))
            .arg("--verify-vulkan-package"),
        None,
    );

    // Invoke the ad hoc binaries directly for this control. The system
    // sandbox wrapper can strip DYLD variables before they reach the app.
    // The launcher clears the override. A direct runner checks dladdr even
    // if dyld substituted a second, byte-identical copy with the same ABI.
    let alternate = dir.join("private/alternate");
    fs::create_dir(&alternate).unwrap();
    fs::copy(contents.join(DRIVER), alternate.join("libMoltenVK.dylib")).unwrap();
    for (tag, exe, expected) in [
        ("launcher-driver-path", &launch, None),
        (
            "direct-driver-path",
            &runner,
            Some("cannot load the pinned MoltenVK driver"),
        ),
    ] {
        let mut cmd = Command::new(exe);
        env_for_guest(&mut cmd, &dir.join(tag));
        cmd.env("DYLD_LIBRARY_PATH", &alternate)
            .arg("--game-dir")
            .arg(contents.join("Resources/Game"))
            .arg("--verify-vulkan-package");
        record(dir, tag, &mut cmd, expected);
    }
    let other_target = if Store::open(&store).unwrap().target().min_os == (26, 0) {
        "macos-27.0"
    } else {
        "macos-26.0"
    };
    record(
        dir,
        "target",
        check().env("PORT_SHADER_TARGET", other_target),
        Some("expected Vulkan target"),
    );
    record(
        dir,
        "reroute",
        check().env("PORT_BUILTIN_OVERRIDES", "vulkan-1.dll=guest-only"),
        Some("forbids redirecting"),
    );
    record(
        dir,
        "duplicate-pin",
        check().args(["--require-vulkan-package", "another"]),
        Some("duplicate --require-vulkan-package"),
    );
    record(
        dir,
        "wrong-pin",
        direct().args(["--require-vulkan-package", "another"]),
        Some("launcher and Vulkan package disagree"),
    );
    record(
        dir,
        "wrong-game",
        check().arg("--pe").arg(dir.join("Game/guest.exe")),
        Some("requires its bundled game"),
    );
    record(
        dir,
        "redirect-aot",
        check().arg("--aot-dir").arg(root.join("writes")),
        Some("overlaps precompiled input"),
    );
    record(
        dir,
        "blocked-tool",
        isolated(dir, app, "negative", Path::new("/usr/bin/xcrun")).arg("--version"),
        Some("Operation not permitted"),
    );
    record(
        dir,
        "blocked-capture",
        isolated(dir, app, "negative", Path::new("/bin/cat")).arg(dir.join("private/notices.txt")),
        Some("Operation not permitted"),
    );
    record(
        dir,
        "blocked-write",
        isolated(dir, app, "negative", Path::new("/usr/bin/touch")).arg(root.join("writes")),
        Some("Operation not permitted"),
    );

    let saved = original.join("Contents");
    let restore = |p: &Path| {
        fs::copy(saved.join(p.strip_prefix(&contents).unwrap()), p).unwrap();
    };
    let pe = contents.join("Resources/Game/guest.exe");
    fs::write(&pe, b"changed").unwrap();
    reject("changed-pe", "pin mismatch");
    restore(&pe);
    let manifest = contents.join("Resources/game.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, format!("{text}\n# changed\n")).unwrap();
    reject("changed-manifest", "pin mismatch");
    restore(&manifest);
    let notices = root.join(NOTICES);
    fs::write(&notices, "changed").unwrap();
    reject("changed-notices", "pin mismatch");
    restore(&notices);
    fs::write(store.join("orphan.metallib"), []).unwrap();
    reject("extra", "unexpected or missing Vulkan files");
    record(
        dir,
        "verify-extra",
        precompiled::factory(dir, "native")
            .arg("bundle-verify")
            .arg(app)
            .arg("--full"),
        Some("unexpected or missing Vulkan files"),
    );
    fs::remove_file(store.join("orphan.metallib")).unwrap();
    let library = fs::read_dir(&store)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|s| s == "metallib"))
        .unwrap();
    fs::write(&library, b"invalid library").unwrap();
    reject("changed-library", "Vulkan package");
    fs::remove_file(&library).unwrap();
    symlink(
        saved.join(library.strip_prefix(&contents).unwrap()),
        &library,
    )
    .unwrap();
    reject("link", "unexpected non-file");
    fs::remove_file(&library).unwrap();
    restore(&library);
    let driver = contents.join(DRIVER);
    fs::remove_file(&driver).unwrap();
    reject("missing-driver", DRIVER);
    restore(&driver);
    // Re-sign the same valid executables. Their exports, ABI and deployment
    // still agree, so only checking the full signed image catches this.
    for (label, file) in [("driver", &driver), ("renderer", &runner)] {
        let replacement = dir.join("replacement");
        let intact = dir.join("intact");
        fs::copy(file, &replacement).unwrap();
        record(
            dir,
            &format!("resign-{label}"),
            Command::new("/usr/bin/codesign")
                .args([
                    "--force",
                    "--sign",
                    "-",
                    "--preserve-metadata=entitlements",
                    "--identifier",
                    "org.example.changed",
                ])
                .arg(&replacement),
            None,
        );
        fs::rename(file, &intact).unwrap();
        fs::rename(&replacement, file).unwrap();
        reject(&format!("changed-{label}"), "pin mismatch");
        fs::rename(&intact, file).unwrap();
    }
    let plist = contents.join("Info.plist");
    let text = fs::read_to_string(&plist).unwrap();
    fs::write(
        &plist,
        text.replace("<string>27.0.0</string>", "<string>26.0.0</string>"),
    )
    .unwrap();
    reject("changed-deployment", "unexpected Vulkan app deployment");
    restore(&plist);
    let index = store.join(INDEX);
    fs::remove_file(&index).unwrap();
    reject("missing-index", "Vulkan package");
    restore(&index);
    fs::remove_dir_all(&root).unwrap();
    reject("missing-root", NOTICES);
    record(dir, "direct-missing-root", &mut direct(), Some(NOTICES));
    fs::remove_dir_all(app).unwrap();
}

fn package(driver: Driver) {
    let graphics = driver != Driver::Stock;
    let inputs =
        PathBuf::from(env::var_os("PORT_TEST_VULKAN_PACKAGE").expect("private fixture directory"))
            .canonicalize()
            .unwrap();
    let runner = PathBuf::from(env::var_os("PORT_RUNNER").expect("current port-runner"))
        .canonicalize()
        .unwrap();
    let dir = inputs.join(format!("{driver:?}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    eprintln!("retaining {}", dir.display());
    let private = dir.join("private");
    fs::create_dir(&private).unwrap();
    let deploy = if driver.offline() {
        inputs.join("sealed")
    } else {
        inputs.clone()
    };
    for name in ["driver.dylib", "notices.txt"] {
        fs::copy(deploy.join(name), private.join(name)).unwrap();
    }
    fs::copy(inputs.join("guest.exe"), private.join("guest.exe")).unwrap();
    let capture = private.join("capture");
    let launch = |home: &str| {
        let mut cmd = Command::new(&runner);
        env_for_guest(&mut cmd, &dir.join(home));
        cmd.arg("--pe")
            .arg(private.join("guest.exe"))
            .env("PORT_VULKAN_DYLIB", inputs.join("driver.dylib"))
            .env(
                "MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS",
                if driver.arguments() { "1" } else { "0" },
            );
        cmd
    };
    // Positive control for both the output oracle and the driver counters.
    let reference = record(
        &dir,
        "reference",
        launch("reference-home").env("PORT_VULKAN_SHADER_MODE", "off"),
        None,
    );
    readbacks(&reference, graphics, true);
    assert!(reference.contains("DISABLE_OPTIMIZATION_FORWARDED"));
    assert!(count(&reference, CONVERT) > 0 && count(&reference, SOURCE) > 1);
    let source_log = record(
        &dir,
        "capture",
        launch("capture-home")
            .env("PORT_VULKAN_SHADER_MODE", "capture")
            .env("PORT_VULKAN_SHADER_STORE", &capture),
        None,
    );
    direct_readbacks(&source_log, graphics, true);
    if graphics {
        assert_eq!(frame_hashes(&reference), frame_hashes(&source_log));
    }
    let recorded = Capture::open(&capture).unwrap();
    assert!(recorded.unlinked().is_empty());
    assert_eq!(count(&source_log, CONVERT), 0);

    fs::create_dir(dir.join("Game")).unwrap();
    let pe = dir.join("Game/guest.exe");
    fs::copy(private.join("guest.exe"), &pe).unwrap();
    let build = |out: &Path, driver_dir: &Path| {
        let mut cmd = precompiled::factory(&dir, "native");
        if driver == Driver::Offline {
            cmd.env("PORT_SHADER_TARGET", "macos-26.0");
        }
        cmd.arg("steam-convert")
            .arg(&pe)
            .arg("--out")
            .arg(out)
            .arg("--moltenvk")
            .arg(driver_dir.join("driver.dylib"))
            .arg("--moltenvk-notices")
            .arg(driver_dir.join("notices.txt"))
            .args(["--sign-identity", "-"]);
        cmd
    };
    let app = dir.join("Portable Vulkan.app");
    let built = dir.join("Build.app");
    let mut convert = build(&built, &private);
    if driver == Driver::Offline {
        // Also cover standalone import and a payload targeting an earlier
        // Metal deployment than the enclosing macOS 27 application.
        let portable = private.join("portable");
        dxil_metal::vulkan_store::rebuild(&recorded, &portable, MetalTarget::macos(26, 0)).unwrap();
        convert.arg("--vulkan-store").arg(portable);
    } else {
        convert.arg("--vulkan-capture").arg(&capture);
    }
    record(&dir, "build", &mut convert, None);
    fs::rename(&built, &app).unwrap();
    check_app(&dir, &app, &recorded, &source_log, driver, false);
    controls(&dir, &app);
    let store = app.join("Contents").join(ROOT).join(STORE);

    // Optional second explicit fixture for a real, incompatible driver.
    let other = inputs.join("incompatible");
    let rejected = dir.join("Must not publish.app");
    if other.is_dir() {
        record(
            &dir,
            "wrong-driver",
            build(&rejected, &other).arg("--vulkan-store").arg(&store),
            Some("MoltenVK ABI mismatch"),
        );
        assert!(!rejected.exists());
    }
    if graphics {
        return;
    }

    // A missing library cannot turn an explicit import into a rebuild,
    // even when the complete original capture and toolchain are available.
    let damaged = private.join("index-only");
    fs::create_dir(&damaged).unwrap();
    fs::copy(store.join(INDEX), damaged.join(INDEX)).unwrap();
    record(
        &dir,
        "damaged-import",
        build(&rejected, &private)
            .arg("--vulkan-store")
            .arg(&damaged)
            .arg("--vulkan-capture")
            .arg(&capture),
        Some("verifying the supplied Vulkan store"),
    );
    assert!(!rejected.exists());
    assert_eq!(fs::read_dir(&damaged).unwrap().count(), 1);

    // An exact import alongside the existing authored Direct3D requests.
    let d3d = private.join("direct3d");
    precompiled::capture(&d3d, false);
    let combined = dir.join("Combined.app");
    record(
        &dir,
        "build-combined",
        build(&combined, &private)
            .arg("--vulkan-store")
            .arg(&store)
            .arg("--vulkan-capture")
            .arg(&capture)
            .args(["--precompiled-shaders", "--shader-manifest"])
            .arg(d3d.join("requests"))
            .arg("--pso-manifest")
            .arg(d3d.join("recipes")),
        None,
    );
    check_app(&dir, &combined, &recorded, &source_log, driver, true);

    // Take just one actual linked batch. Check every retained record against
    // the original bytes. The unmodified guest must fail on the absent batch,
    // even with the complete store available in the surrounding workspace.
    let partial = private.join("partial");
    let batch: Vec<_> = recorded
        .batches()
        .iter()
        .next()
        .unwrap()
        .iter()
        .map(|k| recorded.request(k).unwrap())
        .collect();
    for r in &batch {
        dxil_metal::vulkan_store::record_request(&partial, r).unwrap();
    }
    dxil_metal::vulkan_store::record_linked(&partial, &batch.iter().collect::<Vec<_>>()).unwrap();
    for entry in fs::read_dir(&partial).unwrap() {
        let entry = entry.unwrap();
        assert_eq!(
            fs::read(entry.path()).unwrap(),
            fs::read(capture.join(entry.file_name())).unwrap()
        );
    }
    record(
        &dir,
        "wrong-capture",
        build(&rejected, &private)
            .arg("--vulkan-store")
            .arg(&store)
            .arg("--vulkan-capture")
            .arg(&partial),
        Some("differs from the requested capture"),
    );
    assert!(!rejected.exists());
    record(
        &dir,
        "wrong-target",
        build(&rejected, &private)
            .arg("--vulkan-store")
            .arg(&store)
            .env("PORT_SHADER_TARGET", "macos-26.0"),
        Some("expected Vulkan target"),
    );
    assert!(!rejected.exists());
    let subset = dir.join("Partial.app");
    record(
        &dir,
        "build-partial",
        build(&subset, &private)
            .arg("--vulkan-capture")
            .arg(&partial),
        None,
    );
    let miss = record(
        &dir,
        "real-miss",
        isolated(&dir, &subset, "miss", &launcher(&subset)).env("PORT_VULKAN_SHADER_STORE", &store),
        None,
    );
    // This PE deliberately handles VK_ERROR_UNKNOWN, checks both output
    // handles are null and exits normally. Its exit code alone proves nothing.
    assert!(miss.contains("missing Vulkan group"));
    assert!(miss.contains("COMPUTE_REJECTED_BOTH_NULL"));
    assert!(!miss.contains("backend=msl"));
    assert!(miss.matches("COMPUTE_READBACK").count() < 4);
    assert_eq!(count(&miss, CONVERT), 0);
    assert_eq!(count(&miss, SOURCE), 1);
    assert!(count(&miss, LOAD) <= batch.len());
    assert!(Store::open(&store)
        .unwrap()
        .verify_links(miss.as_bytes())
        .is_err());
}

#[test]
#[ignore = "requires authored compute PE, stock driver with notices, Xcode Metal and hardware"]
fn signed_stock_compute() {
    package(Driver::Stock)
}

#[test]
#[ignore = "requires authored graphics PE, metadata v1 driver with notices, Xcode Metal and hardware"]
fn signed_metadata_graphics() {
    package(Driver::Metadata)
}

#[test]
#[ignore = "requires a capture-capable metadata driver and the offline utility driver"]
fn signed_offline_graphics() {
    package(Driver::Offline)
}

#[test]
#[ignore = "requires both metadata drivers and tier-2 Metal argument buffers"]
fn signed_offline_argument_graphics() {
    package(Driver::OfflineArguments)
}
