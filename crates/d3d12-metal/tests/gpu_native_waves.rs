//! Exercise the real native compute PSO path twice, including a fresh cache-only
//! process. Optionally include original WaveOps recipes from a read-only local
//! portable manifest. Dispatch the authored synchronized kernel through a
//! command list in both processes. Original recipe dispatch requires a
//! separate inspected input contract in the native_dxil Metal tests.
#![cfg(target_os = "macos")]

use d3d12_metal::metal::pipeline::ComputePipeline;
use dxil_metal::{
    dxbc, native_dxil,
    pso_manifest::{PortablePsoManifest, PsoRecipe},
    BackendKind, CompileOptions, CompileRequest, CompilerPolicy, RootSignature, RootSignatureDesc,
    ShaderPipeline, ShaderProducer, ShaderStage,
};
use objc2_metal::MTLComputePipelineState;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Command,
    sync::Arc,
};

#[path = "gpu_native_waves/dispatch.rs"]
mod dispatch;

const COMPUTE: &[&[u8]] = &[
    include_bytes!("../../dxil-metal/src/native_dxil/fixtures/waves.dxil"),
    include_bytes!("../../dxil-metal/src/native_dxil/fixtures/partitions.dxil"),
    include_bytes!("../../dxil-metal/src/native_dxil/fixtures/spatial.dxil"),
    include_bytes!("../../dxil-metal/src/native_dxil/fixtures/partial.dxil"),
    include_bytes!("../../dxil-metal/src/native_dxil/fixtures/leader.dxil"),
    include_bytes!("../../dxil-metal/src/native_dxil/fixtures/width_sync.dxil"),
];
const FRAGMENT: &[u8] =
    include_bytes!("../../dxil-metal/src/native_dxil/fixtures/pixel_waves.dxil");

fn pipeline(root: Arc<RootSignature>, bytes: &[u8], pin: bool, immutable: bool) -> ComputePipeline {
    let p = ComputePipeline::new_with_all_opts(root, bytes, "native wave test", pin, immutable)
        .unwrap();
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    assert_eq!(p.pso.threadExecutionWidth(), 32);
    p
}

fn survey(dir: std::ffi::OsString, keys: &Path, replay: bool) {
    let m = PortablePsoManifest::load(dir).unwrap();
    assert!(m.clean_tail);
    // Replay exactly the PSOs built by the first process. Do not translate a
    // shader to decide if it is eligible for the cache-only pass.
    let mut pending = BTreeSet::new();
    if replay {
        for line in std::fs::read_to_string(keys).unwrap().lines() {
            assert!(pending.insert(u128::from_str_radix(line, 16).unwrap()));
        }
    }
    let mut stages = BTreeMap::new();
    let mut waves = BTreeSet::new();
    if !replay {
        let mut seen = BTreeSet::new();
        for entry in &m.entries {
            for hash in entry.recipe.blob_hashes() {
                if hash == entry.recipe.root_sig_hash() || !seen.insert(hash) {
                    continue;
                }
                let bytes = m.read_blob(hash).unwrap();
                let c = dxbc::Container::parse(&bytes).unwrap();
                if c.feature_flags() & (1 << 14) != 0 {
                    *stages.entry(c.program().unwrap().kind).or_insert(0usize) += 1;
                    waves.insert(hash);
                }
            }
        }
    }
    let mut declines = BTreeMap::new();
    let mut built = Vec::new();
    let mut recipes = BTreeSet::new();
    let mut shaders = BTreeSet::new();
    let opts = CompileOptions::default();
    for entry in &m.entries {
        let PsoRecipe::Compute {
            rs_hash,
            cs_hash,
            pin_tg,
            immut_opt,
        } = entry.recipe
        else {
            continue;
        };
        let wanted = if replay {
            pending.remove(&entry.key)
        } else {
            waves.contains(&cs_hash)
        };
        if !wanted || !recipes.insert(entry.key) {
            continue;
        }
        let bytes = m.read_blob(cs_hash).unwrap();
        let root = RootSignature::new_deferred(
            RootSignatureDesc::from_blob(&m.read_blob(rs_hash).unwrap()).unwrap(),
        );
        if !replay {
            match native_dxil::translate(&CompileRequest::new(&bytes, Some(&root), &opts)) {
                Ok(_) => (),
                Err(native_dxil::Error::Unsupported(reason)) => {
                    *declines.entry(reason).or_insert(0usize) += 1;
                    continue;
                }
                Err(e) => panic!("unexpected input error for {cs_hash:032x}: {e}"),
            }
        }
        pipeline(root, &bytes, pin_tg, immut_opt);
        eprintln!("compute recipe {:032x}, shader {cs_hash:032x}", entry.key);
        built.push(format!("{:032x}", entry.key));
        shaders.insert(cs_hash);
    }
    assert!(pending.is_empty(), "missing recipes {pending:?}");
    if !replay {
        std::fs::write(keys, built.join("\n")).unwrap();
        eprintln!("distinct SFI0 WaveOps inputs {stages:?}, declines by recipe {declines:?}");
    }
    eprintln!(
        "native compute PSOs {}, distinct compute shaders {}",
        built.len(),
        shaders.len()
    );
}

