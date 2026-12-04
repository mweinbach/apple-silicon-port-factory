// Each phase gets fresh singleton caches, Metal handles and process addresses.
// The rebuild starts with only portable recipes. The player never inherits the
// builder's archives, converter, shader manifest or in-memory libraries.

use super::*;
use d3d12_metal::metal::{pipeline::pso_cache, pso_manifest as pso};
use dxil_metal::precompiled;
use dxil_metal::pso_manifest::{export_portable_manifests, PortablePsoManifest};
use dxil_metal::ray::{self, RayHelper};
use dxil_metal::{CompileOptions, CompilerPolicy, ShaderPipeline};
use std::path::Path;
use std::{env, fs, process::Command};

pub(super) fn assert_no_converter() {
    extern "C" {
        fn _dyld_image_count() -> u32;
        fn _dyld_get_image_name(i: u32) -> *const std::ffi::c_char;
    }
    for i in 0..unsafe { _dyld_image_count() } {
        let name = unsafe { _dyld_get_image_name(i) };
        if !name.is_null() {
            let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy();
            assert!(!name.contains("libmetalirconverter"), "unexpected converter image {name}");
        }
    }
}

fn state_error(desc: StateObjectDesc) -> String {
    StateObject::new(desc).err().expect("state unexpectedly succeeded")
}

fn compile_utilities(root: &Path, cache: &Path, msl: String) {
    let source = root.join("utilities.metal");
    fs::write(&source, msl).unwrap();
    let rtz = dxil_metal::pso_cache::rtz_fp_conversion_enabled();
    let mut cmd = Command::new("xcrun");
    cmd.args(["--sdk", "macosx", "metal", "-std=metal4.1", "-target"])
        .arg(format!("air64-apple-macosx{}", dxil_metal::compiler::DEFAULT_MIN_MACOS));
    if rtz {
        cmd.arg("-fmetal-rtz-fp-conversion");
    }
    let result =
        cmd.arg(source).arg("-o").arg(cache.join(precompiled::utility_library(rtz))).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
}

// Exercise the real inventory and activation code with an isolated
// Resources tree. This tests resource sealing, without app code signing.
pub(super) fn seal(root: &Path, expected_requests: usize) {
    let resources = root.join("Contents/Resources");
    fs::create_dir_all(&resources).unwrap();
    fs::write(resources.join("game.toml"), "name = \"DXR fixture\"\n").unwrap();
    let cache = resources.join("ShaderCache");
    fs::rename(root.join("portable"), &cache).unwrap();
    compile_utilities(root, &cache, d3d12_metal::metal::clear::bundled_source());
    // A fully native link records just the recipes. No placeholder shader
    // request or reference conversion should be needed to seal that capture.
    let requests = root.join("capture/requests");
    let count = if requests.join("records.aw2m").exists() {
        dxil_metal::manifest::Manifest::load_strict(&requests).unwrap().entries.len()
    } else {
        0
    };
    assert_eq!(count, expected_requests);
    let bundle = precompiled::Bundle {
        root: cache,
        namespace: fs::read_to_string(root.join("namespace")).unwrap(),
        gpu_family: CompileOptions::default().min_gpu_family as u32,
        moltenvk: false,
        requests: count,
        recipes: 2,
    };
    if let Some(dir) = bundle.standalone_manifest() {
        let (n, _) = dxil_metal::manifest::Manifest::export_portable(&[requests], &dir).unwrap();
        assert_eq!(n, count);
    }
    if bundle.policy() != CompilerPolicy::Msc {
        check_recipe_dependencies(root, &bundle);
    }
    bundle.seal().unwrap();
}

