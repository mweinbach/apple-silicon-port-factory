//! Capture real lazy-ICB recipes, seal only portable inputs, then prepare
//! and reopen the device archive in two different cache-only processes.
use super::*;
use d3d12_metal::metal::{clear, indirect, indirect_icb};
use dxil_metal::{
    native::native_target,
    precompiled::{self, Bundle},
    pso_cache::{rtz_fp_conversion_enabled, run_archive_only},
    pso_manifest::export_portable_manifests,
    spirv_metal::compile_msl_to_metallib_for_target,
};
use std::fs;

fn seal(bundle: &Bundle, source: String) {
    let rtz = rtz_fp_conversion_enabled();
    let mut target = native_target().unwrap();
    target.msl.std_version = "metal4.1";
    target.msl.rtz_fp_conversion = rtz;
    let bytes = compile_msl_to_metallib_for_target(&source, target).unwrap();
    fs::write(bundle.root.join(precompiled::utility_library(rtz)), bytes).unwrap();
    bundle.seal().unwrap();
}

pub(super) fn exercise(dir: &Path, ns: &str) {
    fs::write(dir.join("game.toml"), "name = \"Ordered test\"\n").unwrap();
    let root = dir.join("shaders");
    let export =
        export_portable_manifests(&[dir.join("recorded")], &root.join(precompiled::RECIPES))
            .unwrap();
    assert_eq!(
        export.recipes_written, 3,
        "two primary PSOs and one lazy ICB variant"
    );
    let bundle = Bundle {
        root,
        namespace: ns.to_owned(),
        gpu_family: CompileOptions::default().min_gpu_family as u32,
        moltenvk: false,
        requests: 0,
        recipes: 3,
    };
    let run = |mode| child(dir, mode, "native", Some(ns));
    let source = clear::bundled_source();
    seal(&bundle, source.clone());
    run("ordered-routes-prepare");
    run("ordered-routes");
    Bundle::verify(&bundle.root).unwrap();

    // A renamed entry leaves the remaining real functions intact. Even the
    // cold path must diagnose the missing member of this partial export.
    seal(
        &bundle,
        source.replace("aw2_ei_icb_vs_v2(", "renamed_entry("),
    );
    run("ordered-routes-partial");
    seal(&bundle, clear::source());
    run("ordered-routes-legacy");
}

pub(super) fn activate(dir: &Path) {
    precompiled::activate_for_replay(&dir.join("shaders"), Some(&dir.join("player"))).unwrap();
    assert_eq!(
        ShaderPipeline::global().unwrap().backend(),
        BackendKind::CacheOnly
    );
}

pub(super) fn utilities() -> u64 {
    let compute = clear::prewarm_compute_variants().unwrap();
    eprintln!("prepared {compute} compute utilities");
    compute as u64
}

pub(super) fn prepare(dir: &Path) {
    activate(dir);
    let cache = pipeline::pso_cache().unwrap();
    // No device archive travels in this inventory. A strict miss must not
    // poison the once-per-process handle used by real destination prewarm.
    let miss = run_archive_only(indirect::kernel).err().unwrap();
    assert!(miss.contains("archive-only cache miss"), "{miss}");
    assert_eq!(cache.stats().compiles, 0);
    let count = utilities();
    let recipes = dir.join("shaders").join(precompiled::RECIPES);
    let report = prewarm_into_cache(cache, &[recipes], 1).unwrap();
    assert_eq!(
        report.tier1_new_compiles + report.tier1_failed + report.pso_failed,
        0
    );
    assert_eq!(report.pso_new_compiles, 3);
    assert_eq!(cache.stats().compiles, count + 3);
    cache.flush().unwrap();
}

pub(super) fn compatibility(dir: &Path, legacy: bool) {
    activate(dir);
    let cache = pipeline::pso_cache().unwrap();
    if legacy {
        let error = run_archive_only(indirect::kernel).err().unwrap();
        assert!(
            error.contains("requires bundled indirect kernels"),
            "{error}"
        );
        assert_eq!(cache.stats().compiles, 0);
        // Strict failure must leave the ordinary legacy source path usable.
        indirect::kernel().unwrap();
        indirect_icb::expander(&[R32_UINT], 1).unwrap();
        assert_eq!(cache.stats().compiles, 2);
        eprintln!("legacy utility set declined strict lookup and built locally on demand");
    } else {
        let error = indirect::kernel().err().unwrap();
        assert!(
            error.contains("incomplete indirect utility library, missing aw2_ei_icb_vs_v2"),
            "{error}"
        );
        assert_eq!(cache.stats().compiles, 0);
        eprintln!("rejected partial export as expected, {error}");
    }
    assert_no_converters();
}

