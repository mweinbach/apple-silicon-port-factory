//! Original, digest-pinned Vulkan-Samples stages. The producer validates and
//! compiles offline. A fresh process reconstructs the entire draw from cache
//! reflection and keys with no source directory, compiler search path or
//! translation fallback. The vertex controls supply inputs only to fragments
//! tested alone. The three descriptor-heap pairs use both original stages.

use super::*;
use crate::spirv_metal::extensions::arrays::metal::Snapshot;
use std::collections::BTreeMap;

type Color = [u8; 4];
const RED: Color = [255, 0, 0, 255];
const GREEN: Color = [0, 255, 0, 255];
const BLUE: Color = [0, 0, 255, 255];
const YELLOW: Color = [255, 255, 0, 255];
const CLEAR: Color = [255, 0, 255, 255];

#[test]
#[ignore = "pinned Vulkan-Samples shaders, spirv-val, offline Metal tools and physical Metal 4"]
fn original_array_stages() {
    if toolchain::cache_only() {
        assert!(std::env::var_os("PORT_TEST_VULKAN_SAMPLES").is_none());
        return replay();
    }
    let tools = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
    let controls = tools.compile(include_str!("controls.metal")).unwrap();
    let inputs = include_str!("samples.sha256")
        .lines()
        .map(|line| {
            let (hash, path) = line.split_once("  ").unwrap();
            (path, pinned_sample(path, hash))
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(inputs.len(), 22);
    for optimize in [false, true] {
        let root = toolchain::Scratch::new().unwrap();
        let cache = disk(root.0.join("cache"));
        let mut keys = String::new();
        let opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        for (name, bytes) in &inputs {
            let t = translate(ShaderSource::Spirv(bytes), &opts, tools.msl_options())
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            let shader = t
                .compile_cached(&cache, &tools)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            keys.push_str(&format!("{:032x} {name}\n", shader.key));
        }
        assert_eq!(cache.stats().compiles, 22);
        std::fs::write(root.0.join("keys"), keys).unwrap();
        std::fs::write(root.0.join("controls.metallib"), &controls).unwrap();
        let empty = root.0.join("empty");
        std::fs::create_dir(&empty).unwrap();
        eprintln!("Replaying pinned array stages, optimize {optimize}");
        checked(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "spirv_metal::checks::gpu::descriptor_arrays::samples::original_array_stages",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .current_dir(&root.0)
                .env_remove("PORT_TEST_VULKAN_SAMPLES")
                .env("HOME", &empty)
                .env("PATH", &empty)
                .env("PORT_SHADER_CACHE", &empty)
                .env("PORT_SHADER_CACHE_FALLBACK", "0")
                .env("PORT_SHADER_BACKEND", "cache-only"),
        );
        assert_eq!(
            std::fs::read_to_string(root.0.join("readbacks")).unwrap(),
            "22"
        );
    }
}

struct Stage {
    lib: Library,
    name: String,
    abi: DescriptorArrays,
    direct: BTreeMap<(u32, u32), MetalSlot>,
    push: Option<u8>,
}

fn replay() {
    assert!(toolchain::cache_only());
    assert!(MetalToolchain::discover(MetalTarget::macos(26, 0)).is_err());
    let gpu = Gpu::new();
    let root = std::env::current_dir().unwrap();
    let cache = disk(root.join("cache"));
    let controls = library_from_file(&gpu.device, &root.join("controls.metallib")).unwrap();
    let mut stages = BTreeMap::new();
    for line in std::fs::read_to_string("keys").unwrap().lines() {
        let (hex, name) = line.split_once(' ').unwrap();
        let key = u128::from_str_radix(hex, 16).unwrap();
        let hit = load_cached(&cache, key).unwrap();
        assert_eq!(hit.key, key);
        let abi = DescriptorArrays::from_reflection(&hit.reflection).unwrap();
        let meta: serde_json::Value = serde_json::from_str(&hit.reflection.json).unwrap();
        assert_eq!(meta["requirements"].as_object().unwrap().len(), 1);
        assert_eq!(meta["binding_abi"], "direct-metal-arrays-v1");
        assert!(meta["sizes_buffer"].is_null());
        let mut direct = BTreeMap::new();
        for b in meta["bindings"].as_array().unwrap() {
            if b["descriptor_array"] == true {
                continue;
            }
            let slot = u8::try_from(b["index"].as_u64().unwrap()).unwrap();
            let slot = match b["metal"].as_str().unwrap() {
                "texture" => MetalSlot::Texture(slot),
                "sampler" => MetalSlot::Sampler(slot),
                "buffer" => MetalSlot::Buffer(slot),
                other => panic!("unexpected direct binding {other}"),
            };
            let key = (
                b["set"].as_u64().unwrap() as u32,
                b["binding"].as_u64().unwrap() as u32,
            );
            assert!(direct.insert(key, slot).is_none());
        }
        let stage = Stage {
            lib: gpu.load(key, &hit.metallib),
            name: hit.function_name.clone(),
            abi,
            direct,
            push: meta["push_constant_buffer"]
                .as_u64()
                .map(|n| u8::try_from(n).unwrap()),
        };
        assert!(stages.insert(name.to_owned(), stage).is_none());
    }
    assert!(load_cached(&cache, 0).is_err());
    assert_eq!((cache.stats().disk_hits, cache.stats().compiles), (22, 0));
    let mut count = 0;
    for (name, frag) in &stages {
        if !name.ends_with(".frag.spv") {
            continue;
        }
        if name.starts_with("descriptor_heap/") {
            let vertex = name.replace(".frag.spv", ".vert.spv");
            cube(&gpu, &stages[&vertex], frag);
            eprintln!("paired readback passed for {vertex} and {name}");
            count += 2;
        } else {
            fragment(&gpu, &controls, name, frag);
            eprintln!("fragment readback passed for {name}");
            count += 1;
        }
    }
    assert_eq!(count, 22);
    assert!(std::sync::LazyLock::get(&gpu.tools).is_none());
    eprintln!("22 original stage disk hits, miss rejected, zero source compiles");
    std::fs::write("readbacks", count.to_string()).unwrap();
}

type Arguments = Retained<ProtocolObject<dyn MTL4ArgumentTable>>;

fn address(table: &Arguments, slot: u8, b: &Buffer) {
    unsafe { table.setAddress_atIndex(b.gpuAddress(), slot.into()) }
}

struct Draw<'a> {
    vs: (&'a Library, &'a str),
    fs: &'a Stage,
    vt: &'a Arguments,
    ft: &'a Arguments,
    vertex: Option<&'a Snapshot>,
    fragment: &'a mut Snapshot,
    buffers: &'a [&'a Buffer],
    textures: &'a [&'a Texture],
    vertices: usize,
    instance: usize,
}

