//! Exercise the sealed inventory and real cache-only activation. Only
//! portable libraries and recipes cross from the builder to the reader.
use super::*;
use dxil_metal::{
    precompiled::{self, Bundle},
    pso_manifest::export_portable_manifests,
    spirv_metal::{MetalTarget, MetalToolchain},
    BackendKind, CompileOptions, CompilerPolicy,
};
use std::path::Path;

const ROOT: &str = "PORT_TEST_GATHER_ROOT";
const REPLAY: &str = "PORT_TEST_GATHER_REPLAY";

fn seal(dir: &Path, cache: &Path, pipe: &ShaderPipeline) {
    let export =
        export_portable_manifests(&[dir.join("recipes")], &cache.join(precompiled::RECIPES))
            .unwrap();
    assert!(export.recipes_written > 0);
    assert_eq!(export.recipes_skipped_missing_blobs, 0);
    let [major, minor, _] =
        precompiled::os_version(dxil_metal::compiler::DEFAULT_MIN_MACOS).unwrap();
    let rtz = dxil_metal::pso_cache::rtz_fp_conversion_enabled();
    let mut target = MetalTarget::macos(major, minor);
    target.msl.std_version = "metal4.1";
    target.msl.rtz_fp_conversion = rtz;
    let utility = MetalToolchain::discover(target)
        .unwrap()
        .compile(&d3d12_metal::metal::clear::bundled_source())
        .unwrap();
    fs::write(cache.join(precompiled::utility_library(rtz)), utility).unwrap();
    fs::write(dir.join("game.toml"), "name = \"Gather fixture\"\n").unwrap();
    Bundle {
        root: cache.to_owned(),
        namespace: pipe.converter_fingerprint().to_owned(),
        gpu_family: CompileOptions::default().min_gpu_family as u32,
        moltenvk: false,
        requests: 0, // This fixture captures whole PSO recipes only.
        recipes: export.recipes_written,
    }
    .seal()
    .unwrap();
}

fn child(dir: &Path) {
    let cache = dir.join("portable");
    let replay = env::var_os(REPLAY).is_some();
    if replay {
        precompiled::activate_for_replay(&cache, Some(&dir.join("reader"))).unwrap();
        assert_eq!(precompiled::active().unwrap().native_archives().count(), 0);
        // Even original DXIL and root signatures must come from the bundle.
        env::set_var(
            "PORT_TEST_GATHER_MANIFEST",
            cache.join(precompiled::RECIPES),
        );
    }
    let q = Queue::new(ListType::Direct, "portable gathers").unwrap();
    draw(&q);
    if env::var_os("PORT_TEST_GATHER_CASES").is_some() {
        capture::run(&q, ShaderProducer::NativeDxil);
    }
    q.wait_idle();
    let pipe = ShaderPipeline::global().unwrap();
    assert_eq!(pipe.policy(), CompilerPolicy::Native);
    let stats = pipe.stats();
    eprintln!(
        "gather {:?}, {} shader compiles, {} disk hits",
        pipe.backend(),
        stats.compiles,
        stats.disk_hits
    );
    if replay {
        assert_eq!(pipe.backend(), BackendKind::CacheOnly);
        assert_eq!(stats.compiles, 0);
        let verified = Bundle::verify_for(&cache, precompiled::Platform::MacOS).unwrap();
        assert_eq!(verified.producers.len(), 1);
        let libraries = verified.producers[ShaderProducer::NativeDxil.as_str()];
        assert!(libraries >= 2);
        assert_eq!(stats.disk_hits, libraries as u64);
    } else {
        assert!(stats.compiles >= 2);
        seal(dir, &cache, pipe);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the macOS Metal SDK"]
fn sealed_gathers() {
    if let Some(dir) = env::var_os(ROOT) {
        return child(Path::new(&dir));
    }
    let dir = env::temp_dir().join(format!(
        "gather-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    for replay in [false, true] {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "gather::portable::sealed_gathers",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(ROOT, &dir)
        .env_remove(REPLAY)
        .env("PORT_SHADER_COMPILER", "native")
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env("PORT_SHADER_CACHE", dir.join("portable"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_PSO_CACHE", dir.join("builder"))
        .env("PORT_PSO_MANIFEST", dir.join("recipes"))
        .env("PORT_SHADER_MANIFEST", "0")
        .env("METAL_IRCONVERTER_DYLIB", empty.join("absent.dylib"))
        .env_remove("PORT_REQUIRED_SHADER_NAMESPACE")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("AW2_SHADER_FINGERPRINT");
        if replay {
            cmd.env(REPLAY, "1").env("HOME", &empty).env("PATH", &empty);
        }
        let result = cmd.env("DYLD_PRINT_LIBRARIES", "1").output().unwrap();
        let log = String::from_utf8_lossy(&result.stderr);
        // Confirm dyld tracing worked, then check every image loaded, even
        // transiently. The builder uses the SDK's offline Metal frontend.
        assert!(
            log.contains("Metal.framework/"),
            "missing Metal image trace: {log}"
        );
        assert!(
            !log.contains("libmetalirconverter") && !log.contains("libdxilconv"),
            "converter loaded"
        );
        for line in log.lines().filter(|s| !s.starts_with("dyld[")) {
            eprintln!("{line}");
        }
        assert!(
            result.status.success(),
            "gather child failed: {}",
            String::from_utf8_lossy(&result.stdout)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
