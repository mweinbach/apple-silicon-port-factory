//! Alternate inputs only. See tools/spirv-reference/RECOVERY.md for provenance.
//! Neither these bytes nor these draws enter the original Vulkan inventory.

use super::*;
use crate::vulkan_store::digest;
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

const PINS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tools/spirv-reference/recovery.json"
));
const ROOT: &str = "PORT_TEST_VULKAN_RECOVERY";
type Keys = BTreeMap<String, (String, String)>;

fn disk(dir: &Path) -> ShaderCache {
    ShaderCache::new(
        CacheConfig {
            disk_dir: Some(dir.join("libraries")),
            ..CacheConfig::memory_only()
        },
        "vulkan-recovery-test",
    )
}

#[test]
#[ignore = "run recover-samples.py first, requires spirv-val, Xcode Metal tools and physical Metal 4"]
fn recovered_vulkan_samples() {
    if toolchain::cache_only() {
        return replay();
    }
    let root =
        std::env::var_os(ROOT).expect("set PORT_TEST_VULKAN_RECOVERY to recover-samples.py output");
    let pins: Value = serde_json::from_str(PINS).unwrap();
    let target = MetalTarget::macos(26, 0);
    let tools = MetalToolchain::discover(target).unwrap();
    for optimize in [false, true] {
        let work = toolchain::Scratch::new().unwrap();
        let cache = disk(&work.0);
        let mut keys = Keys::new();
        for (name, pin) in pins["files"].as_object().unwrap() {
            let kind = if pin.get("predecessor").is_some() {
                "predecessor"
            } else {
                "recompiled"
            };
            let bytes = fs::read(Path::new(&root).join(kind).join(name)).unwrap();
            assert_eq!(digest(&bytes), pin[kind].as_str().unwrap(), "{name}");
            validate_spirv(&bytes);
            let opts = ShaderOptions {
                optimize,
                ..selected("main")
            };
            let t = prepare(ShaderSource::Spirv(&bytes), &opts)
                .unwrap()
                .emit_vulkan(&opts.bindings, tools.msl_options())
                .unwrap();
            assert!(t.requirements().is_empty());
            let shader = t.compile_cached(&cache, &tools).unwrap();
            target.check_deployment(&shader.metallib).unwrap();
            let key = format!("{:032x}", shader.key);
            let sha = digest(&shader.metallib);
            eprintln!("{kind}/{name} optimize={optimize} key={key} metallib={sha}");
            let stem = Path::new(name).file_stem().unwrap().to_str().unwrap();
            assert!(keys.insert(stem.into(), (key, sha)).is_none());
        }
        assert_eq!((keys.len(), cache.stats().compiles), (5, 5));
        fs::write(work.0.join("keys"), serde_json::to_vec(&keys).unwrap()).unwrap();
        let empty = work.0.join("empty");
        fs::create_dir(&empty).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "spirv_metal::checks::gpu::recovery::recovered_vulkan_samples",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .current_dir(&work.0)
            .env_remove(ROOT)
            .env_remove("PORT_TEST_VULKAN_SAMPLES")
            .env("HOME", &empty)
            .env("PATH", &empty)
            .env("PORT_SHADER_CACHE", &empty)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADER_BACKEND", "cache-only")
            .status()
            .unwrap();
        assert!(status.success());
        // A misspelled --exact filter also exits zero.
        assert!(work.0.join("readbacks-passed").is_file());
    }
}

struct Stage {
    library: Library,
    name: String,
    bindings: Vec<Value>,
}

impl Stage {
    fn slot(&self, binding: u32, kind: &str) -> usize {
        let b = self
            .bindings
            .iter()
            .find(|b| b["set"] == 0 && b["binding"] == binding && b["metal"] == kind)
            .expect("missing reflected binding");
        b["index"].as_u64().unwrap().try_into().unwrap()
    }
}

