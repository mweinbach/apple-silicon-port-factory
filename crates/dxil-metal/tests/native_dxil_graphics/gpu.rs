//! Run the exact exported functions in a linked Metal 4 pipeline. Repeat in
//! another process with only the serialized native shaders and no build tools.
use super::*;
use dxil_metal::{
    pso_cache::{self, PipelineCache, PipelineCacheConfig},
    runtime::{self, DescriptorTableEntry as Slot},
};
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::{path::Path, process::Command, ptr::NonNull};

#[path = "defined.rs"]
mod defined;
#[path = "standalone_gpu.rs"]
mod standalone_gpu;
#[path = "standalone_ordered_gpu.rs"]
mod standalone_ordered_gpu;

type Texture = Retained<Obj<dyn MTLTexture>>;
type Buffer = Retained<Obj<dyn MTLBuffer>>;
type Device = Obj<dyn MTLDevice>;
const VB: usize = runtime::VERTEX_BUFFER_BIND_POINT as usize + 2;
const N: usize = 8;
const FORMATS: [MTLPixelFormat; 3] = [
    MTLPixelFormat::RGBA32Float,
    MTLPixelFormat::RGBA32Uint,
    MTLPixelFormat::RGBA32Float,
];

fn buffer(d: &Device, data: &[u8]) -> Buffer {
    let b = d
        .newBufferWithLength_options(data.len(), MTLResourceOptions::StorageModeShared)
        .unwrap();
    // CPU owns the entire shared allocation until queue submission.
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), b.contents().cast().as_ptr(), data.len())
    }
    b
}

fn words(d: &Device, data: &[u32]) -> Buffer {
    buffer(
        d,
        &data
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    )
}

fn resource_id(id: MTLResourceID) -> u64 {
    // The SDK defines this opaque ABI value as a single u64.
    unsafe { std::mem::transmute(id) }
}

fn texture(d: &Device, format: MTLPixelFormat, source: bool) -> Texture {
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, N, N, source,
        )
    };
    desc.setUsage(if source {
        MTLTextureUsage::ShaderRead
    } else {
        MTLTextureUsage::RenderTarget
    });
    desc.setStorageMode(MTLStorageMode::Shared);
    d.newTextureWithDescriptor(&desc).unwrap()
}

fn region(n: usize) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: n,
            height: n,
            depth: 1,
        },
    }
}

fn red(level: usize, x: usize, y: usize) -> f32 {
    (100 * level + 10 * y + x + 1) as f32
}

fn upload(t: &Texture) {
    for level in 0..t.mipmapLevelCount() {
        let n = N >> level;
        let mut data: Vec<_> = (0..n * n)
            .map(|i| [red(level, i % n, i / n), 0., 0., 1.])
            .collect();
        // Tightly packed RGBA32F shared texture, one full mip per write.
        unsafe {
            t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(n),
                level,
                NonNull::new(data.as_mut_ptr().cast()).unwrap(),
                n * 16,
            )
        }
    }
}

fn read(t: &Texture) -> [[u32; 4]; N * N] {
    let mut out = [[0; 4]; N * N];
    // All render targets are tightly packed RGBA32, read after completion.
    unsafe {
        t.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(out.as_mut_ptr().cast()).unwrap(),
            N * 16,
            region(N),
            0,
        )
    }
    out
}

fn pipeline(
    d: &Device,
    dir: &Path,
    vs: (&ShaderReflection, &[u8]),
    ps: (&ShaderReflection, &[u8]),
) -> Retained<Obj<dyn MTLRenderPipelineState>> {
    let function = |(s, bytes): (&ShaderReflection, &[u8])| {
        assert!(!s.needs_function_constants && s.function_constants.is_empty());
        let file = dir.join(format!("{}.metallib", s.function_name));
        std::fs::write(&file, bytes).unwrap();
        let lib = pso_cache::library_from_file(d, &file).unwrap();
        let f = MTL4LibraryFunctionDescriptor::new();
        f.setLibrary(Some(&lib));
        f.setName(Some(&NSString::from_str(&s.function_name)));
        f
    };
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&function(vs)));
    desc.setFragmentFunctionDescriptor(Some(&function(ps)));
    let StageInfo::Vertex {
        inputs,
        needs_draw_params: false,
        ..
    } = &vs.0.info
    else {
        panic!("wrong VS ABI")
    };
    let vd = MTLVertexDescriptor::new();
    for input in inputs {
        let (format, offset) = match input.name.as_str() {
            "POSITION0" => (MTLVertexFormat::Float4, 0),
            "DATA3" => (MTLVertexFormat::Float2, 16),
            "TAG0" => (MTLVertexFormat::Int, 24),
            name => panic!("unbound {name}"),
        };
        assert!(input.attribute_index < 20);
        let index =
            runtime::STAGE_IN_ATTRIBUTE_START_INDEX as usize + usize::from(input.attribute_index);
        unsafe {
            let a = vd.attributes().objectAtIndexedSubscript(index);
            a.setFormat(format);
            a.setOffset(offset);
            a.setBufferIndex(VB);
        }
    }
    unsafe {
        vd.layouts()
            .objectAtIndexedSubscript(VB)
            .setStride(usize::MAX);
        desc.setRasterSampleCount(1);
        for (i, format) in FORMATS.into_iter().enumerate() {
            desc.colorAttachments()
                .objectAtIndexedSubscript(i)
                .setPixelFormat(format);
        }
    }
    if ps.0.info.standalone_ordered_inputs().is_some() {
        assert!(inputs.is_empty());
        desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
    } else {
        desc.setVertexDescriptor(Some(&vd));
    }
    PipelineCache::open(
        d,
        &PipelineCacheConfig {
            dir: None,
            max_archives: 0,
            flush_on_drop: false,
        },
    )
    .unwrap()
    .render_pipeline(None, &desc)
    .unwrap()
}

