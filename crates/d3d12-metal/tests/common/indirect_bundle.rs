//! Seal captured graphics or mesh recipes with their actual utility library.
use dxil_metal::{
    native::native_target,
    precompiled::{self, Bundle},
    pso_cache::rtz_fp_conversion_enabled,
    pso_manifest::export_portable_manifests,
    spirv_metal::compile_msl_to_metallib_for_target,
    CompileOptions,
};
use std::{fs, path::Path};

pub fn export(dir: &Path, ns: &str, recipes: usize) -> Bundle {
    fs::write(dir.join("game.toml"), "name = \"Indirect test\"\n").unwrap();
    let root = dir.join("shaders");
    let export =
        export_portable_manifests(&[dir.join("recorded")], &root.join(precompiled::RECIPES))
            .unwrap();
    assert_eq!(export.recipes_written, recipes);
    Bundle {
        root,
        namespace: ns.to_owned(),
        gpu_family: CompileOptions::default().min_gpu_family as u32,
        moltenvk: false,
        requests: 0,
        recipes,
    }
}

pub fn seal(bundle: &Bundle, source: &str) {
    let rtz = rtz_fp_conversion_enabled();
    let mut target = native_target().unwrap();
    target.msl.std_version = "metal4.1";
    target.msl.rtz_fp_conversion = rtz;
    let bytes = compile_msl_to_metallib_for_target(source, target).unwrap();
    fs::write(bundle.root.join(precompiled::utility_library(rtz)), bytes).unwrap();
    bundle.seal().unwrap();
}
