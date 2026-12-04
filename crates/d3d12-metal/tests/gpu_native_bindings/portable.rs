//! Exercise the same descriptor checks from the packaged inventory alone.
use dxil_metal::{
    manifest::Manifest, precompiled, pso_manifest::export_portable_manifests, CompileOptions,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn contents(root: &Path) -> PathBuf {
    root.join("Fixture.app/Contents")
}

pub(super) fn player(root: &Path) -> PathBuf {
    contents(root).join("MacOS/player")
}

pub(super) fn verify(root: &Path) {
    precompiled::Bundle::verify(&contents(root).join("Resources/ShaderCache")).unwrap();
}

// Build only on the producer, while the offline Metal toolchain is available.
pub(super) fn utility(root: &Path) {
    let cache = contents(root).join("Resources/ShaderCache");
    fs::create_dir_all(&cache).unwrap();
    let rtz = dxil_metal::pso_cache::rtz_fp_conversion_enabled();
    let mut target = dxil_metal::native::native_target().unwrap();
    // Match the macOS exporter on current tools. The same source also
    // supports the native Metal 4.0 target on older, non-RTZ builds.
    if rtz || dxil_metal::spirv_metal::metal_toolchain_supports_4_1() {
        target.msl = dxil_metal::spirv_metal::MslCompileOptions::metal41(rtz);
    }
    eprintln!(
        "sealed utility library uses {}, rtz={rtz}",
        target.msl.std_version
    );
    let library = dxil_metal::spirv_metal::compile_msl_to_metallib_for_target(
        &d3d12_metal::metal::clear::bundled_source(),
        target,
    )
    .unwrap();
    fs::write(cache.join(precompiled::utility_library(rtz)), library).unwrap();
}

// Copy the recipe inputs and move the exact library namespace out of the
// loose cache. The player builds its own destination-specific pipelines.
pub(super) fn prepare(root: &Path, cmd: &mut Command) {
    let resources = contents(root).join("Resources");
    let cache = resources.join("ShaderCache");
    fs::write(
        resources.join("game.toml"),
        "name = \"descriptor fixture\"\n",
    )
    .unwrap();
    let namespace = fs::read_to_string(root.join("namespace")).unwrap();
    fs::rename(
        root.join("shaders").join(&namespace),
        cache.join(&namespace),
    )
    .unwrap();
    let exported =
        export_portable_manifests(&[root.join("recipes")], &cache.join(precompiled::RECIPES))
            .unwrap();
    assert_eq!(exported.recipes_skipped_missing_blobs, 0);
    assert!(exported.recipes_written > 0);
    let (requests, _) =
        Manifest::export_portable(&[root.join("requests")], &cache.join("manifest")).unwrap();
    assert!(requests > 0);
    precompiled::Bundle {
        root: cache,
        namespace,
        gpu_family: CompileOptions::default().min_gpu_family as u32,
        moltenvk: false,
        requests,
        recipes: exported.recipes_written,
    }
    .seal()
    .unwrap();

    let exe = player(root);
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::copy(env::current_exe().unwrap(), exe).unwrap();
    let home = root.join("player-home");
    fs::create_dir(&home).unwrap();
    let tools = root.join("no-tools");
    fs::create_dir(&tools).unwrap();
    cmd.env_remove("PORT_SHADER_COMPILER")
        .env_remove("PORT_SHADER_BACKEND")
        .env("PATH", tools)
        .env("HOME", home)
        .env("PORT_TEST_SEALED_PLAYER", "1");
}

pub(super) fn activate() {
    if env::var_os("PORT_TEST_SEALED_PLAYER").is_none() {
        return;
    }
    precompiled::activate_for_executable(&env::current_exe().unwrap()).unwrap();
    let bundle = precompiled::active().unwrap();
    assert_eq!(env::var("PORT_SHADER_BACKEND").unwrap(), "cache-only");
    // Exercise registration from the verified inventory alone in this
    // isolated child, before creating any Metal objects or shader workers.
    for key in [
        "PORT_SHADER_COMPILER",
        "PORT_SHADER_FINGERPRINT",
        "AW2_SHADER_FINGERPRINT",
    ] {
        env::remove_var(key);
    }
    eprintln!(
        "using sealed native inventory, {} requests, {} recipes",
        bundle.requests, bundle.recipes
    );
}