fn draw(gpu: &Gpu, d: Draw<'_>, late: impl FnOnce(&mut Snapshot), expected: [Color; 2]) {
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&function(d.vs.0, d.vs.1)));
    desc.setFragmentFunctionDescriptor(Some(&function(&d.fs.lib, &d.fs.name)));
    desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
    unsafe {
        desc.setRasterSampleCount(1);
        desc.colorAttachments()
            .objectAtIndexedSubscript(0)
            .setPixelFormat(MTLPixelFormat::RGBA8Unorm);
        if d.vertex.is_some() {
            let vd = MTLVertexDescriptor::new();
            for (i, format, offset) in [
                (0, MTLVertexFormat::Float3, 0),
                (1, MTLVertexFormat::Float2, 12),
            ] {
                let attr = vd.attributes().objectAtIndexedSubscript(i);
                attr.setFormat(format);
                attr.setOffset(offset);
                attr.setBufferIndex(6);
            }
            vd.layouts().objectAtIndexedSubscript(6).setStride(20);
            desc.setVertexDescriptor(Some(&vd));
        }
    }
    let pso = gpu.pipelines.render_pipeline(None, &desc).unwrap();
    let resident = gpu
        .device
        .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
        .unwrap();
    if let Some(v) = d.vertex {
        unsafe { v.bind(d.vt) }
        v.add_residency(&resident);
    }
    unsafe { d.fragment.bind(d.ft) }
    let dst = gpu.texture(8, MTLTextureUsage::RenderTarget);
    let mut textures = d.textures.to_vec();
    textures.push(&dst);
    gpu.run(d.buffers, &textures, |cb| {
        let pass = MTL4RenderPassDescriptor::new();
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(&dst));
        color.setLoadAction(MTLLoadAction::Clear);
        color.setStoreAction(MTLStoreAction::Store);
        color.setClearColor(MTLClearColor {
            red: 1.,
            green: 0.,
            blue: 1.,
            alpha: 1.,
        });
        let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
        enc.setRenderPipelineState(&pso);
        enc.setArgumentTable_atStages(d.vt, MTLRenderStages::Vertex);
        enc.setArgumentTable_atStages(d.ft, MTLRenderStages::Fragment);
        enc.setViewport(MTLViewport {
            originX: 0.,
            originY: 0.,
            width: 8.,
            height: 8.,
            znear: 0.,
            zfar: 1.,
        });
        enc.setScissorRect(MTLScissorRect {
            x: 2,
            y: 2,
            width: 4,
            height: 4,
        });
        unsafe {
            enc.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::Triangle,
                0,
                d.vertices,
                1,
                d.instance,
            )
        }
        enc.endEncoding();
        late(d.fragment);
        d.fragment.add_residency(&resident);
        resident.commit();
        cb.useResidencySet(&resident);
    });
    let mut pixels = [[0u8; 4]; 64];
    unsafe {
        dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::from(&mut pixels).cast(),
            32,
            square(8),
            0,
        )
    };
    for (i, pixel) in pixels.iter().enumerate() {
        let (x, y) = (i % 8, i / 8);
        let want = if (2..6).contains(&x) && (2..6).contains(&y) {
            expected[usize::from(x >= 4)]
        } else {
            CLEAR
        };
        assert_eq!(*pixel, want, "pixel ({x},{y})");
    }
}