fn check_recipe_dependencies(root: &Path, bundle: &precompiled::Bundle) {
    // Even a mixed bundle with no standalone requests has to contain every
    // member selected by the two recipes, including generated and fused ones.
    let standalone = bundle.standalone_manifest();
    if let Some(dir) = &standalone {
        fs::rename(dir, root.join("requests")).unwrap();
    }
    let recipes = precompiled::Bundle { requests: 0, ..bundle.clone() };
    recipes.seal().unwrap();
    precompiled::Bundle::verify(&recipes.root).unwrap();
    let mut checked = 0;
    for shard in fs::read_dir(recipes.root.join(&recipes.namespace)).unwrap() {
        for file in fs::read_dir(shard.unwrap().path()).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_none_or(|ext| ext != "aw2s") {
                continue;
            }
            let missing = root.join("withheld");
            fs::rename(&file, &missing).unwrap();
            let result = recipes.seal();
            fs::rename(&missing, &file).unwrap();
            let err = result.unwrap_err().to_string();
            assert!(
                err.contains("DXR recipe") && err.contains(file.file_name().unwrap().to_str().unwrap()),
                "{err}"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, if standalone.is_some() { 8 } else { 2 });
    if let Some(dir) = standalone {
        fs::rename(root.join("requests"), dir).unwrap();
    }
}

pub(super) fn sealed_player(root: &Path, warm: bool, native: [bool; 2]) {
    use d3d12_metal::metal::clear;
    precompiled::activate_for_executable(&root.join("Contents/MacOS/player")).unwrap();
    let bundle = precompiled::active().unwrap();
    let cache = pso_cache().unwrap();
    if warm {
        let utilities = dxil_metal::pso_cache::run_archive_only(|| {
            let count = clear::prewarm_compute_variants().unwrap();
            // Covers BLAS/TLAS conversion and writes as well as ray PSOs.
            let keys = run_with_producers(true, native);
            assert_eq!(keys, fs::read_to_string(root.join("keys")).unwrap());
            count
        });
        let stats = cache.stats();
        eprintln!(
            "sealed replay {utilities} utilities, {} archive hits, {} compiles",
            stats.archive_hits, stats.compiles
        );
        assert_eq!(stats.archive_hits, utilities as u64 + 2);
        assert_eq!(stats.compiles, 0);
        let r = pso::verify_cache_hits_for_current_device(None, Some(1)).unwrap();
        assert!(r.passed(), "{r:?}");
        assert_eq!((r.pso_hits, r.tier1_hits), (2, bundle.standalone_requests()));
    } else {
        clear::prewarm_compute_variants().unwrap();
        let r = pso::prewarm_for_current_device_dirs(None, Some(1), false).unwrap();
        assert_eq!((r.tier1_total, r.tier1_failed), (bundle.standalone_requests(), 0));
        assert_eq!((r.pso_new_compiles, r.pso_failed, r.tier1_new_compiles), (2, 0, 0));
        assert!(r.archive_written.is_some());
    }
    assert_eq!(ShaderPipeline::global().unwrap().stats().compiles, 0);
    precompiled::Bundle::verify(&bundle.root).unwrap();
    assert_no_converter();
}

// Both inventories are valid. Only the complete absence of AS kernels
// identifies the historical format in which local MSL was always required.
fn check_older_utilities(root: &Path, partial: bool) {
    use d3d12_metal::{metal::clear, rt::kernels};
    let cache = root.join("Contents/Resources/ShaderCache");
    let bundle = precompiled::Bundle::verify(&cache).unwrap();
    let source = if partial {
        clear::bundled_source().replace("aw2_rt_copy", "missing_copy_entry")
    } else {
        clear::source()
    };
    compile_utilities(root, &cache, source);
    bundle.seal().unwrap();
    precompiled::activate_for_executable(&root.join("Contents/MacOS/player")).unwrap();
    if partial {
        let err = kernels::kernel("aw2_rt_instances").err().expect("accepted a partial utility set");
        assert!(err.contains("incomplete DXR utility library (2/3"), "{err}");
    } else {
        let err = dxil_metal::pso_cache::run_archive_only(|| kernels::kernel("aw2_rt_instances"))
            .err()
            .expect("archive-only lookup built missing utilities");
        assert!(err.contains("requires bundled"), "{err}");
        // A failed strict lookup must leave normal legacy dispatch usable.
        run_procedural(false);
        assert_eq!(ShaderPipeline::global().unwrap().stats().compiles, 0);
    }
    assert_no_converter();
}

fn native_refusal() {
    let desc = procedural_state("Accept");
    let options = CompileOptions { ray_tracing: Some(desc.ray_tracing_config()), ..Default::default() };
    let want = |s: String| assert!(s.contains("native") && s.contains("DXR"), "{s}");
    // Whole-state native translation is allowed. Direct MSC calls stay forbidden.
    want(dxil_metal::compiler::synthesize_indirect_ray_dispatch(&options).unwrap_err().to_string());
    want(dxil_metal::compiler::synthesize_indirect_intersection(&options).unwrap_err().to_string());
    want(
        dxil_metal::compiler::compile_combined_hit_group(None, None, None, None, &options)
            .unwrap_err()
            .to_string(),
    );
    want(dxil_metal::compiler::gather_raytracing_intrinsics(PROCEDURAL, "Shoot").unwrap_err().to_string());
    let request = dxil_metal::CompileRequest::new(PROCEDURAL, None, &options).entry_point("Shoot");
    want(dxil_metal::compile_uncached(&request).unwrap_err().to_string());
    let opts = CompileOptions::default();
    let query = include_bytes!("../fixtures/rayquery.cs.dxil");
    want(
        dxil_metal::compile_uncached(&dxil_metal::CompileRequest::new(query, None, &opts))
            .unwrap_err()
            .to_string(),
    );
    assert!(ShaderPipeline::stats_if_initialized().is_none());
    assert_no_converter();
}

#[test]
fn native_rejects_ray_conversion_without_a_device_or_converter() {
    if env::var("PORT_DXR_CHILD").as_deref() == Ok("native-refusal") {
        return native_refusal();
    }
    let status = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "portable::roundtrip::native_rejects_ray_conversion_without_a_device_or_converter",
            "--test-threads=1",
        ])
        .env("PORT_DXR_CHILD", "native-refusal")
        .env("PORT_SHADER_COMPILER", "native")
        .env("PORT_SHADER_BACKEND", "inprocess")
        .status()
        .unwrap();
    assert!(status.success());
}

