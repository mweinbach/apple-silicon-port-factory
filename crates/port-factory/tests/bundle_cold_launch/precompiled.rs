//! Opt-in production packaging gates. All inputs are authored here. The PE is
//! only a packaging fixture. The runner exercises the recorded Metal pipelines.

use super::{build_synthetic_pe32plus, make_temp_dir, workspace_root};
use dxil_metal::{
    dxbc,
    hash::hash128,
    manifest::ManifestWriter,
    precompiled::{Bundle, Platform},
    pso_manifest::{blob_path, encode_framed_payload, encode_recipe, write_atomic_once, PsoRecipe},
    CompileOptions, CompileRequest, CompilerPolicy, RootSignature, RootSignatureDesc, ShaderStage,
};
use std::{fs, path::Path, process::Command};

fn capture(dir: &Path, include_dxil: bool) {
    fs::create_dir_all(dir.join("Game")).unwrap();
    fs::write(dir.join("Game/ColdTest.exe"), build_synthetic_pe32plus()).unwrap();
    // cs_5_0, dcl_thread_group 4 8 1, ret. Empty signatures are useful
    // when the same request is also fed through DXILConv for reflection.
    let tokens: Vec<u8> = [0x50050u32, 7, 0x0400009b, 4, 8, 1, 0x0100003e]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let sig = [0u8, 0, 0, 0, 8, 0, 0, 0];
    let dxbc = dxbc::build_container(&[(*b"ISGN", &sig), (*b"OSGN", &sig), (*b"SHEX", &tokens)]);
    let mut shaders = vec![dxbc];
    if include_dxil {
        shaders.push(dxil_metal::dxilconv::convert_signed(&shaders[0]).unwrap());
    }

    let root = RootSignature::new_deferred(RootSignatureDesc::covering(&[]));
    let options = CompileOptions::default();
    let manifest = ManifestWriter::open(dir.join("requests")).unwrap();
    let pso = dir.join("recipes");
    let store = |bytes: &[u8]| {
        let h = hash128(bytes);
        write_atomic_once(&blob_path(&pso, h), bytes).unwrap();
        h
    };
    let rs_hash = store(&root.desc().to_rts0());
    let mut records = Vec::new();
    for (i, bytes) in shaders.into_iter().enumerate() {
        let req = CompileRequest::new(&bytes, Some(&root), &options).stage(ShaderStage::Compute);
        manifest.record(&req).unwrap();
        let recipe = PsoRecipe::Compute {
            rs_hash,
            cs_hash: store(&bytes),
            pin_tg: false,
            immut_opt: true,
        };
        let payload = encode_recipe(&recipe);
        if include_dxil && i == 0 {
            // Approve exactly the DXBC recipe. Its derived key must ship even
            // though the identical standalone request remains on MSC.
            let compiler =
                dxil_metal::native::compiler_fingerprint(CompilerPolicy::PreferNative).unwrap();
            let key = hash128(&payload);
            fs::write(
                dir.join("selection"),
                format!("port-shader-selection-v1\ncompiler {compiler}\nnative {key:032x}\n"),
            )
            .unwrap();
        }
        records.extend(encode_framed_payload(&payload));
    }
    fs::write(pso.join("records.p2m"), records).unwrap();
}

fn factory(dir: &Path, policy: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_port-factory"));
    cmd.current_dir(workspace_root())
        .env("PORT_SHADER_COMPILER", policy)
        .env_remove("PORT_SHADER_TARGET")
        .env_remove("PORT_SHADER_SELECTION")
        .env("PORT_LOG_DIR", dir.join("logs"))
        .env("TRANSLATOR_HOME", dir.join("drive"))
        .env("PORT_AOT_DIR", dir.join("aot"))
        .env("PORT_SHADER_CACHE", dir.join("shaders"))
        .env("PORT_PSO_CACHE", dir.join("pso"))
        .env("PORT_PREWARM_SHADER_THREADS", "1")
        .env("PORT_SHADERD_WORKERS", "1")
        .env("MTL_DEBUG_LAYER", "1");
    if policy == "native" {
        cmd.env("METAL_IRCONVERTER_DYLIB", dir.join("no-msc"))
            .env("AW2_DXILCONV", dir.join("no-dxilconv"))
            .env("PORT_SHADERD", dir.join("no-helper"));
    }
    cmd
}

