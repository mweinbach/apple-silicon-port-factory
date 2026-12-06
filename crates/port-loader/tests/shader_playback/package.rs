//! Stage a test player, sign locally and move the completed app. Use the
//! ordinary executable-relative activation path in each new guest process.
use dxil_metal::{
    precompiled::{utility_library, Bundle},
    pso_cache::rtz_fp_conversion_enabled,
    CompileOptions,
};
use port_factory::steam_library::compile_utility_library;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub struct Player {
    app: PathBuf,
    pub exe: PathBuf,
    pub cache: PathBuf,
}

fn codesign(app: &Path, args: &[&str]) {
    let out = Command::new("/usr/bin/codesign")
        .args(args)
        .arg(app)
        .output()
        .unwrap();
    assert!(out.status.success(), "codesign {args:?}: {out:?}");
}

impl Player {
    pub fn verify(&self) {
        codesign(&self.app, &["--verify", "--deep", "--strict"]);
    }
}

pub fn sign(
    base: &Path,
    cache: &Path,
    guest: &str,
    namespace: &str,
    requests: usize,
    recipes: usize,
) -> Player {
    let app = base.join("Draw.app");
    let contents = app.join("Contents");
    let exe = contents.join("MacOS/port-runner");
    let resources = contents.join("Resources");
    let root = resources.join("ShaderCache");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::create_dir_all(&resources).unwrap();
    fs::rename(cache, &root).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_port-runner"), &exe).unwrap();
    fs::write(
        contents.join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>port-runner</string>
<key>CFBundleIdentifier</key><string>test.port.draw</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>"#,
    )
    .unwrap();
    fs::write(
        resources.join("game.toml"),
        format!("[app]\nid = \"draw\"\nname = \"Draw\"\nexe = \"{guest}\"\n"),
    )
    .unwrap();
    let utilities = base.join("utilities");
    let rtz = rtz_fp_conversion_enabled();
    let name = utility_library(rtz);
    compile_utility_library(
        &utilities,
        &d3d12_metal::metal::clear::bundled_source(),
        rtz,
    )
    .unwrap();
    fs::copy(utilities.join(name), root.join(name)).unwrap();
    Bundle {
        root,
        namespace: namespace.to_owned(),
        gpu_family: CompileOptions::default().min_gpu_family as u32,
        moltenvk: false,
        requests,
        recipes,
    }
    .seal()
    .unwrap();
    codesign(&app, &["--force", "--sign", "-"]);
    let relocated = base.join("Relocated Draw.app");
    fs::rename(&app, &relocated).unwrap();
    let player = Player {
        exe: relocated.join("Contents/MacOS/port-runner"),
        cache: relocated.join("Contents/Resources/ShaderCache"),
        app: relocated,
    };
    player.verify();
    player
}