// NDC maps these three vertices to (0,0), (16,0), (0,16) after the VS
// doubles x. Distinct w make perspective interpolation and position.w visible.
// A dummy vertex makes accidental zero-base attribute fetch fail.
fn vertices(d: &Device) -> Buffer {
    let mut data = vec![0; 7];
    for (values, tag) in [
        ([-0.5f32, 1., 0.25, 1., 0., 0.], -7),
        ([3., 2., 0.5, 2., 2., 0.], -9),
        ([-2., -12., 1., 4., 0., 2.], -11),
    ] {
        data.extend(values.map(f32::to_bits));
        data.push(tag as u32);
    }
    words(d, &data)
}

fn draw(
    d: &Device,
    pso: &Obj<dyn MTLRenderPipelineState>,
    root: &RootSignature,
    indexed: bool,
    null: bool,
) {
    check(render(d, pso, root, indexed, null), indexed, null);
}

fn render(
    d: &Device,
    pso: &Obj<dyn MTLRenderPipelineState>,
    root: &RootSignature,
    indexed: bool,
    null: bool,
) -> [[[u32; 4]; N * N]; 3] {
    let vb = vertices(d);
    let ib = words(d, &[2, 3, 4]);
    let source = texture(d, MTLPixelFormat::RGBA32Float, true);
    upload(&source);
    let sd = MTLSamplerDescriptor::new();
    sd.setSupportArgumentBuffers(true);
    sd.setMinFilter(MTLSamplerMinMagFilter::Nearest);
    sd.setMagFilter(MTLSamplerMinMagFilter::Nearest);
    sd.setMipFilter(MTLSamplerMipFilter::Nearest);
    sd.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    sd.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    let sampler = d.newSamplerStateWithDescriptor(&sd).unwrap();
    let id = resource_id(sampler.gpuResourceID());
    let srv = if null {
        Slot::NULL
    } else {
        Slot::texture(resource_id(source.gpuResourceID()), 0., 0)
    };
    let slots = |v: &[Slot]| buffer(d, &v.iter().flat_map(|s| s.to_bytes()).collect::<Vec<_>>());
    let textures = slots(&[Slot::NULL, Slot::NULL, srv]);
    let samplers = slots(&[Slot::sampler(id, 0.), Slot::sampler(id, 1.)]);
    let layout = root.layout();
    let mut args = layout.new_argument_buffer();
    args.set_constants(layout, 0, 0, &[2f32, 1., 1., 1.].map(f32::to_bits));
    args.set_descriptor_table(layout, 1, textures.gpuAddress());
    let clamp = if indexed { 2. } else { 0. };
    args.set_constants(layout, 2, 0, &[0.5f32, 2., clamp, -1.].map(f32::to_bits));
    args.set_static_sampler_table(layout, samplers.gpuAddress());
    let image = buffer(d, &args.bytes);
    let targets = FORMATS.map(|format| texture(d, format, false));

    let set = d
        .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
        .unwrap();
    for b in [&vb, &ib, &textures, &samplers, &image] {
        set.addAllocation(Obj::from_ref(&**b));
    }
    for t in targets.iter().chain([&source]) {
        set.addAllocation(Obj::from_ref(&**t));
    }
    set.commit();
    let desc = MTL4ArgumentTableDescriptor::new();
    desc.setMaxBufferBindCount(VB + 1);
    desc.setSupportAttributeStrides(true);
    let table = d.newArgumentTableWithDescriptor_error(&desc).unwrap();
    // All slots are in range. Resources remain resident until the event.
    unsafe {
        table.setAddress_atIndex(
            textures.gpuAddress(),
            runtime::DESCRIPTOR_HEAP_BIND_POINT as usize,
        );
        table.setAddress_atIndex(
            samplers.gpuAddress(),
            runtime::SAMPLER_HEAP_BIND_POINT as usize,
        );
        table.setAddress_atIndex(
            image.gpuAddress(),
            runtime::ARGUMENT_BUFFER_BIND_POINT as usize,
        );
        table.setAddress_attributeStride_atIndex(vb.gpuAddress(), 28, VB);
    }
    let q = d.newMTL4CommandQueue().unwrap();
    let allocator = d.newCommandAllocator().unwrap();
    let cb = d.newCommandBuffer().unwrap();
    cb.beginCommandBufferWithAllocator(&allocator);
    cb.useResidencySet(&set);
    let pass = MTL4RenderPassDescriptor::new();
    for (i, t) in targets.iter().enumerate() {
        let c = unsafe { pass.colorAttachments().objectAtIndexedSubscript(i) };
        c.setTexture(Some(t));
        c.setLoadAction(MTLLoadAction::Clear);
        c.setStoreAction(MTLStoreAction::Store);
        c.setClearColor(MTLClearColor {
            red: 0.,
            green: 0.,
            blue: 0.,
            alpha: 0.,
        });
    }
    let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
    enc.setRenderPipelineState(pso);
    enc.setArgumentTable_atStages(&table, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
    enc.setViewport(MTLViewport {
        originX: 0.,
        originY: 0.,
        width: N as f64,
        height: N as f64,
        znear: 0.,
        zfar: 1.,
    });
    enc.setFrontFacingWinding(if indexed {
        MTLWinding::CounterClockwise
    } else {
        MTLWinding::Clockwise
    });
    // Both paths fetch vertices 1..=3. Their D3D vertex IDs differ.
    unsafe {
        if indexed {
            enc.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferLength_instanceCount_baseVertex_baseInstance(
                MTLPrimitiveType::Triangle, 3, MTLIndexType::UInt32, ib.gpuAddress(), ib.length(), 1, -1, 3
            );
        } else {
            enc.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                MTLPrimitiveType::Triangle,
                1,
                3,
                1,
                3,
            );
        }
    }
    enc.endEncoding();
    cb.endCommandBuffer();
    let event = d.newSharedEvent().unwrap();
    let mut command = NonNull::from(&*cb);
    unsafe { q.commit_count(NonNull::from(&mut command), 1) };
    q.signalEvent_value(Obj::from_ref(&*event), 1);
    assert!(
        event.waitUntilSignaledValue_timeoutMS(1, 30_000),
        "GPU timeout"
    );
    targets.each_ref().map(read)
}

