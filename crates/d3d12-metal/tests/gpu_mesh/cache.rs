//! Process isolation is important. Both global pipeline caches and producer
//! selection survive for the lifetime of a renderer.
use super::*;
use dxil_metal::{CompileOptions, CompileRequest, ShaderPipeline};
use std::{env, fs, process::Command};

const CHILD: &str = "PORT_TEST_MESH_CACHE_CHILD";
const PROGRAMS: u64 = 20;

#[test]
#[ignore = "requires a physical Metal 4 device, the offline Metal compiler and MSC for mixed policy"]
fn native_mesh_cache_round_trip() {
    if env::var_os(CHILD).is_some() {
        let pipe = ShaderPipeline::global().unwrap();
        amplification_mesh_pixel();
        mesh_pixel_without_amplification();
        grid::child_grid_and_primitive_interpolation();
        grid::dynamic_signature_rows_on_lines_and_uniform_early_exit();
        grid::waves_in_both_group_stages();
        grid::conditionally_defined_outputs();
        grid::authored_primitive_ids_reach_the_pixel_stage();
        bindings::closed_list_checks_every_stage_before_each_submission();
        bindings::primitive_layer_and_viewport_route_and_reach_the_pixel_stage();
        let stats = pipe.stats();
        // Every supported fixture contributes a distinct original program.
        // A grouped policy can put shared partners under additional keys.
        assert_eq!(stats.compile_failures, 0, "{stats:?}");
        assert_eq!(stats.disk_errors, 0, "{stats:?}");
        if pipe.backend() == BackendKind::CacheOnly {
            assert_eq!(stats.compiles, 0, "{stats:?}");
            assert!(stats.disk_hits >= PROGRAMS, "{stats:?}");
            let (a, m, p) = (signed(AS), signed(MS), signed(PS));
            let root = root_signature();
            let opts = CompileOptions::default();
            let different = CompileOptions {
                metal_function_name: Some("different_object".into()),
                ..Default::default()
            };
            let err = pipe
                .compile_mesh(
                    0,
                    Some(&CompileRequest::new(&a, Some(&root), &different)),
                    &CompileRequest::new(&m, Some(&root), &opts),
                    Some(&CompileRequest::new(&p, Some(&root), &opts)),
                    || Ok(()),
                )
                .unwrap_err();
            assert!(err.to_string().contains("cache miss"), "{err:?}");
            assert_eq!(pipe.stats().compiles, 0);
        } else {
            assert!(stats.compiles >= PROGRAMS, "{stats:?}");
        }
        eprintln!("{} {:?} {stats:?}", pipe.policy().as_str(), pipe.backend());
        return;
    }

    round_trip(
        "cache::native_mesh_cache_round_trip",
        &["native", "prefer-native"],
        None,
    );
}

#[test]
#[ignore = "requires the iPhoneOS SDK and offline Metal 4 compiler"]
fn ios_mesh_cache_round_trip() {
    if env::var_os(CHILD).is_none() {
        return round_trip(
            "cache::ios_mesh_cache_round_trip",
            &["native"],
            Some("ios-26.0"),
        );
    }
    // Cross-compile the real groups on macOS. Loading a pipeline on the
    // destination device is a separate check.
    let pipe = ShaderPipeline::global().unwrap();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let read = |name, stage| fs::read(dir.join(format!("mesh{name}.{stage}.dxil"))).unwrap();
    let opts = CompileOptions::default();
    for (a, m, p) in [
        (Some(""), "", ""),
        (None, "_direct", ""),
        (Some("_scatter"), "_gather", "_shade"),
        (Some("_private"), "_gather", "_shade"),
        (None, "_lines", "_linecolor"),
        (Some("_wave"), "_wave", ""),
        (None, "_guard", ""),
        (None, "_id", "_id"),
        (Some("_heap"), "_heap", "_heap"),
        (None, "_layers", "_layers"),
    ] {
        let a = a.map(|n| read(n, "as"));
        let m = read(m, "ms");
        let p = read(p, "ps");
        let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&m).unwrap());
        let a = a
            .as_deref()
            .map(|b| CompileRequest::new(b, Some(&rs), &opts));
        let m = CompileRequest::new(&m, Some(&rs), &opts);
        let p = CompileRequest::new(&p, Some(&rs), &opts);
        let group = pipe
            .compile_mesh(0, a.as_ref(), &m, Some(&p), || Ok(()))
            .unwrap();
        for stage in group
            .amplification
            .into_iter()
            .chain([group.mesh])
            .chain(group.pixel)
        {
            assert_eq!(stage.producer, dxil_metal::ShaderProducer::NativeDxil);
            assert!(stage.metallib.starts_with(b"MTLB"));
        }
    }
    let stats = pipe.stats();
    let expected = if pipe.backend() == BackendKind::CacheOnly {
        (0, PROGRAMS)
    } else {
        (PROGRAMS, 0)
    };
    assert_eq!((stats.compiles, stats.disk_hits), expected, "{stats:?}");
    eprintln!("iOS {:?} {stats:?}", pipe.backend());
}

fn round_trip(test: &str, policies: &[&str], target: Option<&str>) {
    let name = test.replace("::", "-");
    let tmp = env::temp_dir().join(format!("{name}-{}", std::process::id()));
    fs::create_dir(&tmp).unwrap();
    for &policy in policies {
        for backend in ["inprocess", "cache-only"] {
            let mut cmd = Command::new(env::current_exe().unwrap());
            cmd.args([
                "--ignored",
                "--exact",
                test,
                "--test-threads=1",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("PORT_REQUIRE_NATIVE_TESTS", "1")
            .env("PORT_SHADER_COMPILER", policy)
            .env("PORT_SHADER_BACKEND", backend)
            .env("PORT_SHADER_CACHE", tmp.join(policy))
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_PSO_CACHE", tmp.join(format!("{policy}-{backend}")))
            .env("PORT_SHADER_MANIFEST", "0")
            .env("PORT_PSO_MANIFEST", "0")
            .env_remove("PORT_SHADER_SELECTION")
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("AW2_SHADER_FINGERPRINT");
            if let Some(target) = target {
                cmd.env("PORT_SHADER_TARGET", target);
            } else {
                cmd.env_remove("PORT_SHADER_TARGET");
            }
            if policy == "native" || backend == "cache-only" {
                cmd.env("METAL_IRCONVERTER_DYLIB", tmp.join("missing"));
            }
            if backend == "cache-only" {
                cmd.env("PATH", tmp.join("no-tools"));
            }
            assert!(cmd.status().unwrap().success(), "{policy} {backend}");
        }
    }
    fs::remove_dir_all(tmp).unwrap();
}
