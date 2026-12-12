//! Exercise the public sealed-only CLI, including failure before publication.
use super::{make_temp_dir, precompiled::capture, workspace_root};
use port_factory::{
    bundle_codesign::{hex_encode, sha256_file},
    bundle_common::extract_plist_string,
    pso_prewarm::parse_runner_prewarm_json,
};
use std::{env, fs, os::unix::fs::symlink, path::Path, process::Command};

const FACTORY: &str = env!("CARGO_BIN_EXE_port-factory");

fn check(cmd: &mut Command, error: Option<&str>) -> String {
    let out = cmd.output().unwrap();
    let log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        match error {
            Some(reason) => !out.status.success() && log.contains(reason),
            None => out.status.success(),
        },
        "{cmd:?} expected {error:?}, got {}\n{log}",
        out.status
    );
    String::from_utf8(out.stdout).unwrap()
}

fn inventory(kit: &Path, names: &[&str]) {
    let mut text = String::new();
    for name in names {
        let hash = sha256_file(&kit.join(name)).unwrap();
        text.push_str(&format!("{}  {name}\n", hex_encode(&hash)));
    }
    fs::write(kit.join("SHA256SUMS"), text).unwrap();
}

#[test]
fn rejects_inconsistent_options_tools_and_manifests_without_publishing() {
    let tmp = make_temp_dir("kit-reject");
    let dir = tmp.0.canonicalize().unwrap();
    let kit = dir.join("kit");
    fs::create_dir(&kit).unwrap();
    capture(&dir, false);
    let run = |opts: &str, reason: &str| {
        check(
            Command::new(FACTORY)
                .current_dir(&dir)
                .env_clear()
                .env("HOME", &dir)
                .env("TMPDIR", &dir)
                .env("PATH", "/usr/bin:/bin")
                .env("PORT_RUNNER", FACTORY)
                .env("PORT_SHADERD", FACTORY)
                .args([
                    "steam-convert",
                    "Game",
                    "--out",
                    "New.app",
                    "--sign-identity",
                    "-",
                ])
                .args(opts.split_whitespace()),
            Some(reason),
        );
        assert!(!dir.join("New.app").exists());
        for item in fs::read_dir(&dir).unwrap() {
            let name = item.unwrap().file_name();
            let name = name.to_string_lossy();
            assert!(
                !name.starts_with(".port-stage-") && !name.starts_with("port-shader-kit-"),
                "{name}"
            );
        }
    };
    run("--shader-kit kit", "requires a sealed app");
    run("--manifest x", "--manifest requires --shader-kit");
    run("--shader-kit --out", "--shader-kit requires a path");
    run(
        "--pso-manifest --shader-kit kit",
        "--pso-manifest requires a path",
    );
    run(
        "--sign-identity --shader-kit kit",
        "--sign-identity requires",
    );
    run(
        "--shader-kit kit --format shaders --precompiled-shaders",
        "requires a sealed app",
    );
    run(
        "--shader-kit kit --shader-kit other",
        "duplicate --shader-kit",
    );
    run(
        "--shader-kit kit --precompiled-shaders --max-fns 1",
        "requires --max-fns 0",
    );
    run(
        "--shader-kit kit --precompiled-shaders --max-fns 1 --max-fns 0",
        "duplicate --max-fns",
    );
    run(
        "--shader-kit kit --precompiled-shaders --with-moltenvk",
        "searches the host",
    );
    let build = "--shader-kit kit --precompiled-shaders --pso-manifest recipes";
    run(build, "SHA256SUMS");
    fs::copy("/usr/bin/true", kit.join("port-factory")).unwrap();
    inventory(&kit, &["port-factory"]);
    run(build, "executing port-factory");
    fs::copy(FACTORY, kit.join("port-factory")).unwrap();
    inventory(&kit, &["port-factory"]);
    run(
        "--shader-kit kit --precompiled-shaders --no-host-pso-prewarm",
        "full replay",
    );
    run(
        "--shader-kit kit --precompiled-shaders",
        "needs --pso-manifest",
    );
    fs::write(dir.join("game.toml"), "[app]\nexe = \"missing.exe\"\n").unwrap();
    run(
        &format!("{build} --manifest game.toml"),
        "must match the selected PE",
    );
    fs::write(dir.join("Game/bad.exe"), b"invalid").unwrap();
    fs::write(dir.join("game.toml"), "[app]\nexe = \"bad.exe\"\n").unwrap();
    run(
        &format!("{build} --manifest game.toml"),
        "parsing primary PE",
    );
    fs::remove_file(dir.join("Game/bad.exe")).unwrap();
    run(build, "port-runner");
    symlink(FACTORY, kit.join("port-runner")).unwrap();
    run(build, "without symlinks");
    fs::remove_file(kit.join("port-runner")).unwrap();
    fs::copy("/usr/bin/true", kit.join("port-runner")).unwrap();
    run(build, "missing port-runner in shader kit SHA256SUMS");
    inventory(&kit, &["port-factory", "port-runner"]);
    fs::copy("/usr/bin/false", kit.join("port-runner")).unwrap();
    run(build, "SHA-256 mismatch for port-runner");
    inventory(&kit, &["port-factory", "port-runner"]);
    run(build, "libport_loader.a");
    run(&format!("{build} --no-static-aot"), "dxil-metald");
    let archive = kit.join("libport_loader.a");
    symlink(FACTORY, &archive).unwrap();
    run(build, "without symlinks");
    fs::remove_file(&archive).unwrap();
    fs::write(&archive, b"test archive").unwrap();
    run(build, "missing libport_loader.a in shader kit SHA256SUMS");
    inventory(&kit, &["port-factory", "port-runner", "libport_loader.a"]);
    fs::write(&archive, b"changed archive").unwrap();
    run(build, "SHA-256 mismatch for libport_loader.a");
    inventory(&kit, &["port-factory", "port-runner", "libport_loader.a"]);
    run(build, "dxil-metald");

    // Both files point outside, and the kit root is the current directory.
    // The two selected kit names must still require inventory checks.
    let external = dir.join("external/sealed");
    fs::create_dir_all(&external).unwrap();
    fs::write(external.join("libMoltenVK.dylib"), b"unused").unwrap();
    fs::write(external.join("MoltenVK-notices.txt"), b"unused").unwrap();
    symlink(dir.join("external"), kit.join("moltenvk")).unwrap();
    check(
        Command::new(FACTORY)
            .current_dir(&kit)
            .env_clear()
            .env("HOME", &dir)
            .env("TMPDIR", &dir)
            .env("PATH", "/usr/bin:/bin")
            .args([
                "steam-convert",
                "../Game",
                "--shader-kit",
                ".",
                "--out",
                "../New.app",
                "--sign-identity",
                "-",
                "--vulkan-store",
                "../recipes",
                "--moltenvk",
                "moltenvk/sealed/libMoltenVK.dylib",
                "--moltenvk-notices",
                "moltenvk/sealed/MoltenVK-notices.txt",
            ]),
        Some("without symlinks"),
    );
    assert!(!dir.join("New.app").exists());
}