fn run(cmd: &mut Command) {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?} failed ({})\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn fails(cmd: &mut Command, expected: &str) {
    let out = cmd.output().unwrap();
    let diagnostic = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success() && diagnostic.contains(expected),
        "{cmd:?} expected failure containing {expected:?}, got {diagnostic}"
    );
}

fn mac_package(policy: &str) {
    let tmp = make_temp_dir("precompiled");
    let dir = &tmp.0;
    capture(dir, policy == "prefer-native");
    let app = dir.join("Packed.app");
    let mut build = factory(dir, policy);
    if policy == "prefer-native" {
        build.env("PORT_SHADER_SELECTION", dir.join("selection"));
    }
    run(build
        .arg("steam-convert")
        .arg(dir.join("Game/ColdTest.exe"))
        .args(["--precompiled-shaders", "--shader-manifest"])
        .arg(dir.join("requests"))
        .arg("--pso-manifest")
        .arg(dir.join("recipes"))
        .arg("--out")
        .arg(&app));
    run(factory(dir, policy)
        .arg("bundle-verify")
        .arg(&app)
        .arg("--full"));
    let profile =
        Bundle::verify_for(&app.join("Contents/Resources/ShaderCache"), Platform::MacOS).unwrap();
    assert_eq!(profile.bundle.policy().as_str(), policy);
    let plist = fs::read_to_string(app.join("Contents/Info.plist")).unwrap();
    let name =
        port_factory::bundle_common::extract_plist_string(&plist, "CFBundleExecutable").unwrap();
    fails(
        Command::new(app.join("Contents/MacOS").join(name))
            .env("PORT_SHADER_COMPILER", "msc")
            .arg("--verify-pso-cache"),
        "requires PORT_SHADER_COMPILER",
    );
    assert!(profile.producers.contains_key("native-dxbc"));
    if policy == "prefer-native" {
        assert_eq!(profile.producers["native-dxbc"], 1);
        assert!(profile.producers["msc"] >= 2);
        assert!(profile.producers.values().sum::<usize>() > profile.bundle.requests);
        fs::remove_file(dir.join("selection")).unwrap();
    } else {
        assert!(!profile.bundle.root.join("fxc").exists());
    }
    // A real cold strict miss must not compile or turn into a pass.
    let cold = factory(dir, policy)
        .args(["pso-prewarm", "--game-dir"])
        .arg(&app)
        .args(["--verify-only", "--pso-cache"])
        .arg(dir.join("device"))
        .output()
        .unwrap();
    assert!(
        !cold.status.success(),
        "strict verification accepted an empty device cache"
    );
    for pass in ["--verify", "--verify-only"] {
        run(factory(dir, policy)
            .args(["pso-prewarm", "--game-dir"])
            .arg(&app)
            .args(["--jobs", "1", "--verify-blobs", pass, "--pso-cache"])
            .arg(dir.join("device"))
            .env("PORT_SHADER_SELECTION", dir.join("gone"))
            .env("PORT_SHADER_TARGET", "no-build-tools-on-player"));
    }
    if policy == "native" {
        // A missing index must fail even when every device pipeline is warm.
        fs::remove_file(profile.bundle.root.join("precompiled.tsv")).unwrap();
        fails(
            factory(dir, policy)
                .args(["pso-prewarm", "--game-dir"])
                .arg(&app)
                .args(["--verify-only", "--pso-cache"])
                .arg(dir.join("device")),
            "missing required shader inventory",
        );
    }
}

#[test]
#[ignore = "set PORT_TEST_PRECOMPILED_V1 to a historical signed macOS .app, requires Metal 4"]
fn replay_historical_v1() {
    let tmp = make_temp_dir("historical");
    let dir = &tmp.0;
    let app = std::path::PathBuf::from(
        std::env::var_os("PORT_TEST_PRECOMPILED_V1").expect("set PORT_TEST_PRECOMPILED_V1"),
    );
    let resources = app.join("Contents/Resources");
    let profile = Bundle::verify_for(&resources.join("ShaderCache"), Platform::MacOS).unwrap();
    assert_eq!(profile.bundle.policy(), CompilerPolicy::Msc);
    assert!(
        profile.producers.contains_key("unrecorded"),
        "expected a historical capture"
    );
    let player = || {
        let mut cmd = factory(dir, "msc");
        cmd.env("HOME", dir)
            .env_remove("PORT_SHADER_COMPILER")
            .env("METAL_IRCONVERTER_DYLIB", dir.join("no-msc"))
            .env("AW2_DXILCONV", dir.join("no-dxilconv"))
            .env("PORT_SHADERD", dir.join("no-helper"));
        cmd
    };
    run(player()
        .args(["pso-prewarm", "--game-dir"])
        .arg(&app)
        .args(["--jobs", "1", "--verify-blobs", "--verify"]));
    run(player()
        .args(["pso-prewarm", "--manifest"])
        .arg(resources.join("game.toml"))
        .args(["--jobs", "1", "--verify-only"]));
    run(player().arg("bundle-verify").arg(&app).arg("--full"));
}

