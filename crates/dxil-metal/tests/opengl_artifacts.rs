//! Standalone OpenGL capture, cross-compilation, helper parity and read-only replay.
//! No Metal device or game inputs are required.
#![cfg(target_os = "macos")]
use dxil_metal::{
    manifest::{Manifest, ManifestKind, ManifestWriter},
    native::{native_namespace, native_target},
    spirv_metal::{opengl as gl, MetalToolchain},
    BackendKind, CacheConfig, ShaderPipeline,
    ShaderStage::*,
};
use std::{fs, path::Path, process::Command, sync::Arc};

const VS:&str="#version 330 core\nlayout(location=2) in vec2 p; out vec2 uv; void main(){uv=p;gl_Position=vec4(p,-0.5,1.0);}";
const FS:&str="#version 330 core\nin vec2 uv; uniform sampler2D tex; out vec4 rgba; void main(){rgba=texture(tex,uv);}";
const CS:&str="#version 430\nlayout(local_size_x=4) in; layout(std430,binding=2) buffer Data {uint bias; uint words[];} d;
void main(){uint i=gl_GlobalInvocationID.x; if(i<uint(d.words.length())) { if (false) d.words[i]=0u; else d.words[i]+=d.bias; }}";

fn exercise(dir: &Path) {
    let target = native_target().unwrap();
    let tools = MetalToolchain::discover(target).unwrap();
    let namespace = native_namespace(&tools);
    let config = |name: &str| CacheConfig {
        disk_dir: Some(dir.join(name)),
        memory_limit_bytes: 1 << 20,
    };
    let direct = ShaderPipeline::with_backend(config("direct"), BackendKind::InProcess).unwrap();
    let worker = ShaderPipeline::with_backend(config("worker"), BackendKind::Helper).unwrap();
    let capture = dir.join("capture");
    direct.set_manifest(Some(Arc::new(ManifestWriter::open(&capture).unwrap())));
    let optimized = gl::translate(CS, Compute, true, target.msl).unwrap();
    assert!(optimized.shader.optimization().branches_folded > 0);
    assert_eq!(
        gl::translate(CS, Compute, false, target.msl)
            .unwrap()
            .shader
            .optimization()
            .branches_folded,
        0
    );
    for (source, stage, optimize) in [
        (VS, Vertex, true),
        (FS, Fragment, true),
        (CS, Compute, true),
        (CS, Compute, false),
    ] {
        let want = gl::compile_offline(source, stage, optimize, &tools).unwrap();
        let key = gl::stage_key(&namespace, source, stage, optimize);
        assert_eq!(want.key, key);
        let meta = gl::validate_artifact(&want).unwrap();
        assert_eq!(meta.build.as_ref().unwrap().namespace, namespace);
        target.check_deployment(&want.metallib).unwrap();
        for pipe in [&direct, &worker] {
            let got = pipe.compile_opengl(source, stage, optimize).unwrap();
            assert!(
                *got == want,
                "different {stage:?} artifact for {:?}",
                pipe.backend()
            );
        }
        let mut wrong = want.clone();
        wrong.key ^= 1;
        assert!(gl::validate_artifact(&wrong).is_err());
        let mut damaged = want;
        *damaged.metallib.last_mut().unwrap() ^= 1;
        assert!(gl::validate_artifact(&damaged).is_err());
    }
    direct.set_manifest(None);
    let portable = dir.join("portable");
    assert_eq!(
        Manifest::export_portable(&[capture], &portable).unwrap(),
        (4, 3)
    );
    let manifest = Manifest::load_strict(&portable).unwrap();
    let reader = ShaderPipeline::with_backend(config("direct"), BackendKind::CacheOnly).unwrap();
    for entry in &manifest.entries {
        assert!(matches!(entry.kind, ManifestKind::OpenGl { .. }));
        assert!(manifest.dxil(entry).is_err());
        let bytes = manifest.input(entry).unwrap();
        entry.compile_portable(&reader, &bytes).unwrap();
        assert!(entry.compile_portable(&reader, b"changed").is_err());
    }
    assert_eq!(reader.stats().disk_hits, 4);
    assert!(reader.compile_opengl(VS, Fragment, true).is_err());
    assert!(reader.compile_opengl(VS, Vertex, false).is_err());
    assert!(reader
        .compile_opengl(&format!("{VS} "), Vertex, true)
        .is_err());
    let file = reader
        .cache()
        .entry_path(gl::stage_key(&namespace, VS, Vertex, true))
        .unwrap();
    let mut bytes = fs::read(&file).unwrap();
    bytes.pop();
    fs::write(&file, &bytes).unwrap();
    reader.cache().clear_memory();
    assert!(reader.compile_opengl(VS, Vertex, true).is_err());
    assert!(fs::read(&file).unwrap() == bytes);
    assert_eq!(reader.stats().compiles, 0);
}

#[test]
#[ignore = "requires Xcode Metal tools and macOS, iPhoneOS and simulator SDKs"]
fn standalone_gl_stages() {
    if let Some(dir) = std::env::var_os("PORT_TEST_OPENGL_TOOLS_CHILD") {
        if std::env::var_os("PORT_TEST_OPENGL_WRONG_TARGET").is_some() {
            let reader = ShaderPipeline::opengl_global().unwrap();
            // The FS remains intact. A single namespace and matching source
            // must not override an explicit platform or OS version.
            let error = reader.compile_opengl(FS, Fragment, true).unwrap_err();
            assert!(error.to_string().contains("OpenGL deployment"), "{error}");
            assert_eq!(reader.stats().compiles, 0);
            return;
        }
        exercise(Path::new(&dir));
        return;
    }
    let root = std::env::temp_dir().join(format!("opengl-tools-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for (target, wrong) in [
        ("macos-27.0", "macos-26.0"),
        ("ios-26.0", "ios-simulator-26.0"),
        ("ios-simulator-26.0", "ios-26.0"),
    ] {
        let dir = root.join(target);
        fs::create_dir(&dir).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "standalone_gl_stages",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("PORT_TEST_OPENGL_TOOLS_CHILD", &dir)
            .env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_TARGET", target)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADERD", env!("CARGO_BIN_EXE_dxil-metald"))
            .env("METAL_IRCONVERTER_DYLIB", dir.join("absent"))
            .env_remove("PORT_SHADER_BACKEND")
            .env_remove("AW2_SHADER_BACKEND")
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("AW2_SHADER_FINGERPRINT")
            .env_remove("PORT_SHADER_SELECTION")
            .env_remove("PORT_TEST_OPENGL_WRONG_TARGET");
        assert!(
            child.status().unwrap().success(),
            "{target} failed in {}",
            dir.display()
        );
        let status = child
            .env("PORT_TEST_OPENGL_WRONG_TARGET", "1")
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_CACHE", dir.join("direct"))
            .env("PORT_SHADER_TARGET", wrong)
            .env("PORT_SHADERD", dir.join("absent"))
            .env("PATH", dir.join("empty"))
            .status()
            .unwrap();
        assert!(status.success(), "{target} should reject {wrong}");
    }
    fs::remove_dir_all(root).unwrap();
}