#[test]
#[ignore = "requires physical Metal 4 and Xcode Metal tools"]
fn native_wave_pipelines() {
    if let Some(keys) = std::env::var_os("PORT_TEST_WAVE_CHILD") {
        let p = ShaderPipeline::global().unwrap();
        assert_eq!(p.policy(), CompilerPolicy::Native);
        assert!(!dxil_metal::converter_available());
        for bytes in COMPUTE {
            let desc = RootSignatureDesc::covering_dxil(bytes).unwrap();
            pipeline(RootSignature::new_deferred(desc), bytes, true, false);
        }
        dispatch::synchronized_groups();
        dispatch::crossing_wave_arms();
        let opts = CompileOptions::default();
        let root = RootSignature::new_deferred(RootSignatureDesc::covering(&[]));
        let pixel = p
            .compile(
                &CompileRequest::new(FRAGMENT, Some(&root), &opts).stage(ShaderStage::Fragment),
            )
            .unwrap();
        assert_eq!(pixel.producer, ShaderProducer::NativeDxil);
        assert_eq!(pixel.reflection.stage, ShaderStage::Fragment);
        if let Some(dir) = std::env::var_os("PORT_NATIVE_DXIL_MANIFEST") {
            survey(dir, Path::new(&keys), p.backend() == BackendKind::CacheOnly);
        }
        eprintln!("{:?} shader cache {:?}", p.backend(), p.stats());
        assert_eq!(p.stats().compile_failures, 0);
        assert_eq!(p.stats().disk_errors, 0);
        let minimum = COMPUTE.len() as u64 + 3;
        if p.backend() == BackendKind::CacheOnly {
            assert_eq!(p.stats().compiles, 0);
            assert!(p.stats().disk_hits >= minimum);
        } else {
            assert_eq!(p.backend(), BackendKind::InProcess);
            assert!(p.stats().compiles >= minimum);
        }
        return;
    }
    let dir = std::env::temp_dir().join(format!("native-wave-pipelines-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for backend in ["in-process", "cache-only"] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "native_wave_pipelines",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env("PORT_TEST_WAVE_CHILD", dir.join("recipes"))
            .env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_BACKEND", backend)
            .env("PORT_SHADER_CACHE", dir.join("shaders"))
            .env("PORT_PSO_CACHE", dir.join("pso"))
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADER_MANIFEST", "0")
            .env("PORT_PSO_MANIFEST", "0")
            .env_remove("PORT_SHADER_TARGET")
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("AW2_SHADER_FINGERPRINT");
        if backend == "cache-only" {
            child
                .env("PATH", dir.join("no-tools"))
                .env("PORT_SHADERD", dir.join("no-worker"))
                .env("PORT_SHADER_TARGET", "no-build");
        }
        assert!(child.status().unwrap().success(), "{backend}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
