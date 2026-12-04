//! Process isolation is important. Both global pipeline caches and producer
//! selection survive for the lifetime of a renderer.
use super::*;
use dxil_metal::{CompileOptions, CompileRequest, ShaderPipeline};
use std::{env, fs, process::Command};

#[test]
#[ignore = "requires a physical Metal 4 device and the offline Metal compiler"]
fn native_mesh_cache_round_trip() {
    const CHILD: &str = "PORT_TEST_MESH_CACHE_CHILD";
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
        const PROGRAMS: u64 = 20;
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

    let tmp = env::temp_dir().join(format!("native-mesh-cache-{}", std::process::id()));
    fs::create_dir(&tmp).unwrap();
    for policy in ["native", "prefer-native"] {
        for backend in ["inprocess", "cache-only"] {
            let mut cmd = Command::new(env::current_exe().unwrap());
            cmd.args([
                "--ignored",
                "--exact",
                "cache::native_mesh_cache_round_trip",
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