fn cube(gpu: &Gpu, vs: &Stage, fs: &Stage) {
    let rg = pixels(gpu, RED, GREEN);
    let by = pixels(gpu, BLUE, YELLOW);
    let clamp = sampler(gpu, false);
    let repeat = sampler(gpu, true);
    let textures = [Descriptor::Texture(&rg), Descriptor::Texture(&by)];
    let samplers = [Descriptor::Sampler(&clamp), Descriptor::Sampler(&repeat)];
    let mut frag = fs
        .abi
        .snapshot(
            &gpu.device,
            &[binding(1, 0, 2, &textures), binding(2, 0, 2, &samplers)],
        )
        .unwrap();
    assert!(fs.direct.is_empty() && vs.direct.is_empty());
    let vertices = gpu.buffer(
        &[
            -1., -1., 0.5, 1.25, 0.25, 3., -1., 0.5, 1.25, 0.25, -1., 3., 0.5, 1.25, 0.25,
        ]
        .map(f32::to_bits),
    );
    for (instance, sampler, frame, expected) in [
        (0, 0, 1, GREEN),
        (1, 0, 0, YELLOW),
        (0, 1, 0, RED),
        (1, 1, 1, BLUE),
    ] {
        let push = gpu.buffer(&[sampler, frame]);
        // Only the selected frame and model cancel the two translations.
        // Every other choice moves the entire triangle out of the scissor.
        let uniform = |f| {
            let mut data = [0f32; 64];
            for (i, m) in data.chunks_exact_mut(16).enumerate() {
                for k in [0, 5, 10, 15] {
                    m[k] = 1.
                }
                m[12] = match i {
                    0 if f == frame => 1.5,
                    1 => -0.5,
                    j if j == instance + 2 => -1.,
                    _ => 12.,
                };
            }
            gpu.buffer(&data.map(f32::to_bits))
        };
        let a = uniform(0);
        let b = uniform(1);
        let vert = vs
            .abi
            .snapshot(
                &gpu.device,
                &[binding(0, 0, 2, &[buf(&a, 0, 256), buf(&b, 0, 256)])],
            )
            .unwrap();
        let vt = gpu.table();
        let ft = gpu.table();
        assert!(vs.abi.tables.iter().all(|t| t.buffer != 6));
        address(&vt, 6, &vertices);
        address(&vt, vs.push.unwrap(), &push);
        address(&ft, fs.push.unwrap(), &push);
        draw(
            gpu,
            Draw {
                vs: (&vs.lib, &vs.name),
                fs,
                vt: &vt,
                ft: &ft,
                vertex: Some(&vert),
                fragment: &mut frag,
                buffers: &[&vertices, &push],
                textures: &[],
                vertices: 3,
                instance,
            },
            |_| {},
            [expected; 2],
        );
    }
}

