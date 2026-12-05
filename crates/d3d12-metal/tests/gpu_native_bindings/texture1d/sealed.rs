//! Check actual v2 inventory activation independently of the ordinary
//! fingerprint-only cache tests. No builder archive is supplied to the player.
use super::*;
use d3d12_metal::metal::{clear, pipeline::pso_cache, pso_manifest};
use dxil_metal::{
    manifest::Manifest, native::native_target, precompiled, pso_cache::rtz_fp_conversion_enabled,
    pso_manifest::export_portable_manifests, spirv_metal::compile_msl_to_metallib_for_target,
    CompileOptions,
};
use std::path::Path;

fn seal(root: &Path, cache: &Path, recipe_count: usize, request_count: usize) {
    fs::write(root.join("game.toml"), "name = \"1D test\"\n").unwrap();
    let recipes =
        export_portable_manifests(&[root.join("recipes")], &cache.join(precompiled::RECIPES))
            .unwrap();
    assert_eq!(recipes.recipes_written, recipe_count);
    let (requests, _) =
        Manifest::export_portable(&[root.join("requests")], &cache.join("manifest")).unwrap();
    assert_eq!(requests, request_count);
    let rtz = rtz_fp_conversion_enabled();
    let mut target = native_target().unwrap();
    target.msl.std_version = "metal4.1";
    target.msl.rtz_fp_conversion = rtz;
    let utility = compile_msl_to_metallib_for_target(&clear::bundled_source(), target).unwrap();
    fs::write(cache.join(precompiled::utility_library(rtz)), utility).unwrap();
    let bundle = precompiled::Bundle {
        root: cache.to_owned(),
        namespace: ShaderPipeline::global()
            .unwrap()
            .converter_fingerprint()
            .to_owned(),
        gpu_family: CompileOptions::default().min_gpu_family as u32,
        moltenvk: false,
        requests,
        recipes: recipe_count,
    };
    bundle.seal().unwrap();
}

#[test]
#[ignore = "requires Metal 4 and the offline macOS Metal compiler to build the sealed utilities"]
fn reload() {
    replay("texture1d::sealed::reload", run, 4, 5);
}

#[test]
#[ignore = "requires Metal 4 and the offline macOS Metal compiler to build the sealed utilities"]
fn heap_lines() {
    replay("texture1d::sealed::heap_lines", heap::run, 2, 3);
}

fn replay(test: &str, exercise: fn(&Queue), recipes: usize, requests: usize) {
    const CHILD: &str = "PORT_TEST_LINE_BUNDLE";
    if let Some(root) = env::var_os(CHILD) {
        let root = Path::new(&root);
        let cache = root.join("ShaderCache");
        let player = env::var_os("PORT_TEST_LINE_PLAYER").is_some();
        if player {
            precompiled::activate_for_replay(&cache, Some(&root.join("player"))).unwrap();
            let report = pso_manifest::prewarm_into_cache(
                pso_cache().unwrap(),
                &[cache.join(precompiled::RECIPES)],
                1,
            )
            .unwrap();
            assert_eq!(
                (
                    report.pso_total,
                    report.pso_failed,
                    report.pso_new_compiles,
                    report.tier1_new_compiles
                ),
                (recipes, 0, recipes, 0)
            );
            eprintln!(
                "built {recipes} destination pipelines on {}",
                report.device_identity
            );
        }
        let q = Queue::new(ListType::Direct, "sealed native 1D").unwrap();
        exercise(&q);
        converters::assert_no_converters();
        let stats = ShaderPipeline::global().unwrap().stats();
        eprintln!(
            "sealed player={player}, {} conversions, {} disk hits",
            stats.compiles, stats.disk_hits
        );
        if player {
            assert_eq!(stats.compiles, 0);
            assert!(stats.disk_hits >= requests as u64);
            precompiled::Bundle::verify(&cache).unwrap();
        } else {
            assert!(stats.compiles >= requests as u64);
            seal(root, &cache, recipes, requests);
        }
        return;
    }
    let root = private_root();
    for player in [false, true] {
        let mut cmd = test_child(test);
        cmd.env(CHILD, &root)
            .env_remove("PORT_TEST_LINE_PLAYER")
            .env("METAL_IRCONVERTER_DYLIB", root.join("absent.dylib"));
        if player {
            let empty = root.join("empty");
            fs::create_dir(&empty).unwrap();
            cmd.env("PORT_TEST_LINE_PLAYER", "1")
                .env("HOME", &empty)
                .env("PATH", &empty);
        } else {
            cmd.env("PORT_SHADER_COMPILER", "native")
                .env("PORT_SHADER_BACKEND", "inprocess")
                .env("PORT_SHADER_CACHE", root.join("ShaderCache"))
                .env("PORT_PSO_CACHE", root.join("builder"))
                .env("PORT_SHADER_MANIFEST", root.join("requests"))
                .env("PORT_PSO_MANIFEST", root.join("recipes"));
        }
        assert!(
            cmd.status().unwrap().success(),
            "player={player} root={root:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}
