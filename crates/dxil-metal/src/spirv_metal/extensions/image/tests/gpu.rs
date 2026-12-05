//! Build offline, then link and execute in a fresh cache-only process using
//! the saved program manifest, library bytes and reflected requirements.

mod metal;
mod readback;

use std::{fs, path::Path, process::Command, sync::Arc};

use serde::{Deserialize, Serialize};
use spirv::ExecutionModel;

use super::{
    bytes,
    fixtures::{fragment_output, sparse_stage},
    fragment, sparse, Sample,
};
use crate::{
    hash::hash128,
    spirv_metal::{
        load_cached, toolchain, translate, MetalSlot, MetalTarget, MetalToolchain, ShaderOptions,
        ShaderSource,
    },
    CacheConfig, CompiledShader, ShaderCache,
};

const FULLSCREEN: &str = r#"
    @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
        return vec4f(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
    }
"#;
const TEXTURED: &str = r#"
    struct Out { @builtin(position) p: vec4f, @location(0) uv: vec2f }
    @vertex fn vs(@location(0) p: vec2f, @location(1) uv: vec2f) -> Out {
        return Out(vec4f(p, 0.0, 1.0), uv);
    }
"#;

const PERSPECTIVE: &str = r#"
    @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
        let x = f32((i << 1u) & 2u);
        let y = f32(i & 2u);
        let w = 2.0 + x;
        return vec4f(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.25 + 0.25 * y, 1.0) * w;
    }
"#;
const COPY_COLOR: &str = r#"
    @fragment fn fs(@location(0) color: vec4f) -> @location(0) vec4f { return color; }
"#;

#[derive(Serialize, Deserialize)]
struct Artifact {
    key: String,
    library: String,
    reflection: String,
}

impl Artifact {
    fn load(&self, cache: &ShaderCache) -> Arc<CompiledShader> {
        let key = u128::from_str_radix(&self.key, 16).unwrap();
        let c = load_cached(cache, key).unwrap();
        assert_eq!(format!("{:032x}", hash128(&c.metallib)), self.library);
        assert_eq!(c.reflection.json, self.reflection);
        c
    }
}

#[derive(Serialize, Deserialize)]
enum Program {
    Draw {
        name: String,
        vertex: Artifact,
        fragment: Artifact,
        reference: Option<Artifact>,
    },
    Dispatch(Artifact),
}

fn cache(dir: &Path) -> ShaderCache {
    ShaderCache::new(
        CacheConfig {
            disk_dir: Some(dir.to_owned()),
            ..CacheConfig::memory_only()
        },
        "image-test",
    )
}

fn validate(dir: &Path, input: &[u8]) {
    let file = dir.join("validate.spv");
    fs::write(&file, input).unwrap();
    let validator = std::env::var_os("PORT_TEST_SPIRV_VAL").unwrap_or_else(|| "spirv-val".into());
    for env in ["vulkan1.3", "vulkan1.4"] {
        assert!(Command::new(&validator)
            .args(["--target-env", env])
            .arg(&file)
            .status()
            .unwrap()
            .success());
    }
    fs::remove_file(file).unwrap();
}

fn build(
    dir: &Path,
    cache: &ShaderCache,
    tools: &MetalToolchain,
    source: ShaderSource<'_>,
    mut opts: ShaderOptions,
) -> Artifact {
    if let ShaderSource::Spirv(input) = source {
        validate(dir, input);
        // Independently check the generated function signatures, descriptor
        // loads and call sites as well. Only the final MSL is executable.
        let mut words = crate::spirv_metal::spv::words(input).unwrap();
        if super::instructions(&words).any(|(_, op, w)| {
            op == Some(spirv::Op::Capability) && w[1] == spirv::Capability::SparseResidency as u32
        }) {
            super::super::sparse::lower(&mut words).unwrap();
            validate(dir, &bytes(&words));
        }
    }
    // Preserve the original descriptor identities even with independently
    // chosen Metal slots. The readback binds only from cached reflection.
    opts.bindings.push_constant_buffer = 17;
    let t = translate(source, &opts, tools.msl_options()).unwrap();
    let c = t.compile_cached(cache, tools).unwrap();
    Artifact {
        key: format!("{:032x}", c.key),
        library: format!("{:032x}", hash128(&c.metallib)),
        reflection: c.reflection.json.clone(),
    }
}

