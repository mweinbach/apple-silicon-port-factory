//! Opt-in Metal 4 readback tests. Compile, link and load the production bytes,
//! then bind from the returned plan. No runtime source compiler or disk PSO cache.

mod attachments;
mod recovery;

use super::*;
use crate::pso_cache::{library_from_file, Library, PipelineCache, PipelineCacheConfig};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::ptr::NonNull;

#[path = "../extensions/arrays/gpu.rs"]
mod descriptor_arrays;

type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Texture = Retained<ProtocolObject<dyn MTLTexture>>;

struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    pipelines: PipelineCache,
    // A cache-only readback can create the device and submit work without
    // discovering the offline producer.
    tools: std::sync::LazyLock<MetalToolchain>,
    files: toolchain::Scratch,
}

impl Gpu {
    fn new() -> Self {
        let device = MTLCreateSystemDefaultDevice().expect("physical Metal 4 device");
        eprintln!("Metal 4 readback on {}", device.name());
        let pipelines = PipelineCache::open(
            &device,
            &PipelineCacheConfig {
                dir: None,
                max_archives: 0,
                flush_on_drop: false,
            },
        )
        .unwrap();
        Self {
            device,
            pipelines,
            tools: std::sync::LazyLock::new(|| {
                MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap()
            }),
            files: toolchain::Scratch::new().unwrap(),
        }
    }

    fn shader(
        &self,
        source: ShaderSource<'_>,
        opts: &ShaderOptions,
    ) -> (Library, CompiledShader, ShaderTranslation) {
        let (compiled, t) = compile(source, opts, &self.tools).unwrap();
        let lib = self.load(compiled.key, &compiled.metallib);
        (lib, compiled, t)
    }

    fn load(&self, key: u128, bytes: &[u8]) -> Library {
        let file = self.files.0.join(format!("{key:032x}.metallib"));
        std::fs::write(&file, bytes).unwrap();
        library_from_file(&self.device, &file).unwrap()
    }

    fn buffer(&self, words: &[u32]) -> Buffer {
        let buf = self
            .device
            .newBufferWithLength_options(
                std::mem::size_of_val(words).max(16),
                MTLResourceOptions::StorageModeShared,
            )
            .unwrap();
        // The shared allocation holds all input words and has no GPU users yet.
        unsafe {
            std::ptr::copy_nonoverlapping(
                words.as_ptr(),
                buf.contents().as_ptr().cast(),
                words.len(),
            )
        }
        buf
    }

    fn texture(&self, size: usize, usage: MTLTextureUsage) -> Texture {
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA8Unorm,
                size,
                size,
                false,
            )
        };
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(usage);
        self.device.newTextureWithDescriptor(&desc).unwrap()
    }

    fn table(&self) -> Retained<ProtocolObject<dyn MTL4ArgumentTable>> {
        let desc = MTL4ArgumentTableDescriptor::new();
        desc.setMaxBufferBindCount(31);
        desc.setMaxTextureBindCount(8);
        desc.setMaxSamplerStateBindCount(8);
        self.device
            .newArgumentTableWithDescriptor_error(&desc)
            .unwrap()
    }

    fn run(
        &self,
        buffers: &[&Buffer],
        textures: &[&Texture],
        encode: impl FnOnce(&ProtocolObject<dyn MTL4CommandBuffer>),
    ) {
        let resident = self
            .device
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap();
        for b in buffers {
            resident.addAllocation(ProtocolObject::from_ref(&***b));
        }
        for t in textures {
            resident.addAllocation(ProtocolObject::from_ref(&***t));
        }
        resident.commit();
        let queue = self.device.newMTL4CommandQueue().unwrap();
        let allocator = self.device.newCommandAllocator().unwrap();
        let cb = self.device.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&allocator);
        cb.useResidencySet(&resident);
        encode(&cb);
        cb.endCommandBuffer();

        let done = self.device.newSharedEvent().unwrap();
        let mut cmds = [NonNull::from(&*cb)];
        unsafe { queue.commit_count(NonNull::new(cmds.as_mut_ptr()).unwrap(), cmds.len()) }
        queue.signalEvent_value(ProtocolObject::from_ref(&*done), 1);
        assert!(
            done.waitUntilSignaledValue_timeoutMS(1, 10_000),
            "GPU timeout"
        );
    }

    fn kernel(
        &self,
        (lib, name): (&Library, &str),
        table: &ProtocolObject<dyn MTL4ArgumentTable>,
        memory: &[ThreadgroupMemory],
        (groups, threads): (usize, usize),
        buffers: &[&Buffer],
        textures: &[&Texture],
    ) {
        let line = |width| MTLSize {
            width,
            height: 1,
            depth: 1,
        };
        self.grid(
            (lib, name),
            table,
            memory,
            (line(groups), line(threads)),
            buffers,
            textures,
        )
    }

    fn grid(
        &self,
        (lib, name): (&Library, &str),
        table: &ProtocolObject<dyn MTL4ArgumentTable>,
        memory: &[ThreadgroupMemory],
        (groups, threads): (MTLSize, MTLSize),
        buffers: &[&Buffer],
        textures: &[&Texture],
    ) {
        let pipeline = self
            .pipelines
            .compute_pipeline_from_function(None, lib, name)
            .unwrap();
        self.run(buffers, textures, |cb| {
            let enc = cb.computeCommandEncoder().unwrap();
            enc.setComputePipelineState(&pipeline);
            enc.setArgumentTable(Some(table));
            for arg in memory {
                unsafe {
                    enc.setThreadgroupMemoryLength_atIndex(arg.length as usize, arg.index.into())
                }
            }
            enc.dispatchThreadgroups_threadsPerThreadgroup(groups, threads);
            enc.endEncoding();
        });
    }
}