#[test]
#[ignore = "build the matching port-runner and libport_loader.a beside port-factory first. Needs Xcode, rustc, signing and Metal 4"]
fn relocates_and_signs_without_cargo_or_workspace_access() {
    let tmp = make_temp_dir("kit-relocated");
    let dir = tmp.0.canonicalize().unwrap();
    capture(&dir, false);
    let kit = dir.join("Moved Kit");
    let cwd = dir.join("empty");
    fs::create_dir(&kit).unwrap();
    fs::create_dir(&cwd).unwrap();
    let inputs = ["port-factory", "port-runner", "libport_loader.a"];
    for name in inputs {
        fs::copy(Path::new(FACTORY).with_file_name(name), kit.join(name)).unwrap();
    }
    inventory(&kit, &inputs);
    let manifest =
        "[app]\nid = \"local\"\nexe = \"ColdTest.exe\"\n\n[runtime]\naot_dir = \"AotCache\"\n";
    fs::write(dir.join("game.toml"), manifest).unwrap();
    let app = dir.join("New.app");
    let root = workspace_root().canonicalize().unwrap();
    let isolated = || {
        let mut cmd = Command::new("/usr/bin/sandbox-exec");
        cmd.current_dir(&cwd)
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap())
            .env("HOME", &dir)
            .env("CFFIXED_USER_HOME", &dir)
            .env("TMPDIR", &dir)
            .env("PORT_LOG_DIR", dir.join("logs"))
            .env("MTL_DEBUG_LAYER", "1")
            .args([
                "-D",
                &format!("ROOT={}", root.display()),
                "-p",
                r#"(version 1) (allow default)
                    (deny file-read* (subpath (param "ROOT")))
                    (deny process-exec (regex #"/cargo$"))
                    (deny network-outbound (remote ip "*:*"))"#,
            ]);
        // Keep rustc usable when it is a rustup shim under the caller's HOME.
        if let Some(home) = env::var_os("HOME") {
            cmd.env("RUSTUP_HOME", Path::new(&home).join(".rustup"));
        }
        for key in ["RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "DEVELOPER_DIR"] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd
    };
    check(
        isolated().arg("/bin/cat").arg(root.join("Cargo.toml")),
        Some("Operation not permitted"),
    );
    let mut cmd = isolated();
    cmd.arg(kit.join("port-factory"))
        .args([
            "steam-convert",
            "../Game",
            "--manifest",
            "../game.toml",
            "--shader-kit",
            "../Moved Kit",
            "--precompiled-shaders",
            "--shader-manifest",
            "../requests",
            "--pso-manifest",
            "../recipes",
            "--out",
            "../New.app",
            "--sign-identity",
            "-",
        ])
        .env("PORT_SHADER_COMPILER", "native")
        .env("PORT_SHADER_TARGET", "macos-27.0")
        .env("PORT_FACTORY_WORKSPACE", dir.join("missing"))
        .env("PORT_RUNNER", dir.join("missing"))
        .env("PORT_SHADERD", dir.join("missing"));
    check(&mut cmd, None);
    assert_eq!(
        fs::read_to_string(app.join("Contents/Resources/game.toml")).unwrap(),
        manifest
    );
    assert!(!app.join("Contents/MacOS/dxil-metald").exists());
    let plist = fs::read_to_string(app.join("Contents/Info.plist")).unwrap();
    assert_eq!(extract_plist_string(&plist, "PortStaticAOTModules").as_deref(), Some("1"));
    assert!(!app.join("Contents/MacOS/libport_loader.a").exists());
    check(
        isolated()
            .arg(kit.join("port-factory"))
            .arg("bundle-verify")
            .arg(&app)
            .arg("--full"),
        None,
    );

    // Move the app, discard every packaging input, and require actual hits
    // in a second process after preparing the device cache. Never boot this
    // synthetic PE. Its captures exercise the real Metal replay path.
    let moved = dir.join("Relocated.app");
    fs::rename(&app, &moved).unwrap();
    for input in [
        kit,
        dir.join("Game"),
        dir.join("requests"),
        dir.join("recipes"),
    ] {
        fs::remove_dir_all(input).unwrap();
    }
    fs::remove_file(dir.join("game.toml")).unwrap();
    let plist = fs::read_to_string(moved.join("Contents/Info.plist")).unwrap();
    let launcher = moved
        .join("Contents/MacOS")
        .join(extract_plist_string(&plist, "CFBundleExecutable").unwrap());
    let home = dir.join("player");
    fs::create_dir(&home).unwrap();
    let play = |mode: &str, error| {
        check(
            isolated()
                .env_clear()
                .env("HOME", &home)
                .env("CFFIXED_USER_HOME", &home)
                .env("TMPDIR", &home)
                .env("PATH", &cwd)
                .env("PORT_LOG_DIR", home.join("logs"))
                .env("PORT_HEADLESS", "1")
                .env("MTL_DEBUG_LAYER", "1")
                .arg(&launcher)
                .args([mode, "--json"]),
            error,
        )
    };
    play("--verify-pso-cache", Some("archive-only cache miss"));
    play("--prewarm-shaders", None);
    let stats = parse_runner_prewarm_json(&play("--verify-pso-cache", None)).unwrap();
    assert_eq!(stats.shader_compiler, "native");
    assert_eq!(stats.shader_backend, "cache-only");
    assert!(stats.verify_passed);
    assert_eq!(stats.verify_tier1_hits, 3);
    assert_eq!(stats.verify_archive_hits, 1);
    assert_eq!(stats.verify_tier1_compiles + stats.verify_compiles, 0);
    check(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&moved),
        None,
    );
}