fn replay() {
    assert!(std::env::var_os(ROOT).is_none());
    assert!(MetalToolchain::discover(MetalTarget::macos(26, 0)).is_err());
    let gpu = Gpu::new();
    let cache = disk(Path::new("."));
    let keys: Keys = serde_json::from_slice(&fs::read("keys").unwrap()).unwrap();
    let mut stages = BTreeMap::new();
    for (name, (key, sha)) in keys {
        let key = u128::from_str_radix(&key, 16).unwrap();
        let hit = load_cached(&cache, key).unwrap();
        assert_eq!(hit.key, key);
        assert_eq!(digest(&hit.metallib), sha);
        let meta: Value = serde_json::from_str(&hit.reflection.json).unwrap();
        assert_eq!(meta["binding_abi"], "direct-metal-v1");
        assert!(meta["sizes_buffer"].is_null() && meta["push_constant_buffer"].is_null());
        stages.insert(
            name,
            Stage {
                library: gpu.load(key, &hit.metallib),
                name: hit.function_name.clone(),
                bindings: meta["bindings"].as_array().unwrap().clone(),
            },
        );
    }
    let miss = load_cached(&cache, 0)
        .err()
        .expect("unexpected hit")
        .to_string();
    assert!(miss.contains("cache-only miss"), "{miss}");
    hlsl(
        &gpu,
        &stages["skybox.vert"],
        &stages["object.vert"],
        &stages["skybox.frag"],
    );
    grid(&gpu, &stages["grid.vert"], &stages["grid.frag"]);
    assert!(std::sync::LazyLock::get(&gpu.tools).is_none());
    let stats = cache.stats();
    assert_eq!((stats.disk_hits, stats.compiles), (5, 0));
    eprintln!(
        "{} matching library hits, miss rejected, {} source compiles",
        stats.disk_hits, stats.compiles
    );
    fs::write("readbacks-passed", []).unwrap();
}

type Pixel = [f32; 4];
const N: usize = 16;
const FORMAT: MTLPixelFormat = MTLPixelFormat::RGBA32Float;
const CLEAR: Pixel = [-7., -7., -7., -7.];

fn floats(gpu: &Gpu, data: &[f32]) -> Buffer {
    gpu.buffer(&data.iter().map(|x| x.to_bits()).collect::<Vec<_>>())
}

struct Cube {
    vertices: Buffer,
    texture: Texture,
    sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
}