fn dispatch(gpu: &Gpu, source: ShaderSource<'_>, mut opts: ShaderOptions, extra: bool) {
    opts.bindings.slots.insert((2, 7), MetalSlot::Buffer(5));
    opts.bindings.sizes_buffer = 11;
    opts.bindings.push_constant_buffer = 12;
    let (lib, shader, t) = gpu.shader(source, &opts);
    let threads = shader.reflection.threadgroup_size().unwrap();
    assert_eq!(threads, [8, 1, 1]);
    let table = gpu.table();

    // Dispatch 16 threads with only 13 visible output words. The final three
    // words must survive both explicit arrayLength and implicit bounds checks.
    const LIVE: usize = 13;
    const GUARD: u32 = 0xdeadbeef;
    let input = gpu.buffer(&(0..16).map(|i| i * 3).collect::<Vec<_>>());
    let output = gpu.buffer(&[GUARD; 16]);
    let bias = gpu.buffer(&[7, 0, 0, 0]);
    let plan = t.bindings();
    let mut sizes = vec![0; plan.sizes_word_count as usize];
    let bind =
        |index: u8, b: &Buffer| unsafe { table.setAddress_atIndex(b.gpuAddress(), index.into()) };
    for r in &plan.resources {
        let (buf, len) = match (r.source.space, r.source.slot) {
            (0, 3) => (&bias, 16),
            (1, 9) => (&input, 64),
            (2, 7) => (&output, LIVE as u32 * 4),
            other => panic!("unexpected binding {other:?}"),
        };
        bind(r.slot.index(), buf);
        if let Some(array) = r.runtime_array {
            sizes[array.size_index as usize] = len;
        }
    }
    if let Some(push) = plan.push_constants {
        assert_eq!(push.size, 4);
        bind(push.buffer, &bias);
    }
    let sizes = gpu.buffer(&sizes);
    bind(plan.sizes_buffer.unwrap(), &sizes);
    gpu.kernel(
        (&lib, &shader.function_name),
        &table,
        &plan.threadgroup_memory,
        (2, threads[0] as usize),
        &[&bias, &input, &output, &sizes],
        &[],
    );
    // GPU completion precedes this read of the entire shared allocation.
    let actual =
        unsafe { std::slice::from_raw_parts(output.contents().as_ptr().cast::<u32>(), 16) };
    for (i, &value) in actual.iter().enumerate() {
        let expected = if i >= LIVE {
            GUARD
        } else if extra {
            i as u32 * 3 + 100
        } else {
            (i as u32 + 7) * 8
        };
        assert_eq!(
            value,
            expected,
            "{} word {i}, options {opts:?}",
            source.kind()
        );
    }
}

#[test]
#[ignore = "requires a physical Metal 4 GPU and the offline compiler"]
fn compute_readback() {
    let gpu = Gpu::new();
    let spv = bytes(&compute_spirv());
    let composite = bytes(&composite_spirv());
    let cleaned = optimize_spirv(&spv).unwrap();
    assert!(cleaned.changed());
    for optimize in [false, true] {
        let mut opts = selected("main");
        opts.optimize = optimize;
        dispatch(
            &gpu,
            ShaderSource::Glsl {
                source: GLSL_COMPUTE,
                stage: ShaderStage::Compute,
            },
            opts.clone(),
            false,
        );
        opts.constants.insert("7".into(), 8.0);
        for bytes in [&spv, &cleaned.bytes, &composite] {
            dispatch(&gpu, ShaderSource::Spirv(bytes), opts.clone(), false);
        }
        opts.constants.clear();
        opts.constants.insert("3".into(), 8.0);
        for extra in [false, true] {
            opts.constants
                .insert("extra".into(), u32::from(extra).into());
            dispatch(&gpu, ShaderSource::Wgsl(COMPUTE), opts.clone(), extra);
        }
    }
}

fn square(size: usize) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: size,
            height: size,
            depth: 1,
        },
    }
}

fn function(lib: &Library, name: &str) -> Retained<MTL4LibraryFunctionDescriptor> {
    let f = MTL4LibraryFunctionDescriptor::new();
    f.setLibrary(Some(lib));
    f.setName(Some(&NSString::from_str(name)));
    f
}

fn draw(gpu: &Gpu, vs: ShaderSource<'_>, fs: ShaderSource<'_>, optimize: bool) {
    let glsl = matches!(vs, ShaderSource::Glsl { .. });
    let mut opts = selected(if glsl { "main" } else { "vs" });
    opts.optimize = optimize;
    opts.stage = Some(ShaderStage::Vertex);
    let (vlib, vertex, _) = gpu.shader(vs, &opts);
    opts.entry_point = Some(if glsl { "main" } else { "fs" }.into());
    opts.stage = Some(ShaderStage::Fragment);
    opts.bindings.slots.insert((1, 4), MetalSlot::Texture(3));
    opts.bindings.slots.insert((2, 4), MetalSlot::Sampler(3));
    let fragment = gpu.shader(fs, &opts);
    draw_texels(gpu, (&vlib, &vertex), &fragment, |i, texels| texels[i]);
}

fn draw_texels(
    gpu: &Gpu,
    vertex: (&Library, &CompiledShader),
    fragment: &(Library, CompiledShader, ShaderTranslation),
    expected: impl Fn(usize, &[[u8; 4]; 4]) -> [u8; 4],
) {
    draw_at(gpu, vertex, fragment, 0, expected)
}

