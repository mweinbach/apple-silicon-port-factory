//! The captured recipes all defer ICB creation. Measure actual demand for
//! those extra variants separately. Also replay the untouched v1 inventory.
use super::*;
use dxil_metal::precompiled::{self, Bundle};

#[path = "../../../crates/d3d12-metal/tests/common/converters.rs"]
mod converters;

const ROOT: &str = "PF_ROUTED_INVENTORY";
const WARM: &str = "PF_ROUTED_DEVICE_WARM";

pub(crate) fn player(dir: &Path) -> bool {
    let Some(root) = env::var_os(ROOT) else {
        return false;
    };
    let root = Path::new(&root);
    precompiled::activate_for_replay(root, Some(&dir.join("device"))).unwrap();
    let shaders = ShaderPipeline::global().unwrap();
    assert_eq!(shaders.backend(), BackendKind::CacheOnly);
    assert_eq!(
        shaders.converter_fingerprint(),
        env::var("PORT_REQUIRED_SHADER_NAMESPACE").unwrap()
    );
    let cache = pipeline::pso_cache().unwrap();
    let manifest = PortablePsoManifest::load(root.join(precompiled::RECIPES)).unwrap();
    let (selection, expected) = if shaders.policy() == dxil_metal::CompilerPolicy::Native {
        // Three captured primaries, three additional ICB-enabled variants,
        // and one shared GPU command expansion descriptor.
        (Selection::Counted, 7)
    } else {
        (Selection::Routed, 3)
    };
    let warm = env::var(WARM).unwrap() == "1";
    if warm {
        dxil_metal::pso_cache::run_archive_only(|| run(&manifest, selection));
        assert_eq!(cache.stats().compiles, 0);
        assert_eq!(cache.stats().archive_hits, expected);
    } else {
        run(&manifest, selection);
        assert_eq!(cache.stats().compiles, expected);
        cache.flush().unwrap().expect("device archive");
    }
    assert_eq!(shaders.stats().compiles, 0);
    assert_eq!(shaders.stats().disk_hits, 3);
    converters::assert_no_converters();
    eprintln!(
        "activated {:?}, warm={warm}, {} shader hits, {:?}",
        shaders.policy(),
        shaders.stats().disk_hits,
        cache.stats()
    );
    true
}

fn replay(cmd: &mut Command, dir: &Path, bundle: &Bundle) {
    cmd.env(ROOT, &bundle.root)
        .env("PORT_REQUIRED_SHADER_NAMESPACE", &bundle.namespace)
        .env("PORT_ENC_STATS", "1")
        .env("PORT_EI_ICB", "1")
        .env("PORT_EI_INPASS", "1")
        .env("MTL_DEBUG_LAYER", "1")
        .env_remove("MTL_SHADER_VALIDATION")
        .env("HOME", dir)
        .env("PATH", dir.join("absent"));
    for warm in ["0", "1"] {
        assert!(cmd.env(WARM, warm).status().unwrap().success());
    }
    Bundle::verify(&bundle.root).unwrap();
}

pub(crate) fn demand(dir: &Path, cmd: &mut Command) {
    use dxil_metal::{
        native::native_target, pso_cache::rtz_fp_conversion_enabled,
        spirv_metal::compile_msl_to_metallib_for_target,
    };
    let root = dir.join("shaders");
    fs::write(dir.join("game.toml"), "name = \"Ordered test\"\n").unwrap();
    let recipes = root.join(precompiled::RECIPES);
    fs::create_dir_all(recipes.parent().unwrap()).unwrap();
    fs::rename(dir.join("recipes"), &recipes).unwrap();
    let rtz = rtz_fp_conversion_enabled();
    let mut target = native_target().unwrap();
    target.msl.std_version = "metal4.1";
    target.msl.rtz_fp_conversion = rtz;
    let source = d3d12_metal::metal::clear::bundled_source();
    let lib = compile_msl_to_metallib_for_target(&source, target).unwrap();
    fs::write(root.join(precompiled::utility_library(rtz)), lib).unwrap();
    let bundle = Bundle {
        root,
        namespace: fs::read_to_string(dir.join("namespace")).unwrap(),
        gpu_family: dxil_metal::CompileOptions::default().min_gpu_family as u32,
        moltenvk: false,
        requests: 0,
        recipes: KEYS.len(),
    };
    bundle.seal().unwrap();
    replay(cmd, dir, &bundle);
}

pub(super) fn legacy() {
    const DIR: &str = "PF_ROUTED_V1_DIR";
    if let Some(dir) = env::var_os(DIR) {
        assert!(player(Path::new(&dir)));
        return;
    }
    let manifest = std::path::PathBuf::from(env::var_os("PORT_TEST_GRAPHICS_MANIFEST").unwrap());
    let root = manifest.parent().unwrap().parent().unwrap();
    assert!(fs::read_to_string(root.join(precompiled::INDEX))
        .unwrap()
        .starts_with("port-precompiled-v1\t"));
    let bundle = Bundle::verify(root).unwrap();
    let dir = env::temp_dir().join(format!("pf-routed-v1-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "routing::original_routed_v1",
        "--ignored",
        "--test-threads=1",
        "--nocapture",
    ])
    .env(DIR, &dir)
    .env("PORT_SHADER_COMPILER", "msc");
    replay(&mut cmd, &dir, &bundle);
    fs::remove_dir_all(dir).unwrap();
}