fn phase(root: &Path, phase: &str) {
    let recipes = root.join("portable/pso/pso_manifest");
    let dirs = [recipes.clone()];
    let destination = root.join("device");
    let linked = CompilerPolicy::from_env().unwrap() != CompilerPolicy::Msc;
    match phase {
        "capture" => {
            fs::write(root.join("keys"), run_procedural(false)).unwrap();
            assert!(!pso::global_writer().unwrap().record_raytracing(&procedural_state("Accept")).unwrap());
            let captured = [root.join("capture/recipes")];
            let report = export_portable_manifests(&captured, &recipes).unwrap();
            assert_eq!(report.recipes_written, 2);
            assert_eq!(report.blobs_copied, 3); // library, global, local
            let manifest = PortablePsoManifest::load(&recipes).unwrap();
            let summary = manifest.inspect(true);
            assert!(summary.clean_tail);
            assert_eq!(summary.raytracing, 2);
            assert_eq!(summary.present_blobs, 3);
            assert_eq!(summary.corrupt_blobs, 0);
        }
        "rebuild" | "cold" => {
            let cache = pso_cache().unwrap();
            let r = pso::prewarm_into_cache(cache, &dirs, 1).unwrap();
            eprintln!("{phase} {r:?}");
            assert_eq!((r.pso_total, r.pso_failed, r.pso_new_compiles), (2, 0, 2));
            assert!(r.archive_written.is_some());
            // Three generated helpers, miss, raygen, closest and two
            // fused functions with identical slots and different imports.
            // Native uses one linked library per recipe.
            let expected = match (phase, linked) {
                ("rebuild", true) => 2,
                ("rebuild", false) => 8,
                _ => 0,
            };
            assert_eq!(r.tier1_new_compiles, expected);
            if phase == "cold" {
                fs::write(root.join("archive"), r.archive_written.unwrap().as_os_str().as_encoded_bytes())
                    .unwrap();
                assert_no_converter();
            } else {
                fs::write(root.join("namespace"), ShaderPipeline::global().unwrap().converter_fingerprint())
                    .unwrap();
            }
        }
        "warm" => {
            let r = pso::verify_cache_hits_in_dir(&destination, &dirs, 1).unwrap();
            eprintln!("warm {r:?}");
            assert!(r.passed());
            assert_eq!((r.pso_hits, r.archive_hits), (2, 2));
            let cache = pso_cache().unwrap();
            assert!(!pso::warm_launch_prewarm_needed_in_cache(cache, &dirs, true, 1));
            assert_eq!(run_procedural(true), fs::read_to_string(root.join("keys")).unwrap());
            assert!(cache.stats().archive_hits >= 2);
            let mut changed = procedural_state("Accept");
            // This affects the state identity without changing the libraries.
            changed.shader_config.as_mut().unwrap().MaxPayloadSizeInBytes += 4;
            let err = dxil_metal::pso_cache::run_archive_only(|| state_error(changed));
            // Native and mixed dispatch artifacts are themselves recipe-keyed.
            let reason = if linked { "missing or invalid" } else { "archive-only cache miss" };
            assert!(err.contains(reason), "{err}");
            let pipe = ShaderPipeline::global().unwrap();
            assert_eq!(pipe.stats().compiles, 0);
            assert_no_converter();
        }
        "unindexed" => {
            // Like bundled metal-tt archives, a legacy archive without an
            // index must prove coverage by descriptor. A matching logical
            // ledger alone would also incorrectly pass without these hits.
            use std::os::unix::ffi::OsStrExt;
            let file = fs::read(root.join("archive")).unwrap();
            let archive = Path::new(std::ffi::OsStr::from_bytes(&file));
            fs::remove_file(archive.with_extension("idx")).unwrap();
            let cache = pso_cache().unwrap();
            assert_eq!(cache.indexed_key_count(), 0);
            assert_eq!(cache.unindexed_archive_count(), 1);
            assert!(!pso::warm_launch_prewarm_needed_in_cache(cache, &dirs, true, 1));
            assert_eq!(cache.stats().archive_hits, 2);
            assert_eq!(cache.stats().compiles, 0);
            assert_no_converter();
        }
        "thread" => {
            // A caller can demand cache-only lookup on its own thread
            // before the global in-process pipeline has been opened.
            dxil_metal::cache::run_cache_only(|| {
                dxil_metal::pso_cache::run_archive_only(|| {
                    StateObject::new(procedural_state("Accept")).unwrap();
                })
            });
            assert!(ShaderPipeline::stats_if_initialized().is_none());
            assert_no_converter();
        }
        "stale" => {
            let err = state_error(procedural_state("Accept"));
            assert!(err.contains("producer mismatch") || err.contains("missing or invalid") || err.contains("namespace"), "{err}");
            assert_no_converter();
        }
        "native-cache" => {
            native_refusal();
            // A reference-only bundle must fail closed when native is requested.
            let err = state_error(procedural_state("Accept"));
            assert!(err.contains("namespace") || err.contains("missing or invalid"), "{err}");
            assert_no_converter();
        }
        "damaged" => {
            let pipe = ShaderPipeline::global().unwrap();
            let cache = pso_cache().unwrap();
            let desc = procedural_state("Accept");
            let opts = CompileOptions { ray_tracing: Some(desc.ray_tracing_config()), ..Default::default() };
            let cases = if linked {
                let so = StateObject::new(desc.clone()).unwrap();
                let key = so.pipeline.as_ref().unwrap().shader_keys[0];
                [(key, false, 1), (key, true, 1)]
            } else {
                let fp = pipe.converter_fingerprint();
                let helper = RayHelper::Procedural.cache_key(&opts, fp);
                let lib = signed(PROCEDURAL);
                let fused = ray::combined_key(
                    Some((&lib, "Intersect")),
                    Some((&lib, "Accept")),
                    desc.global_rs.as_deref(),
                    desc.export_local_rs.get("Group").map(Arc::as_ref),
                    &CompileOptions {
                        hit_group_type: Some(1),
                        metal_function_name: Some("aw2_rt_fn_4".into()),
                        ..opts.clone()
                    },
                    fp,
                );
                [(helper, false, 2), (fused, true, 1)]
            };
            for (key, corrupt, misses) in cases {
                let file = pipe.cache().entry_path(key).unwrap();
                let bytes = fs::read(&file).unwrap();
                if corrupt {
                    fs::write(&file, b"torn").unwrap();
                } else {
                    fs::remove_file(&file).unwrap();
                }
                pipe.cache().clear_memory();
                // A prewarmed ledger entry and intact device archives cannot
                // cover a missing helper or a corrupt fused function.
                assert!(pso::warm_launch_prewarm_needed_in_cache(cache, &dirs, true, 1));
                let err = state_error(procedural_state("Accept"));
                let artifact = if linked { "DXR dispatch library" } else { "msc-reference" };
                assert!(err.contains(&format!("{key:032x}")) && err.contains(artifact), "{err}");
                assert!(!file.with_extension("aw2e").exists());
                let r = pso::verify_cache_hits_in_dir(&destination, &dirs, 1).unwrap();
                assert!(!r.passed());
                assert_eq!((r.pso_misses, r.compiles, r.tier1_compiles), (misses, 0, 0));
                fs::write(file, bytes).unwrap();
                assert!(pso::verify_cache_hits_in_dir(&destination, &dirs, 1).unwrap().passed());
            }
            assert_eq!(pipe.stats().compiles, 0);
            assert!(dxil_metal::compiler::synthesize_indirect_ray_dispatch(&opts).is_err());
            // A valid prefix followed by a damaged or unknown ray record
            // must not pass strict verification as a smaller inventory.
            use std::io::Write;
            let bad = root.join("bad");
            fs::create_dir(&bad).unwrap();
            fs::copy(recipes.join("records.p2m"), bad.join("records.p2m")).unwrap();
            let mut file = fs::OpenOptions::new().append(true).open(bad.join("records.p2m")).unwrap();
            file.write_all(&dxil_metal::pso_manifest::encode_framed_payload(&[1, 8, 99])).unwrap();
            let err = pso::verify_cache_hits_in_dir(&destination, &[bad], 1).unwrap_err();
            assert!(err.contains("invalid or incomplete recipe"), "{err}");
            assert_no_converter();
        }
        "seal" => seal(root, if linked { 0 } else { 3 }),
        "sealed-cold" | "sealed-warm" => sealed_player(root, phase == "sealed-warm", [linked; 2]),
        "legacy" | "partial" => check_older_utilities(root, phase == "partial"),
        _ => panic!("unknown test phase"),
    }
}