fn fragment(gpu: &Gpu, controls: &Library, name: &str, fs: &Stage) {
    let rg = pixels(gpu, RED, GREEN);
    let by = pixels(gpu, BLUE, YELLOW);
    let translucent = pixels(gpu, [255, 0, 0, 128], [255, 0, 0, 128]);
    let clamp = sampler(gpu, false);
    let repeat = sampler(gpu, true);
    let direct = gpu
        .device
        .newSamplerStateWithDescriptor(&sd(false))
        .unwrap();
    let family = name.split('/').next().unwrap();
    let update = name.ends_with("update-after-bind-quads.frag.spv");
    // Only use different selectors in one draw where the original declares
    // sampled-image nonuniform indexing and decorates the sampled operand.
    // Keep indices constant within each derivative quad.
    let divergent = matches!(
        name,
        "descriptor_indexing/hlsl/nonuniform-quads.frag.spv"
            | "profiles/glsl/profiles.frag.spv"
            | "profiles/hlsl/profiles.frag.spv"
    );
    let (entry, key, n) = match family {
        "descriptor_indexing" => {
            let entry = if update {
                "uv_only"
            } else if name.contains("/glsl/") {
                "signed_index"
            } else {
                "unsigned_index"
            };
            (entry, (0, 0), 5)
        }
        "profiles" => ("signed_index", (0, 1), 5),
        "texture_mipmap_generation" => ("uv_only", (0, 2), 3),
        "multi_draw_indirect" => ("shifted_index", (0, 1), 225),
        "oit_depth_peeling" => ("uv_only", (0, 2), 8),
        "dynamic_multisample_rasterization" => ("lighting", (0, 1), 15),
        _ => panic!("unexpected sample {name}"),
    };
    let mut elements = vec![Descriptor::Combined(&rg, &clamp); n];
    elements[n - 1] = Descriptor::Combined(&by, &repeat);
    let mut old = None;
    match family {
        "descriptor_indexing" => {
            elements.fill(Descriptor::Texture(&rg));
            if update {
                old = Some(elements.clone())
            }
            elements[n - 1] = Descriptor::Texture(&by);
        }
        "texture_mipmap_generation" => {
            elements.fill(Descriptor::Sampler(&clamp));
            elements[n - 1] = Descriptor::Sampler(&repeat);
        }
        "oit_depth_peeling" => elements[n - 2] = Descriptor::Combined(&translucent, &clamp),
        _ => {}
    }
    let last = (n - 1) as u32;
    let mut snap = fs
        .abi
        .snapshot(
            &gpu.device,
            &[binding(
                key.0,
                key.1,
                n as u32,
                old.as_deref().unwrap_or(&elements),
            )],
        )
        .unwrap();
    snap.check_index(key.0, key.1, last).unwrap();
    assert!(snap.check_index(key.0, key.1, last + 1).is_err());
    for (selector, split) in [(0, false), (last, false), (0, true)] {
        if split && !divergent {
            continue;
        }
        let u: f32 = if family == "texture_mipmap_generation" {
            0.625
        } else {
            1.25
        };
        let control = gpu.buffer(&[selector, last, u32::from(split), u.to_bits()]);
        let vt = gpu.table();
        let ft = gpu.table();
        address(&vt, 6, &control);
        let mut params = [0u32; 36];
        params[1] = selector;
        params[33] = selector;
        if family == "oit_depth_peeling" {
            // Include the translucent penultimate layer on the second draw.
            params[18] = selector.saturating_sub(1);
            params[19] = selector;
        }
        let params = gpu.buffer(&params);
        assert_eq!(fs.push.is_some(), update);
        if let Some(slot) = fs.push {
            address(&ft, slot, &params)
        }
        for (&source, &slot) in &fs.direct {
            match (source, slot) {
                ((1, 0), MetalSlot::Sampler(i)) => unsafe {
                    ft.setSamplerState_atIndex(direct.gpuResourceID(), i.into())
                },
                ((0, 1), MetalSlot::Texture(i)) => unsafe {
                    ft.setTexture_atIndex(rg.gpuResourceID(), i.into())
                },
                ((0, 0), MetalSlot::Buffer(i)) => address(&ft, i, &params),
                _ => panic!("unexpected direct binding {source:?} {slot:?}"),
            }
        }
        let expected = |i| match (family, i == 0) {
            ("dynamic_multisample_rasterization", true) => [0, 64, 0, 255],
            ("dynamic_multisample_rasterization", false) => [0, 0, 64, 255],
            (_, true) => GREEN,
            ("descriptor_indexing", false) => YELLOW,
            ("texture_mipmap_generation", false) => RED,
            ("oit_depth_peeling", false) => [128, 0, 127, 255],
            (_, false) => BLUE,
        };
        draw(
            gpu,
            Draw {
                vs: (controls, entry),
                fs,
                vt: &vt,
                ft: &ft,
                vertex: None,
                fragment: &mut snap,
                buffers: &[&control, &params],
                textures: &[&rg],
                vertices: if split { 12 } else { 6 },
                instance: 0,
            },
            |table| {
                if update && selector == last {
                    unsafe {
                        table
                            .refresh(&gpu.device, &[binding(key.0, key.1, n as u32, &elements)])
                            .unwrap()
                    }
                }
            },
            [
                expected(selector),
                expected(if split { last } else { selector }),
            ],
        );
    }
}
