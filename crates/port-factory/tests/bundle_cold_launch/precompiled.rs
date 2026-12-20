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
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const GL_VERTEX: &str =
    "#version 450 core\nlayout(location=0) in vec4 p;\nvoid main() { gl_Position = p; }\n";

pub(super) fn capture(dir: &Path, include_dxil: bool) {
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
    // Standalone vs_1_1 mov oPos, v0. This stage has no DXBC container,
    // root signature or PSO and must never be sent to DXILConv.
    let tokens = [0xfffe0101u32, 1, 0xc00f0000, 0x90e40000, 0x0000ffff];
    let original: Vec<u8> = tokens.into_iter().flat_map(u32::to_le_bytes).collect();
    manifest
        .record_sm13(&original, ShaderStage::Vertex, true)
        .unwrap();
    manifest
        .record_opengl(GL_VERTEX, ShaderStage::Vertex, true)
        .unwrap();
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

pub(super) fn factory(dir: &Path, policy: &str) -> Command {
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
    assert_eq!(profile.producers["native-sm1-3"], 1);
    assert_eq!(profile.producers["naga"], 1);
    assert_eq!(
        profile.bundle.standalone_requests(),
        if policy == "native" { 3 } else { 4 }
    );
    let signed = profile.bundle.standalone_manifest().unwrap();
    assert_eq!(
        fs::read(signed.join("records.aw2m")).unwrap(),
        fs::read(dir.join("requests/records.aw2m")).unwrap()
    );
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
        // The signed capture can rebuild the same profile without any host
        // manifest. Replay refuses even a byte-identical external overlay.
        fails(
            factory(dir, policy)
                .args(["pso-prewarm", "--game-dir"])
                .arg(&app)
                .arg("--shader-manifest")
                .arg(dir.join("requests"))
                .args(["--verify-only", "--pso-cache"])
                .arg(dir.join("device")),
            "must replay its own manifests",
        );
        let rebuilt = dir.join("Rebuilt.app");
        run(factory(dir, policy)
            .arg("steam-convert")
            .arg(&app)
            .args(["--precompiled-shaders", "--out"])
            .arg(&rebuilt));
        let copy = Bundle::verify(&rebuilt.join("Contents/Resources/ShaderCache")).unwrap();
        assert_eq!(
            copy.standalone_requests(),
            profile.bundle.standalone_requests()
        );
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

fn sm13_pair(dir: &Path) -> PathBuf {
    use dxil_metal::pso_manifest::{
        sm13::{StageRequest, VertexFetch},
        Sm13Recipe,
    };
    let recipes = dir.join("pairs");
    let stage = |words: &[u32]| {
        let bytes: Vec<u8> = words.iter().copied().flat_map(u32::to_le_bytes).collect();
        let hash = hash128(&bytes);
        write_atomic_once(&blob_path(&recipes, hash), &bytes).unwrap();
        StageRequest {
            hash,
            optimize: true,
        }
    };
    let pair = Sm13Recipe {
        // vs_1_1 mov oPos, v0 and ps_1_1 mov r0, c0
        vs: stage(&[0xfffe0101, 1, 0xc00f0000, 0x90e40000, 0xffff]),
        ps: stage(&[0xffff0101, 1, 0x800f0000, 0xa0e40000, 0xffff]),
        attributes: vec![VertexFetch {
            register: 0,
            stream: 0,
            offset: 0,
            format: 3,
            stride: 16,
        }],
        target_format: 21,
        write_mask: 15,
        blend: None,
    };
    fs::write(
        recipes.join("records.p2m"),
        encode_framed_payload(&pair.payload()),
    )
    .unwrap();
    recipes
}

fn add_gl_programs(recipes: &Path) {
    use dxil_metal::pso_manifest::{OpenGlRecipe, OpenGlStage};
    use std::io::Write;
    let stage = |source: &str| {
        let source_hash = hash128(source.as_bytes());
        write_atomic_once(&blob_path(recipes, source_hash), source.as_bytes()).unwrap();
        OpenGlStage {
            source_hash,
            optimize: true,
        }
    };
    let draw = OpenGlRecipe::Graphics {
        vertex: stage(GL_VERTEX),
        fragment: stage("#version 450 core\nlayout(location=0) out vec4 color;\nvoid main() { color = vec4(1); }\n"),
    };
    let compute = OpenGlRecipe::Compute {
        compute: stage("#version 430\nlayout(local_size_x=4) in;\nlayout(std430,binding=0) buffer Data { uint value[]; } buf;\nvoid main() { buf.value[gl_GlobalInvocationID.x] = 23u; }\n"),
    };
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(recipes.join("records.p2m"))
        .unwrap();
    for state in [draw, compute] {
        let payload = encode_recipe(&PsoRecipe::OpenGl {
            state: Box::new(state),
        });
        file.write_all(&encode_framed_payload(&payload)).unwrap();
    }
}

#[test]
#[ignore = "requires Xcode Metal tools and a Metal 4 device"]
fn package_opengl_links_without_standalone_capture() {
    let tmp = make_temp_dir("gl-links");
    let dir = &tmp.0;
    fs::create_dir(dir.join("Game")).unwrap();
    let pe = dir.join("Game/ColdTest.exe");
    fs::write(&pe, build_synthetic_pe32plus()).unwrap();
    let recipes = dir.join("programs");
    add_gl_programs(&recipes);
    let app = dir.join("Programs.app");
    run(factory(dir, "native")
        .arg("steam-convert")
        .arg(pe)
        .args(["--precompiled-shaders", "--pso-manifest"])
        .arg(&recipes)
        .arg("--out")
        .arg(&app));
    let root = app.join("Contents/Resources/ShaderCache");
    let profile = Bundle::verify_for(&root, Platform::MacOS).unwrap();
    assert_eq!((profile.bundle.requests, profile.bundle.recipes), (0, 2));
    assert_eq!(profile.producers["naga"], 3);
    let index = fs::read_to_string(root.join("precompiled.tsv")).unwrap();
    let row = index.lines().find(|line| line.ends_with("\tnaga")).unwrap();
    fs::remove_file(root.join(row.split('\t').nth(2).unwrap())).unwrap();
    let err = profile.bundle.seal().unwrap_err();
    assert!(err.to_string().contains("OpenGL recipe"), "{err}");
}

#[test]
#[ignore = "requires Xcode Metal tools and a Metal 4 device"]
fn package_sm13_pair_without_standalone_capture() {
    let tmp = make_temp_dir("sm13-pair");
    let dir = &tmp.0;
    fs::create_dir(dir.join("Game")).unwrap();
    let pe = dir.join("Game/ColdTest.exe");
    fs::write(&pe, build_synthetic_pe32plus()).unwrap();
    let recipes = sm13_pair(dir);
    let app = dir.join("Pair.app");
    run(factory(dir, "native")
        .arg("steam-convert")
        .arg(pe)
        .args(["--precompiled-shaders", "--pso-manifest"])
        .arg(recipes)
        .arg("--out")
        .arg(&app));
    let root = app.join("Contents/Resources/ShaderCache");
    let profile = Bundle::verify_for(&root, Platform::MacOS).unwrap();
    assert_eq!((profile.bundle.requests, profile.bundle.recipes), (0, 1));
    assert_eq!(profile.producers["native-sm1-3"], 2);
    assert!(!root.join("fxc").exists());
    let index = fs::read_to_string(root.join("precompiled.tsv")).unwrap();
    let row = index
        .lines()
        .find(|line| line.ends_with("\tnative-sm1-3"))
        .unwrap();
    fs::remove_file(root.join(row.split('\t').nth(2).unwrap())).unwrap();
    let err = profile.bundle.seal().unwrap_err();
    assert!(err.to_string().contains("SM1–3 recipe"), "{err}");
}

#[test]
#[ignore = "also requires MSC and DXILConv on the build Mac"]
fn package_mixed_and_replay() {
    mac_package("prefer-native");
}

#[test]
#[ignore = "requires iOS Rust target, SDK, Xcode Metal tools and the host runner"]
fn package_ios_from_mac_capture() {
    let tmp = make_temp_dir("mobile-capture");
    let dir = &tmp.0;
    capture(dir, false);
    let cache = dir.join("ShaderCache");
    fs::create_dir_all(cache.join("pso")).unwrap();
    fs::rename(dir.join("requests"), cache.join("manifest")).unwrap();
    fs::rename(dir.join("recipes"), cache.join("pso/pso_manifest")).unwrap();
    let app = dir.join("Mobile.app");
    run(factory(dir, "native")
        .env_remove("PORT_SHADER_COMPILER")
        .args(["ios-bundle", "--debug", "--allow-adhoc", "--from-mac-capture"])
        .arg(&cache)
        .args(["--gpu-family", "apple7", "--profile", "balanced"])
        .arg(dir.join("Game/ColdTest.exe"))
        .arg("--out")
        .arg(&app));
    run(factory(dir, "native").args(["ios-verify", "--allow-adhoc"]).arg(&app));
    let report = Bundle::verify_for(&app.join("ShaderCache"), Platform::Ios).unwrap();
    assert_eq!(report.bundle.gpu_family, 1007);
    assert_eq!((report.bundle.requests, report.bundle.recipes), (3, 1));
    assert_eq!(report.producers["native-dxbc"], 1);
}

#[test]
#[ignore = "requires both iOS Rust targets, SDKs, Xcode Metal tools and the host runner"]
fn package_ios_for_device_and_simulator() {
    let tmp = make_temp_dir("precompiled-ios");
    let dir = &tmp.0;
    capture(dir, false);
    let pairs = sm13_pair(dir);
    add_gl_programs(&pairs);
    for (target, platform) in [("device", Platform::Ios), ("sim", Platform::IosSimulator)] {
        let only = dir.join(format!("pair-{target}.app"));
        run(factory(dir, "native")
            .args(["ios-bundle", "--allow-adhoc"])
            .arg(dir.join("Game/ColdTest.exe"))
            .args([
                "--target",
                target,
                "--deployment-target",
                "26.0",
                "--xcode-project",
                "--pso-manifest",
            ])
            .arg(&pairs)
            .arg("--out")
            .arg(&only));
        let project = fs::read_to_string(dir.join("GameHost.project.yml")).unwrap();
        let plist = only.canonicalize().unwrap().join("Info.plist");
        assert!(project.contains(&format!("INFOPLIST_FILE: \"{}\"", plist.display())));
        let pair = Bundle::verify_for(&only.join("ShaderCache"), platform).unwrap();
        assert_eq!((pair.bundle.requests, pair.bundle.recipes), (0, 3));
        assert_eq!(pair.bundle.gpu_family, 0);
        assert!(!pair.bundle.root.join("manifest").exists());
        assert_eq!(pair.producers["native-sm1-3"], 2);
        assert_eq!(pair.producers["naga"], 3);
        let app = dir.join(format!("{target}.app"));
        run(factory(dir, "native")
            .args(["ios-bundle", "--allow-adhoc"])
            .arg(dir.join("Game/ColdTest.exe"))
            .args([
                "--target",
                target,
                "--deployment-target",
                "26.0",
                "--shader-manifest",
            ])
            .arg(dir.join("requests"))
            .arg("--pso-manifest")
            .arg(&pairs)
            .arg("--out")
            .arg(&app));
        run(factory(dir, "native").args(["ios-verify", "--allow-adhoc"]).arg(&app));
        let report = Bundle::verify_for(&app.join("ShaderCache"), platform).unwrap();
        assert_eq!(report.producers["native-dxbc"], 1);
        assert_eq!(report.producers["native-sm1-3"], 2);
        assert_eq!(report.producers["naga"], 3);
        assert_eq!(report.bundle.standalone_requests(), 3);
        assert_eq!(report.bundle.recipes, 3);
        assert_ne!(report.bundle.gpu_family, 0);
        let imported = dir.join(format!("imported-{target}.ipa"));
        run(factory(dir, "native")
            .args(["ios-bundle", "--allow-adhoc"])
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
        run(factory(dir, "native").args(["ios-verify", "--allow-adhoc"]).arg(&imported));
        let wrong = dir.join("wrong.app");
        fails(
            factory(dir, "native")
                .args(["ios-bundle", "--allow-adhoc"])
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

        // Moving the right libraries into another syntactically valid
        // namespace must fail even during a fresh seal of the copied files.
        let mut moved = report.bundle;
        let other = "pf2-native-00000000000000000000000000000000";
        fs::rename(moved.root.join(&moved.namespace), moved.root.join(other)).unwrap();
        moved.namespace = other.into();
        let err = moved.seal_for(platform, "26.0").unwrap_err();
        assert!(err.to_string().contains("recipe"), "{err}");
    }
}