fn check([colors, ids, slopes]: [[[u32; 4]; N * N]; 3], indexed: bool, null: bool) {
    for i in 0..N * N {
        let (x, y) = (i % N, i / N);
        if x < 2 {
            assert_eq!(
                [colors[i], ids[i], slopes[i]],
                [[0; 4]; 3],
                "discard ({x},{y})"
            );
            continue;
        }
        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
        let (u, v) = (fx / N as f32, fy / N as f32);
        let one_over_w = 1. - u / 4. - 3. * v / 8.;
        let mip = if indexed { 2 } else { 1 };
        let sampled = if null {
            0.
        } else {
            let biased = if indexed { 2 } else { 0 };
            let tx = ((x >> biased) + 1).min((N >> biased) - 1);
            let ty = (y >> biased).saturating_sub(1);
            red(mip, x >> mip, y >> mip) + 0.125 * red(biased, tx, ty)
        };
        // The fourth channel is D3D SV_Position.w, the reciprocal of
        // interpolated 1/w. The third remains a perspective varying.
        let expected = [sampled * 0.5, u, v / 4. / one_over_w, 1. / one_over_w];
        let actual = colors[i].map(f32::from_bits);
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 2e-5),
            "color ({x},{y}) {actual:?}, expected {expected:?}, indexed={indexed} null={null}"
        );
        assert_eq!(
            ids[i],
            [
                if indexed { 2 } else { 0 },
                0,
                -7i32 as u32,
                if indexed { 13 } else { 7 }
            ],
            "IDs ({x},{y}) indexed={indexed}"
        );
        assert_eq!(
            slopes[i].map(f32::from_bits),
            [fy, fx, (y & !1) as f32 + 0.5, (x & !1) as f32 + 0.5],
            "derivatives ({x},{y})"
        );
    }
    eprintln!("matched {N}x{N} pixels on three attachments, indexed={indexed} null={null}");
}