fn originals(dir: &Path, cache: &ShaderCache, tools: &MetalToolchain) -> Vec<Program> {
    let root = std::path::PathBuf::from(
        std::env::var_os("PORT_TEST_VULKAN_SAMPLES")
            .expect("set PORT_TEST_VULKAN_SAMPLES to the pinned Vulkan-Samples shaders directory"),
    );
    let cases = [
        ("sparse_image/glsl/sparse", "sparse_image/glsl/sparse"),
        ("sparse_image/hlsl/sparse", "sparse_image/hlsl/sparse"),
        ("sparse_image/slang/sparse", "sparse_image/slang/sparse"),
        (
            "fragment_shading_rate/glsl/scene",
            "fragment_shading_rate/glsl/scene",
        ),
        (
            "fragment_shading_rate/hlsl/scene",
            "fragment_shading_rate/hlsl/scene",
        ),
        (
            "fragment_shading_rate/slang/scene",
            "fragment_shading_rate/slang/scene",
        ),
        (
            "fragment_shading_rate_dynamic/scene",
            "fragment_shading_rate_dynamic/scene",
        ),
        (
            "fragment_density_map/forward",
            "fragment_density_map/forward_debug",
        ),
        (
            "fragment_density_map/quad_uvw",
            "fragment_density_map/sky_debug",
        ),
    ];
    let mut programs = Vec::new();
    for (vs, fs) in cases {
        let v = fs::read(root.join(format!("{vs}.vert.spv"))).unwrap();
        let f = fs::read(root.join(format!("{fs}.frag.spv"))).unwrap();
        for optimize in [false, true] {
            let mut opts = ShaderOptions {
                optimize,
                ..Default::default()
            };
            // Use the positive-height Vulkan viewport convention. Metal's
            // window Y axis is reversed relative to that clip transform.
            let vertex = build(
                dir,
                cache,
                tools,
                ShaderSource::Spirv(&v),
                ShaderOptions {
                    flip_spirv_y: true,
                    ..opts.clone()
                },
            );
            if !fs.ends_with("sky_debug") {
                opts.bindings.slots.insert((0, 1), MetalSlot::Texture(5));
                opts.bindings.combined_samplers.insert((0, 1), 3);
            }
            let reference = fs.ends_with("sky_debug").then(|| {
                let b = fs::read(root.join("fragment_density_map/sky.frag.spv")).unwrap();
                build(dir, cache, tools, ShaderSource::Spirv(&b), opts.clone())
            });
            let fragment = build(dir, cache, tools, ShaderSource::Spirv(&f), opts);
            programs.push(Program::Draw {
                name: fs.into(),
                vertex,
                fragment,
                reference,
            });
        }
    }
    programs
}

fn controls(dir: &Path, cache: &ShaderCache, tools: &MetalToolchain) -> Vec<Program> {
    let mut programs = Vec::new();
    let cases = [
        Sample::Coarse,
        Sample::Level,
        Sample::Offset,
        Sample::Gradient,
        Sample::Implicit,
        Sample::Bias,
    ]
    .into_iter()
    .map(|mode| (format!("control/{mode:?}"), TEXTURED, sparse(mode)))
    .chain([
        ("control/rate".into(), FULLSCREEN, fragment(false)),
        ("control/density".into(), FULLSCREEN, fragment(true)),
        (
            "control/position".into(),
            PERSPECTIVE,
            fragment_output(false, true),
        ),
    ]);
    for (name, vs, words) in cases {
        let mut opts = ShaderOptions::default();
        let vertex = build(dir, cache, tools, ShaderSource::Wgsl(vs), opts.clone());
        if vs == TEXTURED {
            opts.bindings.slots.insert((2, 3), MetalSlot::Texture(5));
            opts.bindings.slots.insert((1, 4), MetalSlot::Sampler(3));
        }
        let fragment = build(dir, cache, tools, ShaderSource::Spirv(&bytes(&words)), opts);
        programs.push(Program::Draw {
            name,
            vertex,
            fragment,
            reference: None,
        });
    }
    let mut opts = ShaderOptions::default();
    opts.bindings.slots.insert((2, 3), MetalSlot::Texture(5));
    opts.bindings.slots.insert((1, 4), MetalSlot::Sampler(3));
    let vertex = bytes(&sparse_stage(Sample::Level, ExecutionModel::Vertex));
    programs.push(Program::Draw {
        name: "control/vertex".into(),
        vertex: build(
            dir,
            cache,
            tools,
            ShaderSource::Spirv(&vertex),
            opts.clone(),
        ),
        fragment: build(
            dir,
            cache,
            tools,
            ShaderSource::Wgsl(COPY_COLOR),
            ShaderOptions::default(),
        ),
        reference: None,
    });
    opts.bindings.slots.insert((0, 6), MetalSlot::Buffer(9));
    let compute = bytes(&sparse_stage(Sample::Level, ExecutionModel::GLCompute));
    programs.push(Program::Dispatch(build(
        dir,
        cache,
        tools,
        ShaderSource::Spirv(&compute),
        opts,
    )));
    programs
}

