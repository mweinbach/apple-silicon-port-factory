//! The selection file is a build input. Only linked artifacts and their
//! selected namespace cross the boundary into the cache-only child.
use super::*;
use dxil_metal::ShaderPipeline;
use std::{env, fs, path::Path, process::Command};

fn extensible() -> StateObjectDesc {
    let mut d = procedural_state("Accept");
    // ALLOW_STATE_OBJECT_ADDITIONS requires stable identifiers across
    // additions. The native link explicitly declines that contract.
    d.flags = 4;
    d
}

fn child(root: &Path, phase: &str) {
    if phase == "rebuild" {
        use d3d12_metal::metal::{pipeline::pso_cache, pso_manifest};
        // Rebuild only the selected recipes. Neither the exploratory links
        // nor the deliberately failed request belong to the sealed payload.
        let recipes = root.join("portable").join(dxil_metal::precompiled::RECIPES);
        let report = dxil_metal::pso_manifest::export_portable_manifests(
            &[root.join("capture/recipes")],
            &recipes,
        )
        .unwrap();
        assert_eq!(report.recipes_written, 2);
        let r = pso_manifest::prewarm_into_cache(pso_cache().unwrap(), &[recipes], 1).unwrap();
        assert_eq!((r.pso_total, r.pso_failed, r.tier1_new_compiles), (2, 0, 8));
        return;
    }
    if phase == "seal" {
        return roundtrip::seal(root, 3);
    }
    if phase.starts_with("sealed-") {
        assert!(!root.join("selection").exists());
        return roundtrip::sealed_player(root, phase == "sealed-warm", [true, false]);
    }
    let pipe = ShaderPipeline::global().unwrap();
    let fp = pipe.converter_fingerprint();
    match phase {
        "explore" => {
            let native = StateObject::new(procedural_state("Accept")).unwrap();
            let reference = StateObject::new(extensible()).unwrap();
            let a = native.pipeline.as_ref().unwrap();
            let b = reference.pipeline.as_ref().unwrap();
            assert_eq!((a.producer, b.producer), ("native-dxil", "msc-reference"));
            let selection = format!(
                "port-shader-selection-v1\ncompiler {fp}\nnative {:032x}\nnative {:032x}\n",
                a.recipe_key, b.recipe_key
            );
            fs::write(root.join("selection"), selection).unwrap();
        }
        "select" => {
            let err = StateObject::new(extensible())
                .err()
                .expect("approved unsupported state must fail");
            assert!(err.contains("unsupported native ray state"), "{err}");
            fs::write(root.join("namespace"), fp).unwrap();
            fs::write(root.join("keys"), run_with_producers(false, [true, false])).unwrap();
        }
        "player" => {
            assert!(!root.join("selection").exists());
            let keys = run_with_producers(false, [true, false]);
            assert_eq!(keys, fs::read_to_string(root.join("keys")).unwrap());
            assert_eq!(pipe.stats().compiles, 0);
            roundtrip::assert_no_converter();
        }
        _ => panic!("unexpected phase"),
    }
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and the reference converter"]
fn mixed_ray_selection() {
    if let Ok(phase) = env::var("PORT_TEST_RAY_SELECTION_PHASE") {
        let dir = env::var_os("PORT_TEST_RAY_SELECTION_ROOT").unwrap();
        child(Path::new(&dir), &phase);
        return;
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = env::temp_dir().join(format!("pf-ray-selection-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for phase in ["explore", "select", "rebuild", "player", "seal", "sealed-cold", "sealed-warm"] {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "portable::selection::mixed_ray_selection",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("PORT_TEST_RAY_SELECTION_PHASE", phase)
        .env("PORT_TEST_RAY_SELECTION_ROOT", &root)
        .env("MTL_DEBUG_LAYER", "1")
        .env("PORT_SHADER_COMPILER", "prefer-native")
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env("PORT_SHADER_CACHE", root.join("libraries"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_PSO_CACHE", root.join(phase))
        .env("PORT_PSO_MANIFEST", "0")
        .env("PORT_SHADER_MANIFEST", "0")
        .env_remove("PORT_SHADER_SELECTION")
        .env_remove("PORT_REQUIRED_SHADER_NAMESPACE")
        .env_remove("PORT_PSO_MANIFEST_FALLBACK")
        .env_remove("PORT_SHADER_MANIFEST_FALLBACK")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("AW2_SHADER_FINGERPRINT");
        if phase == "select" {
            cmd.env("PORT_SHADER_SELECTION", root.join("selection"))
                .env("PORT_PSO_MANIFEST", root.join("capture/recipes"))
                .env("PORT_SHADER_MANIFEST", root.join("capture/requests"));
        } else if phase == "rebuild" {
            cmd.env("PORT_SHADER_CACHE", root.join("portable"))
                .env("PORT_SHADER_SELECTION", root.join("selection"));
        } else if phase == "player" {
            fs::remove_file(root.join("selection")).unwrap();
            cmd.env("PORT_SHADER_BACKEND", "cache-only")
                .env("PORT_SHADER_CACHE", root.join("portable"))
                .env(
                    "PORT_SHADER_FINGERPRINT",
                    fs::read_to_string(root.join("namespace")).unwrap(),
                )
                .env("METAL_IRCONVERTER_DYLIB", root.join("absent"))
                .env("PORT_SHADERD", root.join("absent"));
        } else if phase.starts_with("sealed-") {
            let home = root.join("sealed-home");
            fs::create_dir_all(&home).unwrap();
            cmd.env("HOME", &home)
                .env("TRANSLATOR_HOME", &home)
                .env("PORT_SHADER_CACHE", root.join("absent"))
                .env("PORT_SHADER_BACKEND", "cache-only")
                .env("METAL_IRCONVERTER_DYLIB", root.join("absent"))
                .env("PORT_SHADERD", root.join("absent"));
        }
        assert!(
            cmd.status().unwrap().success(),
            "phase {phase} in {}",
            root.display()
        );
    }
    fs::remove_dir_all(root).unwrap();
}