fn exercise(dir: &Path, kind: BackendKind) {
    let p = ShaderPipeline::with_backend(
        CacheConfig {
            disk_dir: Some(dir.join("cache")),
            memory_limit_bytes: 1 << 20,
        },
        kind,
    )
    .unwrap();
    assert_eq!(p.policy(), CompilerPolicy::Native);
    assert!(!converter_available() && !dxilconv::available());
    let root = p.root_signature(&root_desc().to_blob()).unwrap();
    let opts = CompileOptions {
        min_macos: Some("26.0.0".into()),
        ..Default::default()
    };
    let ps_opts = CompileOptions {
        int_rt_mask: 2,
        metal_function_name: Some("custom_pixel".into()),
        ..opts.clone()
    };
    let v = CompileRequest::new(VS, Some(&root), &opts).stage(ShaderStage::Vertex);
    let f = CompileRequest::new(PS, Some(&root), &ps_opts).stage(ShaderStage::Fragment);
    // This test supplies a single fixed layout. Even a warm cache has to
    // respect a rejection from the caller's layout/state validation.
    let (vs, ps) = p.compile_graphics(1, &v, Some(&f), || Ok(())).unwrap();
    let ps = ps.unwrap();
    assert!(
        matches!(p.compile_graphics(1, &v, Some(&f), || Err(Error::Unsupported("layout".into()))),
        Err(Error::Unsupported(reason)) if reason == "layout")
    );
    for shader in [&vs, &ps] {
        assert_eq!(shader.producer, ShaderProducer::NativeDxil);
        assert_eq!(shader.function_name, shader.reflection.function_name);
    }
    assert_eq!(vs.function_name, "port_vertex");
    assert_eq!(ps.function_name, "custom_pixel");
    if kind == BackendKind::CacheOnly {
        assert_eq!(p.stats().disk_hits, 2);
        assert_eq!(p.stats().compiles, 0);
    } else {
        assert_eq!(p.stats().compiles, 2);
    }
    let d = MTLCreateSystemDefaultDevice().unwrap();
    eprintln!("{kind:?} on {}", d.name());
    let run = |pso: Retained<Obj<dyn MTLRenderPipelineState>>| {
        draw(&d, &pso, &root, false, false);
        draw(&d, &pso, &root, true, false);
        draw(&d, &pso, &root, false, true);
    };
    run(pipeline(
        &d,
        dir,
        (&vs.reflection, &vs.metallib),
        (&ps.reflection, &ps.metallib),
    ));
    if kind == BackendKind::InProcess {
        eprintln!("repeating with optional passes disabled");
        let base = dir.join("baseline");
        std::fs::create_dir(&base).unwrap();
        let tools =
            spirv_metal::MetalToolchain::discover(spirv_metal::MetalTarget::macos(26, 0)).unwrap();
        let v = native_dxil::translate_unoptimized(&v).unwrap();
        let f = native_dxil::translate_unoptimized(&f).unwrap();
        run(pipeline(
            &d,
            &base,
            (&v.reflection, &tools.compile(&v.msl).unwrap()),
            (&f.reflection, &tools.compile(&f.msl).unwrap()),
        ));
    }
}

#[test]
fn linked_draw() {
    const CHILD: &str = "PORT_TEST_GRAPHICS_CHILD";
    if let Some(dir) = std::env::var_os(CHILD) {
        let kind = if std::env::var("PORT_SHADER_BACKEND").as_deref() == Ok("cache-only") {
            BackendKind::CacheOnly
        } else {
            BackendKind::InProcess
        };
        return exercise(Path::new(&dir), kind);
    }
    if !MTLCreateSystemDefaultDevice().is_some_and(|d| d.supportsFamily(MTLGPUFamily::Metal4))
        || !spirv_metal::metal_toolchain_supports_4_0()
    {
        assert!(
            std::env::var_os("PORT_REQUIRE_NATIVE_TESTS").is_none(),
            "Metal 4 device and tools required"
        );
        eprintln!("skipping linked DXIL draw without a Metal 4 device and tools");
        return;
    }
    let dir = std::env::temp_dir().join(format!("native-graphics-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for player in [false, true] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "gpu::linked_draw",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, &dir)
            .env("PORT_SHADER_COMPILER", "native")
            .env("PORT_SHADER_TARGET", "macos-26.0")
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env_remove("PORT_SHADER_FINGERPRINT")
            .env_remove("AW2_SHADER_FINGERPRINT")
            .env_remove("PORT_SHADER_BACKEND")
            .env_remove("AW2_SHADER_BACKEND");
        if player {
            child
                .env("PORT_SHADER_BACKEND", "cache-only")
                .env("PATH", dir.join("no-tools"))
                .env("PORT_SHADERD", dir.join("no-worker"))
                .env("PORT_SHADER_TARGET", "not-a-build-target");
        }
        assert!(child.status().unwrap().success(), "player={player}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