#[test]
#[ignore = "requires Xcode Metal tools and a Metal 4 device, builds and signs a release app"]
fn package_native_and_replay() {
    mac_package("native");
}

#[test]
#[ignore = "requires Xcode Metal tools and a Metal 4 device"]
fn package_only_pipeline_recipes() {
    let tmp = make_temp_dir("only-recipes");
    let dir = &tmp.0;
    capture(dir, false);
    let app = dir.join("Pipelines.app");
    let build = |src: &Path, dst: &Path, standalone: Option<&Path>| {
        let mut cmd = factory(dir, "native");
        cmd
            // An unrelated standalone recording must not become a build input.
            .env("PORT_SHADER_MANIFEST", dir.join("requests"))
            .arg("steam-convert")
            .arg(src)
            .args(["--precompiled-shaders", "--pso-manifest"])
            .arg(dir.join("recipes"))
            .arg("--out")
            .arg(dst);
        if let Some(input) = standalone {
            cmd.arg("--shader-manifest").arg(input);
        }
        run(&mut cmd);
        let root = dst.join("Contents/Resources/ShaderCache");
        let result = Bundle::verify_for(&root, Platform::MacOS).unwrap();
        assert_eq!((result.bundle.requests, result.bundle.recipes), (0, 1));
        assert_eq!(result.producers["native-dxbc"], 1);
        assert!(!root.join("manifest").exists());
    };
    build(&dir.join("Game/ColdTest.exe"), &app, None);
    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    fs::write(empty.join("records.aw2m"), []).unwrap();
    build(&app, &dir.join("Rebuilt.app"), Some(&empty));
}

#[test]
#[ignore = "also requires MSC and DXILConv on the build Mac"]
fn package_mixed_and_replay() {
    mac_package("prefer-native");
}

#[test]
#[ignore = "requires both iOS Rust targets, SDKs, Xcode Metal tools and the host runner"]
fn package_ios_for_device_and_simulator() {
    let tmp = make_temp_dir("precompiled-ios");
    let dir = &tmp.0;
    capture(dir, false);
    for (target, platform) in [("device", Platform::Ios), ("sim", Platform::IosSimulator)] {
        let app = dir.join(format!("{target}.app"));
        run(factory(dir, "native")
            .arg("ios-bundle")
            .arg(dir.join("Game/ColdTest.exe"))
            .args([
                "--target",
                target,
                "--deployment-target",
                "26.0",
                "--shader-manifest",
            ])
            .arg(dir.join("requests"))
            .arg("--out")
            .arg(&app));
        run(factory(dir, "native").arg("ios-verify").arg(&app));
        let report = Bundle::verify_for(&app.join("ShaderCache"), platform).unwrap();
        assert_eq!(report.producers["native-dxbc"], 1);
        assert_eq!(report.bundle.recipes, 0);
        let imported = dir.join(format!("imported-{target}.ipa"));
        run(factory(dir, "native")
            .arg("ios-bundle")
            .arg(dir.join("Game/ColdTest.exe"))
            .args([
                "--target",
                target,
                "--deployment-target",
                "26.0",
                "--bundle-shader-cache",
            ])
            .arg(app.join("ShaderCache"))
            .arg("--out")
            .arg(&imported));
        run(factory(dir, "native").arg("ios-verify").arg(&imported));
        let wrong = dir.join("wrong.app");
        fails(
            factory(dir, "native")
                .arg("ios-bundle")
                .arg(dir.join("Game/ColdTest.exe"))
                .args([
                    "--target",
                    if target == "device" { "sim" } else { "device" },
                    "--deployment-target",
                    "26.0",
                    "--bundle-shader-cache",
                ])
                .arg(app.join("ShaderCache"))
                .arg("--out")
                .arg(&wrong),
            "incompatible precompiled shader index",
        );
        assert!(!wrong.exists());
    }
}
