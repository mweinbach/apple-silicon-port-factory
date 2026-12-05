//! Standalone program packaging. The separately tested Vulkan bridge consumes
//! pipeline captures with driver metadata instead.
use dxil_metal::{
    spirv_metal::sample_vulkan_compute_spirv,
    vulkan_shader::program::FunctionKind,
    vulkan_store::{
        digest,
        programs::{self, Inventory, Package},
    },
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "vk-program-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn command(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_vulkan-program"));
    cmd.current_dir(root);
    cmd
}

fn run(cmd: &mut Command) -> Value {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn reject(cmd: &mut Command, diagnostic: &str) {
    let out = cmd.output().unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && out.stdout.is_empty() && error.contains(diagnostic),
        "{cmd:?}: {error}"
    );
}

fn player(root: &Path) -> Command {
    let mut cmd = command(root);
    cmd.env_clear()
        .env("HOME", root)
        .env("PATH", "/absent")
        .env("PORT_SHADER_BACKEND", "cache-only")
        .args(["verify", "store"]);
    cmd
}

#[test]
fn original_identity_and_ambiguous_requests_fail_before_sdk_discovery() {
    let temp = Temp::new();
    let root = &temp.0;
    let bytes = sample_vulkan_compute_spirv();
    let group = programs::single(&bytes).unwrap();
    let s = &group.stages[0];
    assert_eq!((s.model, s.entry.as_str()), (Some(5), "main"));
    assert_eq!(s.sha256, digest(&bytes));
    assert!(programs::single(&bytes[1..]).is_err());
    let mut swapped = bytes.clone();
    for w in swapped.chunks_exact_mut(4) {
        w.reverse();
    }
    let other = programs::single(&swapped).unwrap();
    assert_ne!(group, other);
    assert_eq!(other.stages[0].model, s.model);

    fs::write(root.join("test.spv"), bytes).unwrap();
    fs::write(
        root.join("groups.json"),
        serde_json::to_vec(&[&group, &group]).unwrap(),
    )
    .unwrap();
    let build = || {
        let mut cmd = command(root);
        cmd.env("PATH", "/absent").args([
            "build",
            "test.spv",
            "--out",
            "store",
            "--target",
            "macos-26.0",
        ]);
        cmd
    };
    reject(
        build().args(["--programs", "groups.json"]),
        "ambiguous program label",
    );
    reject(build().args(["--label", "other"]), "use --programs");
    reject(
        build().args(["--target-env", "spv1.5"]),
        "Vulkan validation environment",
    );
    reject(
        build().args(["--emit-msl", "store"]),
        "outside the program package",
    );
    reject(
        player(root).args(["--load", "--link"]),
        "unexpected verify option",
    );
    assert!(!root.join("store").exists());
}

fn validator() -> String {
    std::env::var("PORT_TEST_SPIRV_VAL").unwrap_or_else(|_| "spirv-val".into())
}

#[test]
#[ignore = "requires SPIRV-Tools"]
fn optimized_files_preserve_endianness_and_never_overwrite_inputs() {
    let temp = Temp::new();
    let root = &temp.0;
    let mut input = sample_vulkan_compute_spirv();
    let mut outputs = vec![];
    for (i, big) in [false, true].into_iter().enumerate() {
        if big {
            for w in input.chunks_exact_mut(4) {
                w.reverse();
            }
        }
        fs::write(root.join("input.spv"), &input).unwrap();
        let out = format!("out-{i}.spv");
        let optimize = |dest: &str| {
            let mut cmd = command(root);
            cmd.args([
                "optimize",
                "input.spv",
                "--out",
                dest,
                "--spirv-val",
                &validator(),
            ]);
            cmd
        };
        let report = run(&mut optimize(&out));
        let result = fs::read(root.join(&out)).unwrap();
        assert_eq!(report["big_endian"], big);
        assert_eq!(report["original_sha256"], digest(&input));
        assert_eq!(report["optimized_sha256"], digest(&result));
        assert_eq!(report["changed"], input != result);
        assert_eq!(&input[..4], &result[..4]);
        outputs.push(programs::words(&result).unwrap());
        assert!(!optimize("input.spv").output().unwrap().status.success());
        assert_eq!(fs::read(root.join("input.spv")).unwrap(), input);
        reject(optimize(&out).arg("--out").arg("other.spv"), "repeated");
        fs::write(root.join("input.spv"), &input[..16]).unwrap();
        reject(&mut optimize("other.spv"), "validation failed");
        assert!(!root.join("other.spv").exists());
    }
    assert_eq!(outputs[0], outputs[1]);
}