#[test]
#[ignore = "requires a supplied v1 inventory with the original clear utility set"]
fn recorded_v1_utilities() {
    use std::env;
    let manifest = std::path::PathBuf::from(env::var_os("PORT_TEST_GRAPHICS_MANIFEST").unwrap());
    let root = manifest.parent().unwrap().parent().unwrap();
    assert!(fs::read_to_string(root.join(precompiled::INDEX))
        .unwrap()
        .starts_with("port-precompiled-v1\t"));
    let original = Bundle::verify(root).unwrap();
    let file = original.utility_path().expect("v1 utility file");
    const CHILD: &str = "PF_ORDERED_V1_PLAYER";
    if let Some(player) = env::var_os(CHILD) {
        let mode = env::var("PF_ORDERED_V1_MODE").unwrap();
        let activate = precompiled::activate_for_replay(root, Some(Path::new(&player)));
        if mode == "wrong-pin" {
            let e = activate.unwrap_err();
            assert!(e.to_string().contains("namespace disagree"), "{e}");
            assert!(precompiled::active().is_none());
            eprintln!("rejected mismatched launcher namespace");
            return;
        }
        activate.unwrap();
        let shaders = ShaderPipeline::global().unwrap();
        assert_eq!(shaders.backend(), BackendKind::CacheOnly);
        assert_eq!(shaders.policy(), CompilerPolicy::Msc);
        assert_eq!(shaders.converter_fingerprint(), original.namespace);
        assert_eq!(
            dxil_metal::pso_cache::utility_library_path().unwrap(),
            file.canonicalize().unwrap()
        );
        let cache = pipeline::pso_cache().unwrap();
        let n = if mode == "warm" {
            let n = run_archive_only(clear::prewarm_compute_variants).unwrap();
            assert_eq!(cache.stats().archive_hits, n as u64);
            assert_eq!(cache.stats().compiles, 0);
            n
        } else {
            let n = clear::prewarm_compute_variants().unwrap();
            assert_eq!(cache.stats().compiles, n as u64);
            cache.flush().unwrap().expect("device archive");
            n
        };
        assert_eq!(n, 68, "original utility descriptors only");
        let before = cache.stats().compiles;
        let e = run_archive_only(indirect::kernel)
            .err()
            .expect("no bundled expander");
        assert!(e.contains("requires bundled indirect kernels"), "{e}");
        assert_eq!(cache.stats().compiles, before);
        if mode == "cold" {
            indirect::kernel().unwrap();
            indirect_icb::expander(&[], 1).unwrap();
            assert_eq!(cache.stats().compiles, before + 2);
        }
        assert_eq!(shaders.stats().compiles, 0);
        assert_no_converters();
        eprintln!(
            "v1 {mode}, namespace {}, {n} utility descriptors, {:?}",
            original.namespace,
            cache.stats()
        );
        return;
    }
    let dir = env::temp_dir().join(format!("pf-ordered-v1-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for mode in ["wrong-pin", "cold", "warm"] {
        let pin = if mode == "wrong-pin" {
            "different"
        } else {
            &original.namespace
        };
        assert!(
            Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "ordered_routes::bundle::recorded_v1_utilities",
                    "--ignored",
                    "--test-threads=1",
                    "--nocapture"
                ])
                .env(CHILD, &dir)
                .env("PF_ORDERED_V1_MODE", mode)
                .env("PORT_REQUIRED_SHADER_NAMESPACE", pin)
                .env("PORT_SHADER_COMPILER", "msc")
                .env("MTL_DEBUG_LAYER", "1")
                .env_remove("MTL_SHADER_VALIDATION")
                .env("HOME", &dir)
                .env("PATH", dir.join("absent"))
                .status()
                .unwrap()
                .success(),
            "{mode}"
        );
    }
    Bundle::verify(root).unwrap();
    fs::remove_dir_all(dir).unwrap();
}