fn draw(
    gpu: &Gpu,
    vs: &Stage,
    fs: &Stage,
    uniforms: &[f32],
    start: usize,
    cube: Option<&Cube>,
    expected: impl Fn(f32, f32) -> Pixel,
) {
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&function(&vs.library, &vs.name)));
    desc.setFragmentFunctionDescriptor(Some(&function(&fs.library, &fs.name)));
    desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
    let image = unsafe {
        desc.setRasterSampleCount(1);
        desc.colorAttachments()
            .objectAtIndexedSubscript(0)
            .setPixelFormat(FORMAT);
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            FORMAT, N, N, false,
        )
    };
    image.setStorageMode(MTLStorageMode::Shared);
    image.setUsage(MTLTextureUsage::RenderTarget);
    let dst = gpu.device.newTextureWithDescriptor(&image).unwrap();
    let table = gpu.table();
    let uniform = floats(gpu, uniforms);
    assert_eq!(vs.bindings.len(), 1);
    assert_eq!(vs.bindings[0]["min_bytes"], std::mem::size_of_val(uniforms));
    let slot = vs.slot(0, "buffer");
    unsafe { table.setAddress_atIndex(uniform.gpuAddress(), slot) }
    let mut buffers = vec![&uniform];
    let mut textures = vec![&dst];
    let count = if let Some(cube) = cube {
        assert_ne!(slot, 6);
        assert_eq!(fs.bindings.len(), 2);
        assert!(fs.bindings.iter().all(|b| b["combined"] == true));
        let vd = MTLVertexDescriptor::new();
        unsafe {
            let a = vd.attributes().objectAtIndexedSubscript(0);
            a.setFormat(MTLVertexFormat::Float3);
            a.setBufferIndex(6);
            vd.layouts().objectAtIndexedSubscript(6).setStride(12);
            table.setAddress_atIndex(cube.vertices.gpuAddress(), 6);
            table.setTexture_atIndex(cube.texture.gpuResourceID(), fs.slot(1, "texture"));
            table.setSamplerState_atIndex(cube.sampler.gpuResourceID(), fs.slot(1, "sampler"));
        }
        desc.setVertexDescriptor(Some(&vd));
        buffers.push(&cube.vertices);
        textures.push(&cube.texture);
        3
    } else {
        assert!(fs.bindings.is_empty());
        6
    };
    let pso = gpu.pipelines.render_pipeline(None, &desc).unwrap();
    gpu.run(&buffers, &textures, |cb| {
        let pass = MTL4RenderPassDescriptor::new();
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(&dst));
        color.setLoadAction(MTLLoadAction::Clear);
        color.setStoreAction(MTLStoreAction::Store);
        color.setClearColor(MTLClearColor {
            red: -7.,
            green: -7.,
            blue: -7.,
            alpha: -7.,
        });
        let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
        enc.setRenderPipelineState(&pso);
        enc.setArgumentTable_atStages(&table, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
        enc.setViewport(MTLViewport {
            originX: 0.,
            originY: 0.,
            width: N as f64,
            height: N as f64,
            znear: 0.,
            zfar: 1.,
        });
        enc.setScissorRect(MTLScissorRect {
            x: 2,
            y: 2,
            width: N - 4,
            height: N - 4,
        });
        unsafe {
            enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, start, count)
        }
        enc.endEncoding();
    });
    let mut pixels = [[f32::NAN; 4]; N * N];
    // Shared RGBA32Float storage, after completion. Every row has N float4 values.
    unsafe {
        dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::from(&mut pixels).cast(),
            N * 16,
            square(N),
            0,
        );
    }
    let ndc = |i: usize| (2 * i + 1) as f32 / N as f32 - 1.;
    let mut max_error = 0f32;
    for (i, got) in pixels.iter().copied().enumerate() {
        let (x, y) = (i % N, i / N);
        if !(2..N - 2).contains(&x) || !(2..N - 2).contains(&y) {
            assert_eq!(got, CLEAR, "scissor guard ({x},{y})");
            continue;
        }
        let want = expected(ndc(x), -ndc(y));
        if cube.is_some() {
            assert_eq!(got, want, "cube face ({x},{y})");
        } else {
            for (a, b) in got.into_iter().zip(want) {
                let error = (a - b).abs();
                assert!(
                    error < 1e-5,
                    "grid ({x},{y}) got {got:?}, expected {want:?}"
                );
                max_error = max_error.max(error);
            }
        }
    }
    let bytes: Vec<_> = pixels
        .iter()
        .flatten()
        .flat_map(|x| x.to_le_bytes())
        .collect();
    eprintln!(
        "start={start} pixels={} max_error={max_error} rgba32f={}",
        pixels.len(),
        digest(&bytes)
    );
}

// +X, -X, +Y, -Y, +Z, -Z. One texel and one mip per face make the
// implicit LOD immaterial. Keep every expected direction away from ties.
const FACES: [Pixel; 6] = [
    [1., 0., 0., 1.],
    [0., 1., 0., 1.],
    [0., 0., 1., 1.],
    [1., 1., 0., 1.],
    [1., 0., 1., 1.],
    [0., 1., 1., 1.],
];

fn face(dir: [f32; 3]) -> Pixel {
    let a = dir.map(f32::abs);
    let i = (0..3)
        .find(|&i| a[i] > a[(i + 1) % 3] && a[i] > a[(i + 2) % 3])
        .expect("ambiguous cube face");
    FACES[2 * i + usize::from(dir[i] < 0.)]
}