#[test]
#[ignore = "requires SPIRV-Tools and Xcode with macOS Metal tools"]
fn originals_are_validated_and_rebuilt_before_distribution() {
    let temp = Temp::new();
    let root = &temp.0;
    let bytes = sample_vulkan_compute_spirv();
    let g = programs::single(&bytes).unwrap();
    let mut second = g.clone();
    second.label = "second".into();
    fs::create_dir(root.join("modules")).unwrap();
    fs::write(root.join("modules/test.spv"), &bytes).unwrap();
    fs::write(
        root.join("list.json"),
        serde_json::to_vec(&[g.clone(), second.clone()]).unwrap(),
    )
    .unwrap();
    let build = || {
        let mut cmd = command(root);
        cmd.args([
            "build",
            "modules",
            "--programs",
            "list.json",
            "--target",
            "macos-26.0",
            "--out",
            "store",
            "--scalar-block-layout",
        ]);
        cmd
    };
    reject(
        build().args(["--spirv-val", "/absent/spirv-val"]),
        "starting",
    );
    reject(
        build().args(["--label", "missing"]),
        "missing program labels",
    );
    fs::write(root.join("bad.spv"), &bytes[..bytes.len() - 4]).unwrap();
    reject(
        command(root).args([
            "build",
            "bad.spv",
            "--target",
            "macos-26.0",
            "--out",
            "store",
            "--spirv-val",
            &validator(),
        ]),
        "SPIR-V validation failed",
    );
    assert!(!root.join("store").exists());
    let built = run(build().args(["--spirv-val", &validator(), "--emit-msl", "source"]));
    assert_eq!(
        built["inventory"]["validation"]["scalar_block_layout"],
        true
    );
    assert_eq!(built["distinct_originals"], 1);
    assert_eq!(built["distinct_libraries"], 1);
    reject(&mut build(), "new directory");
    let pkg = Package::open(&root.join("store")).unwrap();
    assert_eq!(pkg.id(), built["inventory_sha256"]);
    let (p, lib) = pkg.lookup(&g).unwrap();
    assert_eq!(lib, pkg.lookup(&second).unwrap().1);
    let msl = fs::read(root.join(format!("source/{}.metal", p.msl_sha256))).unwrap();
    assert_eq!(digest(&msl), p.msl_sha256);
    assert_eq!(digest(lib), p.metallib_sha256);
    assert_eq!(fs::read_dir(root.join("store")).unwrap().count(), 2);
    let reproduce = || {
        let mut cmd = command(root);
        cmd.args(["reproduce", "store", "modules", "--spirv-val", &validator()]);
        cmd
    };
    assert_eq!(run(&mut reproduce())["reproduced"], true);
    fs::remove_file(root.join("modules/test.spv")).unwrap();
    fs::remove_dir_all(root.join("source")).unwrap();
    reject(&mut reproduce(), "missing original");
    let checked = run(player(root).args(["--target", "macos-26.0", "--id", pkg.id()]));
    assert_eq!(checked["inventory"], built["inventory"]);
    assert_eq!(checked["reproduced"], false);
    assert_eq!(checked["loaded_programs"], 0);
    reject(
        player(root).args(["--target", "ios-26.0"]),
        "wrong Metal deployment",
    );
    reject(
        player(root).args(["--id", &"0".repeat(64)]),
        "wrong program inventory ID",
    );
    for i in 0..6 {
        let mut changed = g.clone();
        match i {
            0 => changed.label.push('x'),
            1 => changed.stages[0].sha256 = "0".repeat(64),
            2 => changed.stages[0].model = Some(4),
            3 => changed.stages[0].entry.push('x'),
            4 => changed.stages[0].specialization.push((0, 42)),
            _ => changed.stages.push(second.stages[0].clone()),
        }
        assert!(pkg.lookup(&changed).is_err());
    }
    let store = root.join("store");
    fs::write(store.join("extra"), []).unwrap();
    reject(&mut player(root), "unexpected files");
    fs::remove_file(store.join("extra")).unwrap();
    let file = store.join(format!("{}.metallib", p.metallib_sha256));
    fs::rename(&file, root.join("outside")).unwrap();
    std::os::unix::fs::symlink("../outside", &file).unwrap();
    reject(&mut player(root), "non-file");
    fs::remove_file(&file).unwrap();
    fs::write(&file, &lib[..lib.len() - 1]).unwrap();
    reject(&mut player(root), "checksum mismatch");
    // A resident verified package does not read the replacement file.
    assert_eq!(
        pkg.lookup(&g).unwrap().1,
        fs::read(root.join("outside")).unwrap()
    );
    fs::write(&file, lib).unwrap();

    // Give the lie a valid, freshly computed inventory digest. The actual
    // exported Metal symbol class must still agree, even without a device.
    let mut inv: Inventory = serde_json::from_value(built["inventory"].clone()).unwrap();
    inv.programs.get_mut("main").unwrap().functions[0].kind = FunctionKind::Fragment;
    let contents = serde_json::to_string(&inv).unwrap();
    let hash = digest(format!("{contents}\n").as_bytes());
    fs::write(
        store.join("programs.json"),
        format!("{{\"sha256\":\"{hash}\",\"inventory\":{contents}}}\n"),
    )
    .unwrap();
    reject(&mut player(root), "Metal exports disagree");
}

#[cfg(all(feature = "metal", target_os = "macos"))]
#[test]
#[ignore = "requires SPIRV-Tools, three Metal SDKs and a macOS Metal device"]
fn exact_offline_destinations_and_tool_free_device_link() {
    for target in ["macos-26.0", "ios-26.0", "ios-simulator-26.0"] {
        let temp = Temp::new();
        let root = &temp.0;
        fs::write(root.join("test.spv"), sample_vulkan_compute_spirv()).unwrap();
        let built = run(command(root).args([
            "build",
            "test.spv",
            "--out",
            "store",
            "--target",
            target,
            "--spirv-val",
            &validator(),
        ]));
        fs::remove_file(root.join("test.spv")).unwrap();
        let id = built["inventory_sha256"].as_str().unwrap();
        assert_eq!(
            run(player(root).args(["--target", target, "--id", id]))["inventory"],
            built["inventory"]
        );
        if target == "macos-26.0" {
            let loaded = run(player(root).arg("--load"));
            assert_eq!(loaded["loaded_programs"], 1);
            assert_eq!(loaded["linked_programs"], 0);
            let linked = run(player(root).arg("--link"));
            assert_eq!(linked["linked_programs"], 1);
            assert_eq!(linked["dispatched"], 0);
        } else {
            reject(player(root).arg("--load"), "cannot run on");
            reject(player(root).arg("--link"), "cannot run on");
        }
    }
}