fn run(test: &str, produce: fn(&Path, &ShaderCache, &MetalToolchain) -> Vec<Program>) {
    if toolchain::cache_only() {
        assert!(MetalToolchain::discover(MetalTarget::macos(26, 0)).is_err());
        let programs: Vec<Program> =
            serde_json::from_slice(&fs::read("programs.json").unwrap()).unwrap();
        let cache = cache(Path::new("."));
        assert!(load_cached(&cache, u128::MAX).is_err());
        let gpu = metal::Gpu::new();
        for program in &programs {
            match program {
                Program::Draw {
                    name,
                    vertex,
                    fragment,
                    reference,
                } => {
                    let v = vertex.load(&cache);
                    let f = fragment.load(&cache);
                    eprintln!(
                        "linking {name} vertex={} fragment={}",
                        vertex.key, fragment.key
                    );
                    let reference = reference.as_ref().map(|a| a.load(&cache));
                    readback::check(&gpu, name, &v, &f, reference.as_deref());
                }
                Program::Dispatch(stage) => {
                    eprintln!("linking control/compute kernel={}", stage.key);
                    readback::compute(&gpu, &stage.load(&cache));
                }
            }
        }
        let stats = cache.stats();
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits >= programs.len() as u64);
        eprintln!(
            "{} programs passed, {} disk hits, {} memory hits, zero compiles, missing key declined",
            programs.len(),
            stats.disk_hits,
            stats.memory_hits
        );
        fs::write("completed", programs.len().to_string()).unwrap();
        return;
    }
    let dir = toolchain::Scratch::new().unwrap();
    let tools = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
    eprintln!("offline producer {}", tools.identity());
    let programs = produce(&dir.0, &cache(&dir.0), &tools);
    assert!(!programs.is_empty());
    fs::write(
        dir.0.join("programs.json"),
        serde_json::to_vec(&programs).unwrap(),
    )
    .unwrap();
    let empty = dir.0.join("empty");
    fs::create_dir(&empty).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("spirv_metal::extensions::image::tests::gpu::{test}"),
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .current_dir(&dir.0)
        .env("HOME", &empty)
        .env("PATH", &empty)
        .env_remove("PORT_TEST_VULKAN_SAMPLES")
        .env_remove("PORT_TEST_SPIRV_VAL")
        .env("PORT_SHADER_CACHE", &dir.0)
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_BACKEND", "cache-only")
        .status()
        .unwrap();
    assert!(status.success(), "cache-only GPU child failed: {status}");
    assert_eq!(
        fs::read_to_string(dir.0.join("completed")).unwrap(),
        programs.len().to_string()
    );
}

#[test]
#[ignore = "requires spirv-val, Xcode and a physical Metal 4 GPU with sparse textures"]
fn authored_readback() {
    run("authored_readback", controls);
}

#[test]
#[ignore = "also requires PORT_TEST_VULKAN_SAMPLES pointing to revision 65d2ec56"]
fn original_pairs_readback() {
    run("original_pairs_readback", originals);
}