fn hlsl(gpu: &Gpu, sky: &Stage, object: &Stage, fragment: &Stage) {
    let desc = unsafe {
        MTLTextureDescriptor::textureCubeDescriptorWithPixelFormat_size_mipmapped(FORMAT, 1, false)
    };
    desc.setUsage(MTLTextureUsage::ShaderRead);
    desc.setStorageMode(MTLStorageMode::Shared);
    let texture = gpu.device.newTextureWithDescriptor(&desc).unwrap();
    for (i, texel) in FACES.iter().enumerate() {
        // Each slice is a single RGBA32Float texel. No GPU users yet.
        unsafe {
            texture.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                square(1),
                0,
                i,
                NonNull::from(texel).cast(),
                16,
                16,
            );
        }
    }
    let sd = MTLSamplerDescriptor::new();
    sd.setSupportArgumentBuffers(true);
    sd.setMinFilter(MTLSamplerMinMagFilter::Nearest);
    sd.setMagFilter(MTLSamplerMinMagFilter::Nearest);
    let sampler = gpu.device.newSamplerStateWithDescriptor(&sd).unwrap();

    // Permute the direction axes into the clip plane. A translation before
    // scaling distinguishes matrix order. The subpixel shifts avoid ties.
    for axis in 0..3 {
        for sign in [-1., 1.] {
            let (s, t) = ((axis + 1) % 3, (axis + 2) % 3);
            let position = |u: f32, v: f32| {
                let mut p = [0.; 3];
                p[axis] = sign;
                p[s] = 2. * u + 0.25;
                p[t] = v - 0.125;
                p
            };
            let tri = [position(-1., -1.), position(3., -1.), position(-1., 3.)];
            let cube = Cube {
                vertices: floats(gpu, &tri.repeat(2).concat()),
                texture: texture.clone(),
                sampler: sampler.clone(),
            };
            let projection = [
                [0.5, 0., 0., 0.],
                [0., 1., 0., 0.],
                [0., 0., 0.5, 0.],
                [-1. / 32., -1. / 16., 0., 1.],
            ];
            let mut model = [[0.; 4]; 4];
            model[s][0] = 1.;
            model[t][1] = 1.;
            model[axis][2] = sign;
            model[3] = [-0.25, 0.125, 0., 1.];
            let ubo = [projection, model].concat().concat();
            eprintln!("skybox axis={axis} sign={sign}");
            draw(gpu, sky, fragment, &ubo, 0, Some(&cube), |x, y| {
                face(position(x + 1. / 32., y + 1. / 16.))
            });
            if axis == 2 && sign > 0. {
                // No HLSL object fragment exists. Observe location zero with
                // the recovered cube sampler. Its face identifies the largest
                // interpolated color component on each half of the RGB table.
                eprintln!("object vertex probes");
                for start in [0, 3] {
                    draw(gpu, object, fragment, &ubo, start, Some(&cube), |x, y| {
                        let g = (x + 1. / 32. + 1.) / 4.;
                        let b = (y + 1. / 16. + 1.) / 4.;
                        let r = 1. - g - b;
                        face(if start == 0 { [r, g, b] } else { [b, g, r] })
                    });
                }
            }
        }
    }
}

fn grid(gpu: &Gpu, vs: &Stage, fs: &Stage) {
    // Column-major host matrices. At world Y=0 the ray parameter is affine
    // in X. Every quad takes the same branch, including helper invocations.
    // Non-unit homogeneous W exercises the divide in both unprojections.
    let (tx, tz, slope, shift) = (1. / 16., -1. / 32., 1. / 8., 0.5);
    let view = [
        [1., 0., slope, 0.],
        [0., 0., 1., 0.],
        [0., 1., 0., 0.],
        [-tx, -tz, shift, 1.],
    ];
    for (start, base) in [(0, 0.125), (7, 0.375), (0, 1.375)] {
        let projection = [
            [0.25, 0., 0., 0.],
            [0., 0.5, 0., 0.],
            [0., 0., 0.125, 0.],
            [0., 0., base / 2., 0.5],
        ];
        let inverse = [
            [4., -4. * slope, 0., 0.],
            [0., 0., 2., 0.],
            [0., 8., 0., 0.],
            [2. * tx, -2. * (4. * base + slope * tx + shift), 2. * tz, 2.],
        ];
        let ubo = [projection, view, [[0.; 4]; 4], inverse].concat().concat();
        eprintln!("grid base={base}");
        draw(gpu, vs, fs, &ubo, start, None, |u, v| {
            let (x, z) = (2. * u + tx, v + tz);
            let t = base + (slope * x + shift) / 4.;
            if t >= 1. {
                return [0.; 4];
            }
            // For this affine intersection, either derivative granularity
            // yields one pixel step. Measure distance to the nearest grid line.
            let (dx, dz) = (4. / N as f32, 2. / N as f32);
            let dist = ((x - x.round()).abs() / dx).min((z - z.round()).abs() / dz);
            let axis = |a: f32, step: f32| if a.abs() < step { 1. } else { 0.5 };
            [
                axis(z, dz),
                axis(x, dx),
                0.5,
                (1. - dist.min(1.)) * (3. * t - 0.5),
            ]
        });
    }
}