#[test]
fn portable_state_roundtrip() {
    if let Ok(phase_name) = env::var("PORT_DXR_CHILD") {
        phase(&env::current_dir().unwrap(), &phase_name);
        return;
    }
    if dxil_metal::BackendKind::from_env() == Some(dxil_metal::BackendKind::CacheOnly) || !ready() {
        eprintln!("skipping portable capture, requires a conversion host");
        return;
    }
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = env::temp_dir().join(format!("pf-dxr-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let mut phases = vec![
        "capture",
        "rebuild",
        "cold",
        "warm",
        "thread",
        "stale",
        "native-cache",
        "damaged",
        "unindexed",
    ];
    let policy = CompilerPolicy::from_env().unwrap();
    if policy != CompilerPolicy::Msc {
        phases.retain(|&p| p != "native-cache");
    }
    if Command::new("xcrun")
        .args(["--sdk", "macosx", "--find", "metal"])
        .output()
        .is_ok_and(|r| r.status.success())
    {
        phases.extend(["seal", "sealed-cold", "sealed-warm"]);
        if policy == CompilerPolicy::Msc {
            phases.extend(["legacy", "partial"]);
        }
    } else {
        eprintln!("skipping sealed utility replay, requires the offline Metal toolchain");
    }
    for phase in phases {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "portable::roundtrip::portable_state_roundtrip",
            "--test-threads=1",
            "--nocapture",
        ])
        .current_dir(&root)
        .env("PORT_DXR_CHILD", phase)
        .env("PORT_SHADER_COMPILER", policy.as_str())
        .env_remove("PORT_SHADER_SELECTION")
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env_remove("PORT_PSO_MANIFEST_FALLBACK")
        .env_remove("PORT_SHADER_MANIFEST_FALLBACK")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("AW2_SHADER_FINGERPRINT")
        .env_remove("PORT_REQUIRED_SHADER_NAMESPACE")
        .env_remove("PORT_METAL_PIPELINE_EXPORT")
        .env("PORT_SHADER_MANIFEST", "0")
        .env("PORT_PSO_MANIFEST", "0")
        .env("TRANSLATOR_HOME", root.join("home"))
        .env("MTL_DEBUG_LAYER", "1");
        match phase {
            "capture" => {
                cmd.env("PORT_SHADER_CACHE", root.join("capture/cache"))
                    .env("PORT_PSO_CACHE", root.join("capture/pso"))
                    .env("PORT_SHADER_MANIFEST", root.join("capture/requests"))
                    .env("PORT_PSO_MANIFEST", root.join("capture/recipes"));
            }
            "rebuild" => {
                cmd.env("PORT_SHADER_CACHE", root.join("portable"))
                    .env("PORT_PSO_CACHE", root.join("builder"));
            }
            "seal" => {}
            _ => {
                let home = if phase.starts_with("sealed-") {
                    root.join("sealed-home")
                } else {
                    root.join(format!("home-{phase}"))
                };
                fs::create_dir_all(&home).unwrap();
                cmd.env("HOME", home)
                    .env("PORT_SHADER_CACHE", root.join("player"))
                    .env("PORT_PSO_CACHE", root.join("device"))
                    .env("PORT_SHADER_BACKEND", "cache-only")
                    .env("PORT_SHADERD", root.join("absent/dxil-metald"))
                    .env("METAL_IRCONVERTER_DYLIB", root.join("absent/libmetalirconverter.dylib"));
                if phase == "cold" {
                    cmd.env("PORT_SHADER_CACHE_FALLBACK", root.join("portable"));
                }
                if phase == "thread" {
                    cmd.env("PORT_SHADER_BACKEND", "inprocess");
                }
                if phase == "stale" {
                    let fp = fs::read_to_string(root.join("namespace")).unwrap();
                    cmd.env("PORT_SHADER_FINGERPRINT", format!("{fp}-wrong"));
                }
                if phase == "native-cache" {
                    cmd.env("PORT_SHADER_COMPILER", "native");
                }
            }
        }
        let result = cmd.output().unwrap();
        eprintln!("{}", String::from_utf8_lossy(&result.stderr));
        assert!(
            result.status.success(),
            "{phase} failed in {}\n{}",
            root.display(),
            String::from_utf8_lossy(&result.stdout)
        );
    }
    fs::remove_dir_all(root).unwrap();
}