fn draw_at(
    gpu: &Gpu,
    (vlib, vertex): (&Library, &CompiledShader),
    (flib, fragment, t): &(Library, CompiledShader, ShaderTranslation),
    start: usize,
    expected: impl Fn(usize, &[[u8; 4]; 4]) -> [u8; 4],
) {
    let vertices = gpu.buffer(&[-1., -1., 3., -1., -1., 3.].map(f32::to_bits));
    let src = gpu.texture(2, MTLTextureUsage::ShaderRead);
    let texels = [
        [255u8, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [9, 67, 161, 223],
    ];
    unsafe {
        src.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            square(2),
            0,
            NonNull::from(&texels).cast(),
            8,
        );
    }
    let sd = MTLSamplerDescriptor::new();
    sd.setSupportArgumentBuffers(true);
    sd.setMinFilter(MTLSamplerMinMagFilter::Nearest);
    sd.setMagFilter(MTLSamplerMinMagFilter::Nearest);
    let sampler = gpu.device.newSamplerStateWithDescriptor(&sd).unwrap();
    let table = gpu.table();
    unsafe { table.setAddress_atIndex(vertices.gpuAddress(), 6) }
    for r in &t.bindings().resources {
        match r.slot {
            MetalSlot::Texture(i) => unsafe {
                table.setTexture_atIndex(src.gpuResourceID(), i.into())
            },
            MetalSlot::Sampler(i) => unsafe {
                table.setSamplerState_atIndex(sampler.gpuResourceID(), i.into())
            },
            other => panic!("unexpected fragment binding {other:?}"),
        }
    }

    let pixels = render_rgba(
        gpu,
        (vlib, vertex),
        (flib, fragment),
        start..start + 3,
        &table,
        &[&vertices],
        &[&src],
    );
    for (i, pixel) in pixels.iter().enumerate() {
        let quadrant = (i % 4) / 2 + (i / 8) * 2;
        assert_eq!(*pixel, expected(quadrant, &texels), "pixel {i}");
    }
}

fn render_rgba(
    gpu: &Gpu,
    (vlib, vertex): (&Library, &CompiledShader),
    (flib, fragment): (&Library, &CompiledShader),
    vertices: std::ops::Range<usize>,
    table: &ProtocolObject<dyn MTL4ArgumentTable>,
    buffers: &[&Buffer],
    textures: &[&Texture],
) -> [[u8; 4]; 16] {
    render_pass(
        gpu,
        (vlib, vertex),
        (flib, fragment),
        Draw::Vertices(vertices),
        table,
        (buffers, textures),
        None,
    )
}

enum Draw<'a> {
    Vertices(std::ops::Range<usize>),
    IndexedTriangle {
        indices: &'a Buffer,
        base_vertex: isize,
        base_instance: usize,
    },
}

fn render_pass(
    gpu: &Gpu,
    (vlib, vertex): (&Library, &CompiledShader),
    (flib, fragment): (&Library, &CompiledShader),
    draw: Draw<'_>,
    table: &ProtocolObject<dyn MTL4ArgumentTable>,
    (buffers, textures): (&[&Buffer], &[&Texture]),
    depth: Option<(&Texture, &ProtocolObject<dyn MTLDepthStencilState>, f64)>,
) -> [[u8; 4]; 16] {
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&function(vlib, &vertex.function_name)));
    desc.setFragmentFunctionDescriptor(Some(&function(flib, &fragment.function_name)));
    desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
    let vd = MTLVertexDescriptor::new();
    unsafe {
        desc.setRasterSampleCount(1);
        desc.colorAttachments()
            .objectAtIndexedSubscript(0)
            .setPixelFormat(MTLPixelFormat::RGBA8Unorm);
        let attr = vd.attributes().objectAtIndexedSubscript(2);
        attr.setFormat(MTLVertexFormat::Float2);
        attr.setOffset(0);
        attr.setBufferIndex(6);
        vd.layouts().objectAtIndexedSubscript(6).setStride(8);
    }
    if matches!(&vertex.reflection.info, StageInfo::Vertex { inputs, .. } if !inputs.is_empty()) {
        desc.setVertexDescriptor(Some(&vd));
    }
    let pipeline = gpu.pipelines.render_pipeline(None, &desc).unwrap();

    let dst = gpu.texture(4, MTLTextureUsage::RenderTarget);
    let mut textures = textures.to_vec();
    textures.push(&dst);
    if let Some((image, _, _)) = depth {
        textures.push(image);
    }
    gpu.run(buffers, &textures, |cb| {
        let pass = MTL4RenderPassDescriptor::new();
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(&dst));
        color.setLoadAction(MTLLoadAction::Clear);
        color.setStoreAction(MTLStoreAction::Store);
        if let Some((image, _, clear)) = depth {
            let a = pass.depthAttachment();
            a.setTexture(Some(image));
            a.setClearDepth(clear);
            a.setLoadAction(MTLLoadAction::Clear);
            a.setStoreAction(MTLStoreAction::DontCare);
        }
        let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
        if let Some((_, state, _)) = depth {
            enc.setDepthStencilState(Some(state));
        }
        enc.setRenderPipelineState(&pipeline);
        enc.setArgumentTable_atStages(table, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
        enc.setViewport(MTLViewport {
            originX: 0.,
            originY: 0.,
            width: 4.,
            height: 4.,
            znear: 0.,
            zfar: 1.,
        });
        enc.setScissorRect(MTLScissorRect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        });
        unsafe {
            match draw {
                Draw::Vertices(vertices)=>enc.drawPrimitives_vertexStart_vertexCount(
                    MTLPrimitiveType::Triangle,vertices.start,vertices.len()),
                Draw::IndexedTriangle {indices,base_vertex,base_instance} =>
                    enc.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferLength_instanceCount_baseVertex_baseInstance(
                        MTLPrimitiveType::Triangle,3,MTLIndexType::UInt32,indices.gpuAddress(),12,1,base_vertex,base_instance),
            }
        }
        enc.endEncoding();
    });

    let mut pixels = [[0u8; 4]; 16];
    unsafe {
        dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::from(&mut pixels).cast(),
            16,
            square(4),
            0,
        )
    }
    pixels
}

