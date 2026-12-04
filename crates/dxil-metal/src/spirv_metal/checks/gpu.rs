//! Opt-in Metal 4 readback tests. Compile, link and load the production bytes,
//! then bind from the returned plan. No runtime source compiler or disk PSO cache.

use super::*;
use crate::pso_cache::{library_from_file, Library, PipelineCache, PipelineCacheConfig};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::ptr::NonNull;

type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Texture = Retained<ProtocolObject<dyn MTLTexture>>;

struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    pipelines: PipelineCache,
    tools: MetalToolchain,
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
            tools: MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap(),
            files: toolchain::Scratch::new().unwrap(),
        }
    }

    fn shader(
        &self,
        source: ShaderSource<'_>,
        opts: &ShaderOptions,
    ) -> (Library, CompiledShader, ShaderTranslation) {
        let (compiled, t) = compile(source, opts, &self.tools).unwrap();
        let file = self.files.0.join(format!("{:032x}.metallib", compiled.key));
        std::fs::write(&file, &compiled.metallib).unwrap();
        let lib = library_from_file(&self.device, &file).unwrap();
        (lib, compiled, t)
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
}

fn dispatch(gpu: &Gpu, source: ShaderSource<'_>, mut opts: ShaderOptions, extra: bool) {
    opts.bindings.slots.insert((2, 7), MetalSlot::Buffer(5));
    opts.bindings.sizes_buffer = 11;
    opts.bindings.push_constant_buffer = 12;
    let (lib, shader, t) = gpu.shader(source, &opts);
    let pipeline = gpu
        .pipelines
        .compute_pipeline_from_function(None, &lib, &shader.function_name)
        .unwrap();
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
    let mut sizes = vec![
        0;
        plan.resources
            .iter()
            .filter(|r| r.runtime_array.is_some())
            .count()
    ];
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
    gpu.run(&[&bias, &input, &output, &sizes], &[], |cb| {
        let enc = cb.computeCommandEncoder().unwrap();
        enc.setComputePipelineState(&pipeline);
        enc.setArgumentTable(Some(&table));
        enc.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize {
                width: 2,
                height: 1,
                depth: 1,
            },
            MTLSize {
                width: threads[0] as usize,
                height: 1,
                depth: 1,
            },
        );
        enc.endEncoding();
    });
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
        dispatch(&gpu, ShaderSource::Spirv(&spv), opts.clone(), false);
        dispatch(
            &gpu,
            ShaderSource::Spirv(&cleaned.bytes),
            opts.clone(),
            false,
        );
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
    let (flib, fragment, t) = gpu.shader(fs, &opts);

    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&function(&vlib, &vertex.function_name)));
    desc.setFragmentFunctionDescriptor(Some(&function(&flib, &fragment.function_name)));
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
    desc.setVertexDescriptor(Some(&vd));
    let pipeline = gpu.pipelines.render_pipeline(None, &desc).unwrap();

    let vertices = gpu.buffer(&[-1., -1., 3., -1., -1., 3.].map(f32::to_bits));
    let src = gpu.texture(2, MTLTextureUsage::ShaderRead);
    let dst = gpu.texture(4, MTLTextureUsage::RenderTarget);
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

    gpu.run(&[&vertices], &[&src, &dst], |cb| {
        let pass = MTL4RenderPassDescriptor::new();
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(&dst));
        color.setLoadAction(MTLLoadAction::Clear);
        color.setStoreAction(MTLStoreAction::Store);
        let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
        enc.setRenderPipelineState(&pipeline);
        enc.setArgumentTable_atStages(&table, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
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
        unsafe { enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3) }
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
    for (i, pixel) in pixels.iter().enumerate() {
        let quadrant = (i % 4) / 2 + (i / 8) * 2;
        assert_eq!(
            *pixel,
            texels[quadrant],
            "{} pixel {i}, optimize={optimize}",
            vs.kind()
        );
    }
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
