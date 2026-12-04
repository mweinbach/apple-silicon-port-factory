//! Cross-build and consume real linked libraries with no Metal device.
#![cfg(target_os = "macos")]

use dxil_metal::{
    native::{native_namespace, native_target},
    native_sm13::{artifact_key, compile_offline, translate_with_options},
    spirv_metal::MetalToolchain,
    BackendKind, CacheConfig, ShaderPipeline, ShaderStage,
};
use std::{fs, path::Path, process::Command};

const VS: &[u32] = &[0xfffe0101, 1, 0xc00f0000, 0x90e40002, 0xffff];
const PS: &[u32] = &[0xffff0101, 1, 0x800f0000, 0xa0e40003, 0xffff];

fn exercise(dir: &Path) {
    let target = native_target().unwrap();
    let tools = MetalToolchain::discover(target).unwrap();
    let ns = native_namespace(&tools);
    let config = |name| CacheConfig {
        disk_dir: Some(dir.join(name)),
        memory_limit_bytes: 1 << 20,
    };
    let direct = ShaderPipeline::with_backend(config("direct"), BackendKind::InProcess).unwrap();
    let worker = ShaderPipeline::with_backend(config("helper"), BackendKind::Helper).unwrap();
    assert_eq!(direct.converter_fingerprint(), ns);
    assert_eq!(worker.converter_fingerprint(), ns);
    for (words, stage) in [(VS, ShaderStage::Vertex), (PS, ShaderStage::Fragment)] {
        let bytes: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let want = compile_offline(&bytes, true, &tools).unwrap();
        assert_eq!(want.key, artifact_key(&ns, &bytes, stage, true));
        let t = translate_with_options(&bytes, true).unwrap();
        assert_eq!(want.reflection, t.metadata(&bytes, true).reflection());
        assert!(want.sm13().unwrap().msl.is_empty());
        let build = want.sm13_metadata().unwrap().build.as_ref().unwrap();
        assert_eq!(build.target, target);
        target.check_deployment(&want.metallib).unwrap();
        for pipe in [&direct, &worker] {
            let got = pipe.compile_sm13(&bytes, stage, true).unwrap();
            assert_eq!(got.sm13_metadata().unwrap(), want.sm13_metadata().unwrap());
            assert!(
                *got == want,
                "different {stage:?} artifact for {:?}",
                pipe.backend()
            );
        }
        let reader =
            ShaderPipeline::with_backend(config("direct"), BackendKind::CacheOnly).unwrap();
        assert!(*reader.compile_sm13(&bytes, stage, true).unwrap() == want);
        assert!(reader.compile_sm13(&bytes, stage, false).is_err());
        assert!(reader
            .compile_sm13(&bytes, ShaderStage::Compute, true)
            .is_err());
        assert_eq!(reader.stats().compiles, 0);
        assert_eq!(reader.stats().disk_hits, 1);
        let file = reader.cache().entry_path(want.key).unwrap();
        let mut data = fs::read(&file).unwrap();
        data.pop();
        fs::write(&file, &data).unwrap();
        reader.cache().clear_memory();
        let error = reader
            .compile_sm13(&bytes, stage, true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("checksum mismatch"), "{error}");
        assert!(
            fs::read(&file).unwrap() == data,
            "strict reads must never repair or delete"
        );
        assert_eq!(reader.stats().compiles, 0);
    }
    assert_eq!(direct.stats().compiles, 2);
    assert_eq!(worker.stats().compiles, 2);
}

#[test]
#[ignore = "requires Xcode Metal tools and macOS, iPhoneOS and simulator SDKs"]
fn shared_stage_artifacts_across_sdks() {
    if let Some(dir) = std::env::var_os("PORT_TEST_SM13_CHILD") {
        exercise(Path::new(&dir));
        return;
    }
    let root = std::env::temp_dir().join(format!("sm13-tools-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for target in ["macos-27.0", "ios-26.0", "ios-simulator-26.0"] {
        let dir = root.join(target);
        fs::create_dir(&dir).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "shared_stage_artifacts_across_sdks",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("PORT_TEST_SM13_CHILD", &dir)
            .env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_TARGET", target)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADERD", env!("CARGO_BIN_EXE_dxil-metald"))
            .env("METAL_IRCONVERTER_DYLIB", dir.join("no-msc"))
            .env_remove("PORT_SHADER_BACKEND")
            .env_remove("AW2_SHADER_BACKEND")
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("AW2_SHADER_FINGERPRINT")
            .env_remove("PORT_SHADER_SELECTION")
            .status()
            .unwrap();
        assert!(status.success(), "{target} failed in {}", dir.display());
    }
    fs::remove_dir_all(root).unwrap();
}