#[test]
#[ignore = "requires a physical Metal 4 GPU and the offline compiler"]
fn render_readback() {
    let gpu = Gpu::new();
    let spv = bytes(&graphics_spirv());
    for optimize in [false, true] {
        for source in [ShaderSource::Wgsl(GRAPHICS), ShaderSource::Spirv(&spv)] {
            draw(&gpu, source, source, optimize);
        }
        draw(
            &gpu,
            ShaderSource::Glsl {
                source: GLSL_VERTEX,
                stage: ShaderStage::Vertex,
            },
            ShaderSource::Glsl {
                source: GLSL_FRAGMENT,
                stage: ShaderStage::Fragment,
            },
            optimize,
        );
    }
}

// Exercise an independent, widely used SPIR-V producer. DXC is only a test
// input generator. The entire production path starts at its binary output.
#[test]
#[ignore = "requires Metal 4, Xcode Metal tools, dxc with SPIR-V support and spirv-val"]
fn independent_spirv_dxc_readback() {
    let gpu = Gpu::new();
    std::fs::write(gpu.files.0.join("test.hlsl"), include_str!("dxc.hlsl")).unwrap();
    let generate = |profile: &str, entry: &str| {
        let out = Command::new("dxc")
            .current_dir(&gpu.files.0)
            .args([
                "-spirv",
                "-fspv-target-env=vulkan1.3",
                "-T",
                profile,
                "-E",
                entry,
                "test.hlsl",
                "-Fo",
                "test.spv",
            ])
            .output()
            .expect("add a SPIR-V capable dxc to PATH");
        assert!(
            out.status.success(),
            "dxc {profile}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let bytes = std::fs::read(gpu.files.0.join("test.spv")).unwrap();
        validate_spirv(&bytes);
        bytes
    };
    let cs = generate("cs_6_0", "main");
    let vs = generate("vs_6_0", "vs");
    let fs = generate("ps_6_0", "fs");
    let offset = generate("ps_6_0", "offset_load");
    let err = translate_test(ShaderSource::Spirv(&offset), &selected("offset_load")).unwrap_err();
    assert!(
        err.to_string().contains("ImageFetch image operands"),
        "{err}"
    );
    for optimize in [false, true] {
        let mut opts = selected("main");
        opts.optimize = optimize;
        dispatch(&gpu, ShaderSource::Spirv(&cs), opts, false);
        draw(
            &gpu,
            ShaderSource::Spirv(&vs),
            ShaderSource::Spirv(&fs),
            optimize,
        );
    }
}

#[test]
#[ignore = "requires a physical Metal 4 GPU and the offline compiler"]
fn native_msl_math_readback() {
    let gpu = Gpu::new();
    let source = r#"
        #include <metal_stdlib>
        using namespace metal;
        kernel void arithmetic(device uint *p [[buffer(0)]]) {
            float a = as_type<float>(p[0]), b = as_type<float>(p[1]), c = as_type<float>(p[2]);
            p[4] = as_type<uint>(a * b + c);
            p[5] = as_type<uint>(fma(a, b, c));
            p[6] = isnan(as_type<float>(p[3])) ? 1u : 0u;
        }
    "#;
    let lib = gpu.load(gpu.tools.key(source), &gpu.tools.compile(source).unwrap());
    // (1+epsilon)*(1-epsilon) rounds to 1 in f32. Only the explicit
    // single-rounding fma should preserve -epsilon^2 after subtracting 1.
    let a = 1.0 + f32::EPSILON;
    let b = 1.0 - f32::EPSILON;
    let buf = gpu.buffer(&[
        a.to_bits(),
        b.to_bits(),
        (-1f32).to_bits(),
        f32::NAN.to_bits(),
        !0,
        !0,
        !0,
    ]);
    let table = gpu.table();
    unsafe { table.setAddress_atIndex(buf.gpuAddress(), 0) }
    gpu.kernel((&lib, "arithmetic"), &table, &[], (1, 1), &[&buf], &[]);
    let result = unsafe { std::slice::from_raw_parts(buf.contents().as_ptr().cast::<u32>(), 7) };
    assert_eq!(&result[4..], &[0, a.mul_add(b, -1.).to_bits(), 1]);
}

#[test]
#[ignore = "requires a physical Metal 4 GPU and the offline compiler"]
fn barrier_atomic_and_storage_texture_readback() {
    let gpu = Gpu::new();
    let source = ShaderSource::Wgsl(
        r#"
        @group(0) @binding(1) var image: texture_storage_2d<rgba8unorm, read_write>;
        @group(0) @binding(2) var<storage,read_write> count: atomic<u32>;
        override mode: u32 = 2;
        var<workgroup> tile: array<u32,5>;
        var<workgroup> shift: u32;
        @compute @workgroup_size(4) fn main(@builtin(local_invocation_index) i: u32) {
            tile[i] = i + 1u;
            if i == 0u { shift = 1u; tile[4] = 9u; }
            workgroupBarrier();
            let n = tile[(i + shift) % 4u] + tile[4];
            switch mode {
                case 1u: { atomicAdd(&count, 100u); }
                case 2u, 3u: { atomicAdd(&count, n); break; }
                default: { atomicAdd(&count, 1000u); }
            }
            textureStore(image, vec2<i32>(i32(i % 2u), i32(i / 2u)), vec4<f32>(f32(n)/255.,0.,0.,1.));
        }
    "#,
    );
    for optimize in [false, true] {
        let opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        let (lib, shader, t) = gpu.shader(source, &opts);
        assert_eq!(t.optimization().write_only_textures, usize::from(optimize));
        assert_eq!(t.optimization().branches_folded, usize::from(optimize));
        let count = gpu.buffer(&[0]);
        let texture = gpu.texture(
            2,
            MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
        );
        let table = gpu.table();
        for r in &t.bindings().resources {
            match r.slot {
                MetalSlot::Buffer(i) => unsafe {
                    table.setAddress_atIndex(count.gpuAddress(), i.into())
                },
                MetalSlot::Texture(i) => unsafe {
                    table.setTexture_atIndex(texture.gpuResourceID(), i.into())
                },
                other => panic!("unexpected binding {other:?}"),
            }
        }
        assert_eq!(
            t.bindings().threadgroup_memory,
            [
                ThreadgroupMemory {
                    name: "tile".into(),
                    index: 0,
                    length: 32
                },
                ThreadgroupMemory {
                    name: "shift".into(),
                    index: 1,
                    length: 16
                },
            ]
        );
        gpu.kernel(
            (&lib, &shader.function_name),
            &table,
            &t.bindings().threadgroup_memory,
            (1, 4),
            &[&count],
            &[&texture],
        );
        let sum = unsafe { *count.contents().as_ptr().cast::<u32>() };
        assert_eq!(sum, 46);
        let mut pixels = [[0u8; 4]; 4];
        unsafe {
            texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::from(&mut pixels).cast(),
                8,
                square(2),
                0,
            )
        }
        assert_eq!(pixels, [11, 12, 13, 10].map(|v| [v, 0, 0, 255]));
    }
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and spirv-val"]
fn combined_image_sampler_readback() {
    let gpu = Gpu::new();
    let (lib, vs, _) = gpu.shader(ShaderSource::Wgsl(GRAPHICS), &selected("vs"));
    for aliases in [false, true] {
        let input = bytes(&combined_fragment(aliases));
        validate_spirv(&input);
        for optimize in [false, true] {
            let mut opts = selected("fs");
            opts.optimize = optimize;
            opts.bindings.slots.insert((1, 4), MetalSlot::Texture(3));
            opts.bindings.combined_samplers.insert((1, 4), 6);
            let fs = gpu.shader(ShaderSource::Spirv(&input), &opts);
            draw_texels(&gpu, (&lib, &vs), &fs, |i, texels| texels[i]);
        }
    }
}

fn pinned_sample(relative: &str, sha256: &str) -> Vec<u8> {
    let root = std::env::var_os("PORT_TEST_VULKAN_SAMPLES")
        .expect("set PORT_TEST_VULKAN_SAMPLES to the pinned Vulkan-Samples shaders directory");
    let file = std::path::PathBuf::from(root).join(relative);
    let digest = Command::new("shasum")
        .args(["-a", "256"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(digest.status.success());
    assert_eq!(
        std::str::from_utf8(&digest.stdout)
            .unwrap()
            .split_whitespace()
            .next(),
        Some(sha256)
    );
    let bytes = std::fs::read(file).unwrap();
    validate_spirv(&bytes);
    bytes
}

#[test]
#[ignore = "requires pinned Vulkan-Samples inputs, Metal 4, Xcode Metal tools and spirv-val"]
fn external_vulkan_combined_readback() {
    let v = pinned_sample(
        "16bit_arithmetic/visualize.vert.spv",
        "4dfdc9023776dc420cece9be2b8e7499fbdfd0c7f125ca71b5462fe6f368fef7",
    );
    let f = pinned_sample(
        "16bit_arithmetic/visualize.frag.spv",
        "12a8b9ad175d70f5ecd788945b0da6085ea916ab2e4e1eb95fb67bde166b4893",
    );
    let gpu = Gpu::new();
    for optimize in [false, true] {
        for flip_spirv_y in [false, true] {
            let mut opts = selected("main");
            opts.optimize = optimize;
            opts.flip_spirv_y = flip_spirv_y;
            let (lib, vs, _) = gpu.shader(ShaderSource::Spirv(&v), &opts);
            opts.flip_spirv_y = false;
            opts.bindings.slots.insert((0, 0), MetalSlot::Texture(5));
            opts.bindings.combined_samplers.insert((0, 0), 2);
            let fs = gpu.shader(ShaderSource::Spirv(&f), &opts);
            // The original VS maps clip XY into UV before any viewport flip.
            // Metal starts at the upper left. The original FS forces alpha.
            draw_texels(&gpu, (&lib, &vs), &fs, |i, texels| {
                let mut rgba = texels[if flip_spirv_y { i } else { i ^ 2 }];
                rgba[3] = 255;
                rgba
            });
        }
    }
}

#[test]
#[ignore = "requires pinned Vulkan-Samples inputs, Metal 4, Xcode Metal tools and spirv-val"]
fn external_vulkan_specialized_nbody_readback() {
    let source = pinned_sample(
        "compute_nbody/glsl/particle_calculate.comp.spv",
        "54a59b353ddd96bc7660f8a975629b8964bf1ad98be5710d32d40d39fd4e5b40",
    );
    let cleaned = optimize_spirv(&source).unwrap();
    assert!(cleaned.changed());
    validate_spirv(&cleaned.bytes);
    let gpu = Gpu::new();
    for input in [&source, &cleaned.bytes] {
        check_specialized_nbody(&gpu, input);
    }
}

fn check_specialized_nbody(gpu: &Gpu, source: &[u8]) {
    // Use whole workgroups. Each thread reaches both barriers and consumes
    // exactly the initialized tile. Incomplete groups would not prove this.
    for width in [2usize, 4] {
        for optimize in [false, true] {
            let mut opts = selected("main");
            opts.optimize = optimize;
            for (id, value) in [width as f64, width as f64, 0.5, 1., 1.]
                .into_iter()
                .enumerate()
            {
                opts.constants.insert(id.to_string(), value);
            }
            let (lib, shader, t) = gpu.shader(ShaderSource::Spirv(source), &opts);
            assert_eq!(
                shader.reflection.threadgroup_size(),
                Some([width as u32, 1, 1])
            );
            let plan = t.bindings();
            assert_eq!(plan.threadgroup_memory.len(), 1);
            assert_eq!(plan.threadgroup_memory[0].length, (width * 16) as u32);
            let mut initial = Vec::new();
            for i in 0..8 {
                initial.extend(
                    [i as f32, 0., 0., (i + 1) as f32, 1., -2., 3., 0.96].map(f32::to_bits),
                );
            }
            initial.extend([0xfeed_beef; 8]);
            let particles = gpu.buffer(&initial);
            let uniform = gpu.buffer(&[20f32.to_bits(), 8, 0, 0]);
            let sizes = gpu.buffer(&[8 * 32]);
            let table = gpu.table();
            let bind = |slot: u8, buf: &Buffer| unsafe {
                table.setAddress_atIndex(buf.gpuAddress(), slot.into())
            };
            bind(plan.sizes_buffer.unwrap(), &sizes);
            for r in &plan.resources {
                match (r.source.space, r.source.slot) {
                    (0, 0) => {
                        assert_eq!(r.runtime_array.unwrap().stride, 32);
                        assert_eq!(r.runtime_array.unwrap().size_index, 0);
                        bind(r.slot.index(), &particles);
                    }
                    (0, 1) => bind(r.slot.index(), &uniform),
                    _ => panic!("unexpected particle binding {r:?}"),
                }
            }
            gpu.kernel(
                (&lib, &shader.function_name),
                &table,
                &plan.threadgroup_memory,
                (8 / width, width),
                &[&particles, &uniform, &sizes],
                &[],
            );
            let actual = unsafe {
                std::slice::from_raw_parts(
                    particles.contents().as_ptr().cast::<u32>(),
                    initial.len(),
                )
            };
            assert_eq!(&actual[64..], &initial[64..]);
            for i in 0..8 {
                let start = i * 8;
                assert_eq!(&actual[start..start + 4], &initial[start..start + 4]);
                assert_eq!(
                    &actual[start + 5..start + 7],
                    &initial[start + 5..start + 7]
                );
                // With power and softening 1 and dt*0.05 = 1 the independent
                // reference reduces to a weighted sum of rational functions.
                let expected = 1.
                    + (0..8)
                        .map(|j| {
                            let dx = j as f64 - i as f64;
                            0.5 * dx * (j + 1) as f64 / (dx * dx + 1.)
                        })
                        .sum::<f64>();
                let velocity = f32::from_bits(actual[start + 4]) as f64;
                assert!(
                    (velocity - expected).abs() < 2e-5,
                    "{velocity} vs {expected}"
                );
                assert!((f32::from_bits(actual[start + 7]) - 0.06).abs() < 1e-6);
            }
        }
    }
}

#[test]
#[ignore = "requires pinned Vulkan-Samples inputs, Metal 4, Xcode Metal tools and spirv-val"]
fn external_vulkan_draw_parameters_and_nonsemantic_debug() {
    let v = pinned_sample(
        "color_write_enable/slang/composition.vert.spv",
        "5883304be1bbf1b48c6a23b530957e933731f749066eeecf84ea42a629b9f6b0",
    );
    let debug = pinned_sample(
        "shader_relaxed_extended_instruction/hlsl/relaxed_demo.comp.spv",
        "d32c7fe7f446f1213b77c8732e6c879a16fb95d9a17af53bf698418952033231",
    );
    let gpu = Gpu::new();
    let fs = gpu.shader(
        ShaderSource::Wgsl(
            "@fragment fn solid() -> @location(0) vec4<f32> { return vec4(1.,0.,1.,1.); }",
        ),
        &selected("solid"),
    );
    for optimize in [false, true] {
        let opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        let (lib, vs, _) = gpu.shader(ShaderSource::Spirv(&v), &opts);
        // The original constructs the full-screen triangle from vertex_id
        // minus base_vertex. Omitting the subtraction changes the triangle.
        for start in [0, 3] {
            draw_at(&gpu, (&lib, &vs), &fs, start, |_, _| [255, 0, 255, 255]);
        }
        // This sample's only external action is non-semantic DebugPrintf.
        // Assert the diagnostic disclosure, never count it as printed output.
        let (_, shader, _) = gpu.shader(ShaderSource::Spirv(&debug), &opts);
        assert!(shader
            .reflection
            .json
            .contains("Omitted non-semantic instruction set NonSemantic.DebugPrintf"));
    }
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and spirv-val"]
fn aggregate_interface_readback() {
    let gpu = Gpu::new();
    let vs = bytes(&interface_block(true));
    let fs = bytes(&interface_block(false));
    validate_spirv(&vs);
    validate_spirv(&fs);
    let mut logical = logical_fragment();
    let original = bytes(&logical);
    validate_spirv(&original);
    spv::logical::lower(&mut logical).unwrap();
    validate_spirv(&bytes(&logical));
    let explicit = r#"@fragment fn main(
        @location(3) a: vec2<f32>, @location(4) b: vec2<f32>,
        @location(5) c: vec2<f32>, @location(6) d: vec2<f32>,
        @location(7) @interpolate(flat) e: u32) -> @location(0) vec4<f32> {
        return vec4(a.x, b.y, c.y * d.x, f32(e));
    }"#;
    for optimize in [false, true] {
        let opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        let (lib, v, _) = gpu.shader(ShaderSource::Spirv(&vs), &opts);
        // Also link against an independently declared scalar/vector consumer.
        for source in [
            ShaderSource::Spirv(&fs),
            ShaderSource::Spirv(&original),
            ShaderSource::Wgsl(explicit),
        ] {
            let f = gpu.shader(source, &opts);
            draw_texels(&gpu, (&lib, &v), &f, |_, _| [255, 0, 255, 255]);
        }
    }
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and spirv-val"]
fn inverse_and_smod_readback() {
    let gpu = Gpu::new();
    for n in 2usize..=4 {
        let mut words = arithmetic_spirv(n);
        let original = bytes(&words);
        validate_spirv(&original);
        spv::arithmetic::lower(&mut words).unwrap();
        validate_spirv(&bytes(&words));
        for optimize in [false, true] {
            let (lib, shader, t) = gpu.shader(
                ShaderSource::Spirv(&original),
                &ShaderOptions {
                    optimize,
                    ..Default::default()
                },
            );
            let stride = if n == 2 { 2 } else { 4 };
            let matrix = n * stride;
            for scale in [1., 1e20f32, 1e-20] {
                let mut input = vec![0xfeed_beef; 2 * matrix + 16];
                for c in 0..n {
                    for r in 0..n {
                        let a = if c == r {
                            4. + c as f32
                        } else if (c + 1) % n == r {
                            -2.
                        } else {
                            0.5
                        };
                        input[c * stride + r] = (a * scale).to_bits();
                    }
                }
                // The first lane is defined even without Vulkan maintenance8.
                // The negative lanes test SPIR-V and maintenance8 semantics.
                let x = [16_777_217i32, -19, 21, -20];
                let y = [3i32, 7, -4, 5];
                input[2 * matrix..2 * matrix + 4].copy_from_slice(&x.map(|v| v as u32));
                input[2 * matrix + 4..2 * matrix + 8].copy_from_slice(&y.map(|v| v as u32));
                let data = gpu.buffer(&input);
                let table = gpu.table();
                unsafe {
                    table.setAddress_atIndex(
                        data.gpuAddress(),
                        t.bindings().resources[0].slot.index().into(),
                    );
                }
                gpu.kernel(
                    (&lib, &shader.function_name),
                    &table,
                    &[],
                    (1, 1),
                    &[&data],
                    &[],
                );
                let actual = unsafe {
                    std::slice::from_raw_parts(data.contents().as_ptr().cast::<u32>(), input.len())
                };
                assert_eq!(&actual[..matrix], &input[..matrix]);
                // Independent double-precision product with the source matrix.
                // Padding within a vec3 column has no defined value.
                for c in 0..n {
                    for r in 0..n {
                        let product: f64 = (0..n)
                            .map(|k| {
                                f32::from_bits(input[k * stride + r]) as f64
                                    * f32::from_bits(actual[matrix + c * stride + k]) as f64
                            })
                            .sum();
                        let expected = if c == r { 1. } else { 0. };
                        assert!(
                            (product - expected).abs() < 1e-5,
                            "{n}x{n} scale {scale} [{c},{r}] = {product}"
                        );
                    }
                }
                assert_eq!(
                    &actual[2 * matrix + 8..2 * matrix + 12],
                    &[2, 2, (-3i32) as u32, 0]
                );
                assert_eq!(&actual[2 * matrix + 12..], &[0xfeed_beef; 4]);
            }
        }
    }
}

#[test]
#[ignore = "requires Metal 4, Xcode Metal tools and spirv-val"]
fn projected_comparison_mip_readback() {
    let gpu = Gpu::new();
    let source = bytes(&projected_depth());
    validate_spirv(&source);
    let (vl, v, _) = gpu.shader(
        ShaderSource::Wgsl(
            r#"
        @vertex fn main(@builtin(vertex_index) i:u32)->@builtin(position) vec4<f32>{
            return vec4(vec2<f32>(f32((i<<1u)&2u),f32(i&2u))*2.-1.,0.,1.);
        }
    "#,
        ),
        &selected("main"),
    );
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::Depth32Float,
            8,
            8,
            true,
        )
    };
    desc.setStorageMode(MTLStorageMode::Private);
    desc.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget);
    let depth = gpu.device.newTextureWithDescriptor(&desc).unwrap();
    gpu.run(&[], &[&depth], |cb| {
        for mip in 0..4 {
            let pass = MTL4RenderPassDescriptor::new();
            let a = pass.depthAttachment();
            a.setTexture(Some(&depth));
            a.setLevel(mip);
            a.setClearDepth(if mip == 0 { 0.5 } else { 0.25 });
            a.setLoadAction(MTLLoadAction::Clear);
            a.setStoreAction(MTLStoreAction::Store);
            cb.renderCommandEncoderWithDescriptor(&pass)
                .unwrap()
                .endEncoding();
        }
    });
    let sd = MTLSamplerDescriptor::new();
    sd.setSupportArgumentBuffers(true);
    sd.setCompareFunction(MTLCompareFunction::Less);
    sd.setMipFilter(MTLSamplerMipFilter::Nearest);
    let sampler = gpu.device.newSamplerStateWithDescriptor(&sd).unwrap();
    for optimize in [false, true] {
        let (fl, f, t) = gpu.shader(
            ShaderSource::Spirv(&source),
            &ShaderOptions {
                optimize,
                ..Default::default()
            },
        );
        let table = gpu.table();
        for r in &t.bindings().resources {
            match r.slot {
                MetalSlot::Texture(i) => unsafe {
                    table.setTexture_atIndex(depth.gpuResourceID(), i.into())
                },
                MetalSlot::Sampler(i) => unsafe {
                    table.setSamplerState_atIndex(sampler.gpuResourceID(), i.into())
                },
                _ => panic!("unexpected depth resource"),
            }
        }
        // 0.75/2 < mip 0. The unprojected reference fails there. The
        // implicit gradient selects a coarser level where 0.375 also fails.
        assert_eq!(
            render_rgba(&gpu, (&vl, &v), (&fl, &f), 0..3, &table, &[], &[&depth]),
            [[255, 0, 0, 255]; 16]
        );
    }
}

fn extent(x: usize, y: usize) -> MTLSize {
    MTLSize {
        width: x,
        height: y,
        depth: 1,
    }
}

fn image_2d(gpu: &Gpu, format: MTLPixelFormat, size: usize, usage: MTLTextureUsage) -> Texture {
    let d = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, size, size, false,
        )
    };
    d.setStorageMode(MTLStorageMode::Shared);
    d.setUsage(usage);
    gpu.device.newTextureWithDescriptor(&d).unwrap()
}

