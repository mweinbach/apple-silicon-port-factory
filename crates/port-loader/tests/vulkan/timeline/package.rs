//! Rebuild from the private capture using a matching distribution, then
//! launch the relocated signed app with a fresh home and unavailable tools.
use super::*;

fn record(dir: &Path, label: &str, cmd: &mut Command) -> String {
    let (code, text) = output_with_limit(cmd, Duration::from_secs(180));
    let file = dir.join(format!("{label}.log"));
    fs::write(&file, &text).unwrap();
    assert!(code == Some(0), "{label} {code:?}, see {}", file.display());
    text
}

fn retained(base: &Path, layout: &str) -> PathBuf {
    let prefix = format!("vk-timeline-{layout}-");
    let runs: Vec<_> = fs::read_dir(base)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&prefix)
        })
        .collect();
    assert_eq!(runs.len(), 1, "need one {prefix}* in {}", base.display());
    runs.into_iter().next().unwrap()
}

#[test]
#[ignore = "requires retained compute_to_present outputs, the matching paired shader kit, signing tools and an Apple GPU"]
fn signed_playback() {
    let base = required("PORT_TEST_VULKAN_STORE_OUT");
    let kit = required("PORT_TEST_VULKAN_KIT");
    let root = base.join(format!("vk-signed-timeline-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    eprintln!("retaining {}", root.display());
    let factory = kit.join("port-factory");
    let driver = kit.join("moltenvk/sealed");
    let mut prior: Option<Vec<u8>> = None;
    for layout in ["discrete", "arguments"] {
        let fixture = retained(&base, layout);
        let dir = root.join(layout);
        fs::create_dir(&dir).unwrap();
        let source = fixture.join("capture");
        let capture = Capture::open(&source).unwrap();
        let input = dir.join("builder");
        let game = input.join("Game");
        fs::create_dir_all(&game).unwrap();
        let pe = game.join("guest.exe");
        fs::copy(fixture.join("vulkan_e2e.exe"), &pe).unwrap();
        let hidden = [fixture.as_path(), kit.as_path(), input.as_path()];
        let build = input.join("Timeline.app");
        let app = dir.join("Relocated Timeline.app");
        record(
            &input,
            "build",
            Command::new(&factory)
                .env("PORT_SHADER_COMPILER", "native")
                .env("PORT_SHADER_TARGET", "macos-27.0")
                .env("PORT_AOT_DIR", input.join("aot"))
                .env("PORT_LOG_DIR", input.join("logs"))
                .env("TRANSLATOR_HOME", input.join("drive"))
                .env_remove("PORT_RUNNER")
                .arg("steam-convert")
                .arg(&pe)
                .arg("--out")
                .arg(&build)
                .args(["--sign-identity", "-"])
                .arg("--shader-kit")
                .arg(&kit)
                .arg("--vulkan-capture")
                .arg(&source)
                .arg("--moltenvk")
                .arg(driver.join("libMoltenVK.dylib"))
                .arg("--moltenvk-notices")
                .arg(driver.join("MoltenVK-notices.txt")),
        );
        let archive = input.join("Timeline.zip");
        record(
            &dir,
            "archive",
            Command::new("/usr/bin/ditto")
                .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
                .arg(&build)
                .arg(&archive),
        );
        record(
            &dir,
            "extract",
            Command::new("/usr/bin/ditto")
                .args(["-x", "-k"])
                .arg(&archive)
                .arg(&dir),
        );
        fs::rename(dir.join("Timeline.app"), &app).unwrap();
        let sign = |label| {
            record(
                &dir,
                label,
                Command::new("/usr/bin/codesign")
                    .args(["--verify", "--deep", "--strict"])
                    .arg(&app),
            );
        };
        sign("before");
        let bundle = record(
            &dir,
            "bundle",
            Command::new(&factory)
                .arg("bundle-verify")
                .arg(&app)
                .args(["--full", "--json"]),
        );
        assert!(bundle.contains("sealed_utilities_v1=true"));
        let contents = app.join("Contents");
        let inventory = contents.join("Resources/VulkanShaders/Store");
        let store = Store::open(&inventory).unwrap();
        store.verify_capture(&capture).unwrap();
        assert_eq!(
            store.id(),
            Store::open(&fixture.join("store")).unwrap().id()
        );

        let exe = Command::new("/usr/bin/plutil")
            .args(["-extract", "CFBundleExecutable", "raw", "-o", "-"])
            .arg(contents.join("Info.plist"))
            .output()
            .unwrap();
        assert!(exe.status.success());
        let launcher = contents
            .join("MacOS")
            .join(String::from_utf8(exe.stdout).unwrap().trim());
        let runner = contents.join("MacOS/port-runner");
        let run = |label: &str| {
            let home = dir.join(label);
            fs::create_dir_all(home.join("logs")).unwrap();
            let mut cmd = sandbox::playback(&hidden, &app, &[&launcher, &runner]);
            cmd.env_clear()
                .current_dir(&home)
                .env("HOME", &home)
                .env("CFFIXED_USER_HOME", &home)
                .env("TMPDIR", &home)
                .env("TRANSLATOR_HOME", home.join("drive"))
                .env("PATH", home.join("no-tools"))
                .env("PORT_LOG_DIR", home.join("logs"))
                .env("PORT_CHILD_STDIO", "1")
                .env("PORT_CHILD_LOG_STDERR", "1")
                .env("PORT_HEADLESS", "1")
                .env("AW2_NO_ACTIVATE", "1")
                .env("RUST_LOG", "warn,vulkan=info,d3d=info")
                .env("MTL_DEBUG_LAYER", "1")
                .env("MTL_SHADER_VALIDATION", "1")
                .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
                .env("MTL_SHADER_VALIDATION_ABORT_ON_FAULT", "1")
                .env("MVK_CONFIG_LOG_LEVEL", "3")
                .env("MVK_CONFIG_PERFORMANCE_TRACKING", "1")
                .env("MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE", "2")
                // A package must use its own store, driver and ABI.
                .env("PORT_VULKAN_SHADER_MODE", "capture")
                .env("PORT_SHADER_BACKEND", "inprocess")
                .env("MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y", "0")
                .env("PORT_VULKAN_SHADER_STORE", home.join("wrong-store"))
                .env("PORT_VULKAN_DYLIB", home.join("missing-driver"))
                .env(
                    "MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS",
                    if layout == "arguments" { "0" } else { "1" },
                );
            cmd
        };
        let preflight = record(
            &dir,
            "preflight",
            run("preflight").args(["--verify-vulkan-package", "--json"]),
        );
        let bundled = contents.join("Frameworks/libMoltenVK.dylib");
        for field in [
            "\"ok\": true".to_owned(),
            "\"sealed_utilities_v1\": true".to_owned(),
            format!("\"inventory\": \"{}\"", store.id()),
            format!("\"argument_buffers\": {}", layout == "arguments"),
            format!(
                "\"driver_sha256\": \"{}\"",
                digest(&fs::read(&bundled).unwrap())
            ),
            format!("\"pe_sha256\": \"{}\"", digest(&fs::read(&pe).unwrap())),
        ] {
            assert!(preflight.contains(&field), "missing {field}");
        }
        let log = record(&dir, "play", &mut run("play"));
        assert!(log.contains(&format!(
            "mode=cache-only sealed_utilities_v1=true driver={}",
            bundled.display()
        )));
        check_playback(&store, &log, true);
        let bytes = readbacks(&dir.join("play/drive/drive_c/vulkan-life.rgba"), &log);
        assert!(bytes == fs::read(fixture.join("reference").join(READBACK)).unwrap());
        if let Some(previous) = &prior {
            assert!(previous == &bytes, "descriptor layouts disagree");
        }
        prior = Some(bytes);
        sign("after");
    }
}
