use super::*;
use dxil_metal::{vulkan_store::digest, CacheConfig, ShaderCache};
use serde_json::{json, Value};
use std::{env, fs, path::PathBuf, process::Command};

pub fn dir() -> PathBuf {
    env::var_os("PORT_TEST_TENSOR_DIR")
        .expect("set PORT_TEST_TENSOR_DIR")
        .into()
}
pub fn samples() -> PathBuf {
    PathBuf::from(
        env::var_os("PORT_TEST_VULKAN_SAMPLES")
            .expect("set PORT_TEST_VULKAN_SAMPLES to the shaders directory"),
    )
    .join("tensor_and_data_graph")
}
pub fn cache() -> ShaderCache {
    ShaderCache::new(
        CacheConfig {
            disk_dir: Some(dir().join("cache")),
            memory_limit_bytes: 0,
        },
        "arm-tensor-test",
    )
}
pub fn validate(name: &str, bytes: &[u8]) {
    let file = dir().join(format!("{name}.spv"));
    fs::write(&file, bytes).unwrap();
    for target in ["vulkan1.3", "vulkan1.4"] {
        let result =
            Command::new(env::var_os("PORT_TEST_SPIRV_VAL").expect("set PORT_TEST_SPIRV_VAL to spirv-val"))
                .args(["--target-env", target])
                .arg(&file)
                .output()
                .unwrap();
        assert!(
            result.status.success(),
            "{name} {target}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

pub fn record(name: &str, info: Value) {
    fs::write(
        dir().join(format!("{name}.json")),
        serde_json::to_vec_pretty(&info).unwrap(),
    )
    .unwrap();
}

pub fn read(name: &str) -> Value {
    serde_json::from_slice(&fs::read(dir().join(format!("{name}.json"))).unwrap()).unwrap()
}

pub const SHADERS: [(&str, &str); 4] = [
    (
        "pre",
        "compute_shaders_with_tensors/glsl/preprocessing.comp.spv",
    ),
    (
        "post",
        "compute_shaders_with_tensors/glsl/postprocessing.comp.spv",
    ),
    ("two", "glsl/visualization_two_tensors.comp.spv"),
    (
        "three",
        "compute_shaders_with_tensors/glsl/visualization_three_tensors.comp.spv",
    ),
];

#[test]
#[ignore = "requires the external Vulkan-Samples shaders, spirv-val and Xcode Metal"]
fn build_tensor_stages() {
    fs::create_dir_all(dir()).unwrap();
    let tools = sm::MetalToolchain::discover(sm::MetalTarget::macos(26, 0)).unwrap();
    let cache = cache();
    let build = |name: &str, source: Vec<u8>, options: ShaderOptions| {
        validate(name, &source);
        let shader = sm::prepare(ShaderSource::Spirv(&source), &options)
            .unwrap()
            .emit_vulkan(&options.bindings, tools.msl_options())
            .unwrap();
        Interface::parse(&shader.requirements()[REQUIREMENT]).unwrap();
        fs::write(
            dir().join(format!("{name}.metal")),
            &shader.translation().msl_source,
        )
        .unwrap();
        let result = shader.compile_cached(&cache, &tools).unwrap();
        let sha = digest(&source);
        record(
            name,
            json!({"source":sha,"key":format!("{:032x}",result.key),"library":digest(&result.metallib),
            "reflection":serde_json::from_str::<Value>(&result.reflection.json).unwrap()}),
        );
        eprintln!("{name} {sha} {} offline bytes", result.metallib.len());
    };
    for (name, rel) in SHADERS {
        build(
            name,
            fs::read(samples().join(rel)).unwrap(),
            ShaderOptions::default(),
        );
    }
    for (name, model) in [
        ("edges", Model::GLCompute),
        ("vertex", Model::Vertex),
        ("fragment", Model::Fragment),
    ] {
        build(name, bytes(&shader(model)), options(model));
    }
}