#[test]
#[ignore = "requires pinned Vulkan-Samples inputs, Metal 4, Xcode Metal tools and spirv-val"]
fn external_vulkan_narrow_push_readback() {
    let original = pinned_sample(
        "16bit_arithmetic/compute_buffer_fp16.comp.spv",
        "27dfe994a5efe417725ee335ff2322c41cf82da740f9485f3506dfedcaf33e51",
    );
    let mut normalized = spv::words(&original).unwrap();
    spv::push::lower(&mut normalized, &mut Vec::new()).unwrap();
    validate_spirv(&bytes(&normalized));
    let gpu = Gpu::new();
    // One half4 blob at (1/8,-1/4), with weight 1/4. Do not read the
    // trailing guard. A larger output image checks the dispatch extent.
    let blob = gpu.buffer(&[0xb400_3000, 0x3400_0000, 0xfeed_beef, 0xfeed_beef]);
    let sizes = gpu.buffer(&[8]);
    let image = image_2d(
        &gpu,
        MTLPixelFormat::RGBA16Float,
        10,
        MTLTextureUsage::ShaderWrite,
    );
    for optimize in [false, true] {
        let mut opts = ShaderOptions {
            optimize,
            ..Default::default()
        };
        opts.constants.insert("0".into(), 8.);
        opts.constants.insert("1".into(), 8.);
        let (lib, shader, t) = gpu.shader(ShaderSource::Spirv(&original), &opts);
        let plan = t.bindings();
        let push = plan.push_constants.unwrap();
        assert_eq!(push.size, 8);
        for (count, seed_bits, rx, ry) in [
            (0u32, 0x3800u32, 1i16, 0i16),
            (1, 0x3800, 1, 0),
            (1, 0x3400, 0, 1),
            (1, 0x3800, -1, 1),
        ] {
            let seed = if seed_bits == 0x3800 { 0.5f64 } else { 0.25 };
            let params = gpu.buffer(&[
                count | (seed_bits << 16),
                u32::from(rx as u16) | (u32::from(ry as u16) << 16),
            ]);
            let table = gpu.table();
            let mut pixels = [[0x6a5au16; 4]; 100];
            unsafe {
                image.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                    square(10),
                    0,
                    NonNull::from(&pixels).cast(),
                    80,
                );
                table.setAddress_atIndex(params.gpuAddress(), push.buffer.into());
                table.setAddress_atIndex(sizes.gpuAddress(), plan.sizes_buffer.unwrap().into());
                for r in &plan.resources {
                    match r.slot {
                        MetalSlot::Buffer(i) => {
                            table.setAddress_atIndex(blob.gpuAddress(), i.into())
                        }
                        MetalSlot::Texture(i) => {
                            table.setTexture_atIndex(image.gpuResourceID(), i.into())
                        }
                        _ => panic!("unexpected resource"),
                    }
                }
            }
            gpu.grid(
                (&lib, &shader.function_name),
                &table,
                &[],
                (extent(1, 1), extent(8, 8)),
                &[&params, &blob, &sizes],
                &[&image],
            );
            unsafe {
                image.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(&mut pixels).cast(),
                    80,
                    square(10),
                    0,
                );
            }
            for (i, pixel) in pixels.iter().enumerate() {
                let (x, y) = (i % 10, i / 10);
                if x >= 8 || y >= 8 {
                    assert_eq!(*pixel, [0x6a5a; 4]);
                    continue;
                }
                let mut expected = [0f64; 4];
                for _ in 0..count {
                    for j in -ry..=ry {
                        for k in -rx..=rx {
                            let dx = x as f64 / 8. - 0.625 + seed * 0.3 * f64::from(k);
                            let dy = y as f64 / 8. - 0.25 + seed * 0.3 * f64::from(j);
                            let mut p = [0.; 4];
                            for (c, s) in [0.95, 1., 1.05, 1.1 + seed].into_iter().enumerate() {
                                let mut d = (dx * dx + dy * dy) * s * s * 0.25;
                                for _ in 0..6 {
                                    d = d * d + d;
                                }
                                p[c] = ((if c == 3 { 0.9 } else { 1. }) - d).max(0.);
                            }
                            for c in 0..4 {
                                expected[c] += (p[c] - p[3]).max(0.);
                            }
                        }
                    }
                }
                for (bits, reference) in pixel.iter().copied().zip(expected) {
                    assert!(bits < 0x7c00);
                    let exponent = i32::from(bits >> 10);
                    let actual = f64::from((bits & 1023) + if exponent == 0 { 0 } else { 1024 })
                        * 2f64.powi(exponent.max(1) - 25);
                    // Independent f64 reference. The original rounds six
                    // nonlinear iterations and the accumulation to half.
                    assert!(
                        (actual - reference).abs() < 0.015,
                        "({x},{y}) {actual} vs {reference}"
                    );
                    if count == 0 || rx < 0 {
                        assert_eq!(bits, 0);
                    }
                }
            }
        }
    }
}

mod advanced;
