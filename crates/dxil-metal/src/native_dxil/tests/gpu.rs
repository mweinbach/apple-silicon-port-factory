//! Explicit hardware tests. A requested run fails on a missing device or tool.
//! Only the separately named reference test opens the compatibility producer.
use super::*;
use crate::{
    pso_cache::{PipelineCache, PipelineCacheConfig},
    runtime::{DescriptorTableEntry as Slot, ARGUMENT_BUFFER_BIND_POINT},
};
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_foundation::{NSString, NSURL};
use objc2_metal::*;
use std::ptr::NonNull;
mod case;
mod checked_cbv;
mod cbv_spans;
mod guarded_floors;
mod threaded_joins;
mod compute_root_rows;
mod convergence;
mod draw;
mod gather;
mod images;
mod numeric;
mod prepared;

mod atomics;
mod defined;
mod fixed_axis;
mod fused;
mod products;
mod identities;
mod ratio_residuals;
mod reciprocal;
mod octahedral;
mod repeated_diamonds;
mod descriptors;
mod memory_cases;
mod precision;
mod sample_join;
mod sample_priority;
mod sample_run;
mod private_tables;
mod shared_vectors;
mod shared_zero;
mod static_fields;
mod static_run;
mod structured_words;
mod storage;
mod subgroup_captures;
mod terminal_tiles;
mod tessellation;
mod uav;
mod unsigned64;
mod wave_predicates;
mod waves;

type Buffer = Retained<Obj<dyn MTLBuffer>>;
type Texture = Retained<Obj<dyn MTLTexture>>;

struct Gpu {
    device: Retained<Obj<dyn MTLDevice>>,
    compiler: PipelineCache,
}

struct Kernel {
    pso: Retained<Obj<dyn MTLComputePipelineState>>,
    threads: [u32; 3],
    reference: bool,
}

fn size([x, y, z]: [u32; 3]) -> MTLSize {
    MTLSize {
        width: x as usize,
        height: y as usize,
        depth: z as usize,
    }
}

fn rid(id: MTLResourceID) -> u64 {
    // MTLResourceID is the SDK's opaque single-u64 ABI value.
    unsafe { std::mem::transmute(id) }
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn read(buffer: &Obj<dyn MTLBuffer>) -> Vec<u32> {
    assert_eq!(buffer.length() % 4, 0);
    // Shared storage, CPU-owned again after the queue's completion event.
    unsafe {
        std::slice::from_raw_parts(
            buffer.contents().cast::<u32>().as_ptr(),
            buffer.length() / 4,
        )
        .to_vec()
    }
}

impl Gpu {
    fn new() -> Self {
        // The override is only the first of several loader candidates. For
        // an independence run, check every path in the test process itself.
        if std::env::var("PORT_NATIVE_DXIL_ASSERT_NO_CONVERTER").as_deref() == Ok("1") {
            for file in crate::ffi::candidate_paths() {
                assert!(
                    !file.try_exists().unwrap(),
                    "converter available at {file:?}"
                );
            }
            eprintln!("all converter search paths absent");
        }
        let device = MTLCreateSystemDefaultDevice().expect("Metal 4 device required");
        assert!(device.supportsFamily(MTLGPUFamily::Metal4));
        eprintln!("native DXIL GPU tests on {}", device.name());
        let compiler = PipelineCache::open(
            &device,
            &PipelineCacheConfig {
                dir: None,
                max_archives: 0,
                flush_on_drop: false,
            },
        )
        .unwrap();
        Self { device, compiler }
    }

    fn pipeline(&self, lib: &Obj<dyn MTLLibrary>, reflection: &ShaderReflection) -> Kernel {
        let StageInfo::Compute { threadgroup_size } = reflection.info else {
            panic!("expected compute")
        };
        let pso =
            if reflection.needs_function_constants || !reflection.function_constants.is_empty() {
                // The converter can emit function constants even for an ordinary
                // structured counter. Use the runtime's standalone defaults.
                let values = MTLFunctionConstantValues::new();
                for c in &reflection.function_constants {
                    let ty = MTLDataType(c.ty as usize);
                    let mut data = match c.name.as_str() {
                        crate::air_tbuf::TBUF_READ_MASK_FC_NAME
                        | crate::air_tbuf::TBUF_WRITE_MASK_FC_NAME => {
                            assert_eq!(ty, MTLDataType::ULong);
                            u128::MAX
                        }
                        _ if matches!(
                            ty,
                            MTLDataType::Bool
                                | MTLDataType::Int
                                | MTLDataType::Int4
                                | MTLDataType::Float
                        ) =>
                        {
                            0
                        }
                        _ => panic!("unhandled reference constant {c:?}"),
                    };
                    // Metal copies at most 16 bytes for the checked scalar/vector types.
                    unsafe {
                        values.setConstantValue_type_withName(
                            NonNull::from(&mut data).cast(),
                            ty,
                            &NSString::from_str(&c.name),
                        );
                    }
                }
                let base = MTL4LibraryFunctionDescriptor::new();
                base.setLibrary(Some(lib));
                base.setName(Some(&NSString::from_str(&reflection.function_name)));
                let function = MTL4SpecializedFunctionDescriptor::new();
                function.setFunctionDescriptor(Some(&base));
                function.setConstantValues(Some(&values));
                let desc = MTL4ComputePipelineDescriptor::new();
                desc.setComputeFunctionDescriptor(Some(&function));
                self.compiler.compute_pipeline(None, &desc).unwrap()
            } else {
                self.compiler
                    .compute_pipeline_from_function(None, lib, &reflection.function_name)
                    .unwrap()
            };
        Kernel {
            pso,
            threads: threadgroup_size,
            reference: false,
        }
    }

    /// Kernel for a compiler-owned helper with a two-pointer root at buffer 2.
    fn probe(&self, msl: String) -> Kernel {
        self.native(&Translation {
            group_refinements: vec![],
            msl,
            source_entry: "probe".into(),
            phi_refinements: vec![],
            optimizations: vec![],
            fragment_gradients: vec![],
            access: vec![],
            uav_ordering: Default::default(),
            reflection: ShaderReflection {
                stage: ShaderStage::Compute,
                function_name: "probe".into(),
                resources: vec![],
                needs_function_constants: false,
                function_constants: vec![],
                info: StageInfo::Compute {
                    threadgroup_size: [32, 1, 1],
                },
                json: String::new(),
            },
        })
    }

    fn native(&self, t: &Translation) -> Kernel {
        self.pipeline(&self.native_library(t), &t.reflection)
    }

    fn native_library(&self, t: &Translation) -> Retained<Obj<dyn MTLLibrary>> {
        self.compile_library(&t.msl, &t.source_entry, MTLLanguageVersion(4 << 16))
    }

    fn compile_library(
        &self,
        source: &str,
        entry: &str,
        version: MTLLanguageVersion,
    ) -> Retained<Obj<dyn MTLLibrary>> {
        let opts = MTLCompileOptions::new();
        opts.setLanguageVersion(version);
        opts.setMathMode(MTLMathMode::Safe);
        opts.setMathFloatingPointFunctions(MTLMathFloatingPointFunctions::Precise);
        let desc = MTL4LibraryDescriptor::new();
        desc.setSource(Some(&NSString::from_str(source)));
        desc.setOptions(Some(&opts));
        self.compiler
            .compiler()
            .newLibraryWithDescriptor_error(&desc)
            .unwrap_or_else(|e| panic!("Metal compile of {entry} failed: {e}"))
    }

    fn reference_shader(&self, req: &CompileRequest<'_>) -> crate::CompiledShader {
        let mut signed = req.dxil.to_vec();
        dxbc::sign_container(&mut signed).unwrap();
        let shader = crate::compile_uncached(&CompileRequest {
            dxil: &signed,
            ..*req
        })
        .unwrap();
        assert_eq!(shader.producer, crate::ShaderProducer::Msc);
        shader
    }

    fn reference(&self, req: &CompileRequest<'_>) -> Kernel {
        let shader = self.reference_shader(req);
        Kernel {
            reference: true,
            ..self.metallib(&shader)
        }
    }

    fn metallib(&self, shader: &crate::CompiledShader) -> Kernel {
        self.pipeline(&self.load_library(shader), &shader.reflection)
    }

    fn load_library(&self, shader: &crate::CompiledShader) -> Retained<Obj<dyn MTLLibrary>> {
        let dir = std::env::temp_dir().join(format!(
            "native-dxil-library-{}-{:032x}",
            std::process::id(),
            shader.key
        ));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("shader.metallib");
        std::fs::write(&file, &shader.metallib).unwrap();
        let url = NSURL::fileURLWithPath(&NSString::from_str(file.to_str().unwrap()));
        let lib = self.device.newLibraryWithURL_error(&url);
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
        lib.unwrap()
    }

    fn kernels(&self, dxil: &[u8], rs: &RootSignature, reference: bool) -> Vec<Kernel> {
        let opts = CompileOptions::default();
        let req = CompileRequest::new(dxil, Some(rs), &opts);
        let mut kernels = vec![
            self.native(&translate_unoptimized(&req).unwrap()),
            self.native(&translate(&req).unwrap()),
        ];
        if reference {
            kernels.push(self.reference(&req));
        }
        kernels
    }

    fn buffer(&self, data: &[u8]) -> Buffer {
        let b = self
            .device
            .newBufferWithLength_options(data.len(), MTLResourceOptions::StorageModeShared)
            .unwrap();
        // The shared allocation has exactly data.len() writable bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), b.contents().cast().as_ptr(), data.len());
        }
        b
    }

    fn table(&self, slots: &[Slot]) -> Buffer {
        self.buffer(&slots.iter().flat_map(|s| s.to_bytes()).collect::<Vec<_>>())
    }

    fn texture(
        &self,
        format: MTLPixelFormat,
        w: usize,
        h: usize,
        usage: MTLTextureUsage,
    ) -> Texture {
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, w, h, false,
            )
        };
        desc.setUsage(usage);
        desc.setStorageMode(MTLStorageMode::Shared);
        self.device.newTextureWithDescriptor(&desc).unwrap()
    }

    fn dispatch(
        &self,
        k: &Kernel,
        root: &[u8],
        buffers: &[&Buffer],
        textures: &[&Texture],
        groups: [u32; 3],
    ) {
        self.dispatch_bound(k, root, (buffers, textures), groups, [None; 2], || {});
    }

    fn dispatch_bound(
        &self,
        k: &Kernel,
        root: &[u8],
        (buffers, textures): (&[&Buffer], &[&Texture]),
        groups: [u32; 3],
        heaps: [Option<&Buffer>; 2],
        before_commit: impl FnOnce(),
    ) {
        let d = &self.device;
        let root = self.buffer(root);
        let desc = MTL4ArgumentTableDescriptor::new();
        desc.setMaxBufferBindCount(3);
        let args = d.newArgumentTableWithDescriptor_error(&desc).unwrap();
        // Slots 0 through 2 are in range. The root and all indirect allocations stay
        // resident and alive until the shared event signals completion.
        unsafe {
            for (i, heap) in heaps.into_iter().enumerate() {
                if let Some(heap) = heap {
                    args.setAddress_atIndex(heap.gpuAddress(), i);
                }
            }
            args.setAddress_atIndex(root.gpuAddress(), ARGUMENT_BUFFER_BIND_POINT as usize);
        }
        self.submit(
            std::iter::once(&root)
                .chain(buffers.iter().copied())
                .chain(heaps.into_iter().flatten()),
            before_commit,
            textures,
            |enc| {
                enc.setComputePipelineState(&k.pso);
                enc.setArgumentTable(Some(&args));
                enc.dispatchThreadgroups_threadsPerThreadgroup(size(groups), size(k.threads));
            },
        );
    }

    fn submit<'a>(
        &self,
        buffers: impl IntoIterator<Item = &'a Buffer>,
        before_commit: impl FnOnce(),
        textures: &[&Texture],
        encode: impl FnOnce(&Obj<dyn MTL4ComputeCommandEncoder>),
    ) {
        let d = &self.device;
        let set = d
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap();
        for b in buffers {
            set.addAllocation(Obj::from_ref(&**b));
        }
        for t in textures {
            set.addAllocation(Obj::from_ref(&***t));
        }
        set.commit();
        let q = d.newMTL4CommandQueue().unwrap();
        q.addResidencySet(&set);
        let allocator = d.newCommandAllocator().unwrap();
        let cb = d.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&allocator);
        let enc = cb.computeCommandEncoder().unwrap();
        encode(&enc);
        enc.endEncoding();
        cb.endCommandBuffer();
        before_commit();
        let done = d.newSharedEvent().unwrap();
        let mut pointer = NonNull::from(&*cb);
        unsafe {
            q.commit_count(NonNull::from(&mut pointer), 1);
        }
        q.signalEvent_value(Obj::from_ref(&*done), 1);
        assert!(
            done.waitUntilSignaledValue_timeoutMS(1, 30_000),
            "GPU timed out"
        );
    }
}

fn region(w: usize, h: usize) -> MTLRegion {
    MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: w,
            height: h,
            depth: 1,
        },
    }
}

fn row_words(t: &Texture) -> usize {
    let words = match t.pixelFormat() {
        MTLPixelFormat::R32Sint
        | MTLPixelFormat::R32Uint
        | MTLPixelFormat::RG11B10Float
        | MTLPixelFormat::RG16Float => 1,
        MTLPixelFormat::RG32Uint => 2,
        MTLPixelFormat::RGBA32Float | MTLPixelFormat::RGBA32Uint | MTLPixelFormat::RGBA32Sint => 4,
        format => panic!("unexpected fixture format {format:?}"),
    };
    t.width() * words
}

fn upload(texture: &Texture, data: &[u32]) {
    assert_eq!(row_words(texture) * texture.height(), data.len());
    // Tightly packed 32-bit words in shared storage.
    unsafe {
        texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region(texture.width(), texture.height()),
            0,
            NonNull::new(data.as_ptr().cast_mut().cast()).unwrap(),
            row_words(texture) * 4,
        );
    }
}

fn samplers(g: &Gpu, reference: bool) {
    let pixels = [
        [1., 0., 0., 1.],
        [0., 2., 0., 1.],
        [0., 0., 3., 1.],
        [4., 4., 4., 1.],
    ]
    .map(|v| v.map(f32::to_bits));
    let tex = g.texture(
        MTLPixelFormat::RGBA32Float,
        4,
        1,
        MTLTextureUsage::ShaderRead,
    );
    upload(&tex, pixels.as_flattened());
    let srv = g.table(&[Slot::texture(rid(tex.gpuResourceID()), 0., 0)]);
    let make = |mode| {
        let desc = MTLSamplerDescriptor::new();
        desc.setSAddressMode(mode);
        desc.setSupportArgumentBuffers(true);
        g.device.newSamplerStateWithDescriptor(&desc).unwrap()
    };
    let mirror = make(MTLSamplerAddressMode::MirrorRepeat);
    let clamp = make(MTLSamplerAddressMode::ClampToEdge);
    let mut expected = vec![];
    for lane in 0..16 {
        let u = -1.0 + (lane as f32 + 0.5) * 3.0 / 16.0;
        let t = u.rem_euclid(2.);
        for x in [t.min(2. - t), u.clamp(0., 1.)] {
            expected.extend(pixels[((x * 4.) as usize).min(3)]);
        }
    }
    for statics in [false, true] {
        let rs = sampler_root(statics);
        let l = rs.layout();
        for k in g.kernels(SAMPLERS, &rs, reference) {
            for reversed in [false, true] {
                let mut slots = [
                    Slot::sampler(rid(mirror.gpuResourceID()), 0.),
                    Slot::sampler(rid(clamp.gpuResourceID()), 0.),
                ];
                if statics != reversed {
                    slots.reverse();
                }
                let smp = g.table(&slots);
                let out = g.buffer(&[0xcd; 16 * 2 * 16 + 16]);
                let mut root = l.new_argument_buffer();
                root.set_descriptor_table(l, 0, srv.gpuAddress());
                root.set_root_descriptor(l, 1, out.gpuAddress());
                if statics {
                    root.set_static_sampler_table(l, smp.gpuAddress());
                } else {
                    root.set_descriptor_table(l, 2, smp.gpuAddress());
                }
                g.dispatch(&k, &root.bytes, &[&srv, &smp, &out], &[&tex], [1, 1, 1]);
                let words = read(&out);
                assert_eq!(&words[128..], &[0xcdcdcdcd; 4]);
                let mismatches = words[..128]
                    .chunks_exact(4)
                    .zip(expected.chunks_exact(4))
                    .filter(|(a, b)| a != b)
                    .count();
                assert_eq!(
                    mismatches,
                    if reversed { 16 } else { 0 },
                    "statics={statics}, reversed={reversed}"
                );
            }
        }
    }
}

fn control(g: &Gpu, reference: bool) {
    let rs = control_root();
    let l = rs.layout();
    let data: Vec<_> = (0..16u32)
        .flat_map(|i| [0x80000000 + i, 0xfedcba98 - i * 123])
        .collect();
    let src = g.buffer(&bytes(&data));
    for k in g.kernels(CONTROL, &rs, reference) {
        for rounds in [0, 5] {
            let out = g.buffer(&[0xcd; 16 * 16 + 16]);
            let mut slots = [Slot::NULL; 5];
            slots[3] = Slot::buffer(src.gpuAddress(), src.length() as u64);
            slots[4] = Slot::buffer(out.gpuAddress(), out.length() as u64);
            let table = g.table(&slots);
            let mut root = l.new_argument_buffer();
            let salt = 0xbaadf00du32;
            root.set_constants(l, 0, 0, &[13, rounds, salt]);
            root.set_descriptor_table(l, 1, table.gpuAddress());
            g.dispatch(&k, &root.bytes, &[&src, &out, &table], &[], [2, 1, 1]);
            let mut expected = vec![0xcdcdcdcd; 16 * 4 + 4];
            for lane in 0..13 {
                let (mut a, mut b, mut acc) = (data[2 * lane], data[2 * lane + 1], salt);
                for n in 0..rounds + (lane as u32 & 1) {
                    acc = acc.wrapping_mul(33) ^ a.wrapping_add(n);
                    std::mem::swap(&mut a, &mut b);
                }
                expected[4 * lane..4 * lane + 3].copy_from_slice(&[a, b, acc]);
            }
            assert_eq!(
                read(&out),
                expected,
                "loop with {rounds} rounds, including untouched words and tail"
            );
        }
    }
}

fn run(reference: bool) {
    let g = Gpu::new();
    // The public entry name is looked up in the library exactly, including
    // names that would be keywords if used as MSL source identifiers.
    let opts = CompileOptions {
        metal_function_name: Some("kernel".into()),
        ..Default::default()
    };
    let rs = control_root();
    let t = translate(&CompileRequest::new(CONTROL, Some(&rs), &opts)).unwrap();
    assert_eq!(t.reflection.function_name, "kernel");
    g.native(&t);
    samplers(&g, reference);
    control(&g, reference);
    texels(&g, reference);
    terminal_store(&g, reference);
    images::layers(&g, reference);
    images::cubes(&g, reference);
    images::bounds(&g);
    images::gradients(&g, reference);
    images::comparison(&g, reference);
    numeric::run(&g, reference);
    guarded(&g, reference);
    paths(&g, reference);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_native() {
    run(false)
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn dispatch_against_reference() {
    run(true)
}

fn read_texture(t: &Texture) -> Vec<u32> {
    let mut data = vec![0; row_words(t) * t.height()];
    // Shared storage, after the completion event.
    unsafe {
        t.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(data.as_mut_ptr().cast()).unwrap(),
            row_words(t) * 4,
            region(t.width(), t.height()),
            0,
        );
    }
    data
}

fn terminal_store(g: &Gpu, reference: bool) {
    let rs = texel_root();
    let kernels = g.kernels(TERMINAL_STORE, &rs, reference);
    check_terminal_store(g, &rs, &kernels, false);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn checked_texture_updates() {
    let g = Gpu::new();
    let rs = texel_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(TERMINAL_STORE, Some(&rs), &opts);
    for base in [Passes::NONE, Passes::default()] {
        let kernels = [false, true].map(|texture_updates| {
            let t = translate_with_passes(
                &req,
                Passes {
                    texture_updates,
                    ..base
                },
            )
            .unwrap();
            let count = if texture_updates { 2 } else { 0 };
            assert_eq!(t.msl.matches("checked UAV update").count(), count);
            g.native(&t)
        });
        check_terminal_store(&g, &rs, &kernels, true);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_texture_updates() {
    let g = Gpu::new();
    let rs = texel_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(TERMINAL_STORE, Some(&rs), &opts);
    check_terminal_store(&g, &rs, &[g.reference(&req)], false);
}

fn check_terminal_store(g: &Gpu, rs: &RootSignature, kernels: &[Kernel], check_null: bool) {
    let l = rs.layout();
    let dst = g.texture(
        MTLPixelFormat::RGBA32Sint,
        9,
        1,
        MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
    );
    let table = g.table(&[
        Slot::NULL,
        Slot::texture(rid(dst.gpuResourceID()), 0., 0),
        Slot::NULL,
    ]);
    let mut root = l.new_argument_buffer();
    root.set_descriptor_table(l, 0, table.gpuAddress());
    let input: Vec<u32> = (100..136).collect();
    let mut expected = input.clone();
    // The ninth texel is a guard. The first eight lanes take 0..7 back edges.
    for x in 0..8 {
        for c in 0..4 {
            let idx = 4 * x + c;
            let n = input[idx] as i32 + x as i32 * [3, -7, 11, 1][c];
            expected[idx] = (n ^ [17, 33, 65, 129][c]) as u32;
        }
    }
    for k in kernels {
        upload(&dst, &input);
        g.dispatch(k, &root.bytes, &[&table], &[&dst], [1, 1, 1]);
        assert_eq!(read_texture(&dst), expected);
        if check_null {
            let empty = g.table(&[Slot::NULL, Slot::NULL, Slot::NULL]);
            root.set_descriptor_table(l, 0, empty.gpuAddress());
            upload(&dst, &input);
            g.dispatch(k, &root.bytes, &[&empty], &[&dst], [1, 1, 1]);
            assert_eq!(read_texture(&dst), input);
            root.set_descriptor_table(l, 0, table.gpuAddress());
            g.dispatch(k, &root.bytes, &[&table], &[&dst], [1, 1, 1]);
            assert_eq!(read_texture(&dst), expected);
        }
    }
}

fn texels(g: &Gpu, reference: bool) {
    let rs = texel_root();
    let l = rs.layout();
    let src = g.texture(
        MTLPixelFormat::RGBA32Sint,
        5,
        3,
        MTLTextureUsage::ShaderRead,
    );
    let dst = g.texture(
        MTLPixelFormat::RGBA32Sint,
        7,
        3,
        MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
    );
    let data: Vec<_> = (0..15u32)
        .map(|i| {
            [
                i.wrapping_mul(0x93c74051),
                i.wrapping_sub(11),
                8u32.wrapping_sub(i),
                i * 123,
            ]
        })
        .collect();
    upload(&src, data.as_flattened());
    let n = 8 * 4 * 8;
    for k in g.kernels(TEXELS, &rs, reference) {
        for null in [false, true] {
            upload(&dst, &[0xcdcdcdcd; 7 * 3 * 4]);
            let out = g.buffer(&bytes(&vec![0xcdcdcdcd; n + 4]));
            let slots = [
                if null {
                    Slot::NULL
                } else {
                    Slot::texture(rid(src.gpuResourceID()), 0., 0)
                },
                Slot::texture(rid(dst.gpuResourceID()), 0., 0),
                Slot::buffer(out.gpuAddress(), (n * 4) as u64),
            ];
            let table = g.table(&slots);
            let mut root = l.new_argument_buffer();
            root.set_descriptor_table(l, 0, table.gpuAddress());
            g.dispatch(&k, &root.bytes, &[&table, &out], &[&src, &dst], [2, 2, 1]);
            let mut image = vec![];
            let mut echo = vec![];
            for y in 0..4 {
                for x in 0..8 {
                    let [a, b, c, d] = if !null && (1..=5).contains(&x) && y < 2 {
                        data[(y + 1) * 5 + x - 1]
                    } else {
                        [0; 4]
                    };
                    let hi = if a == 0 {
                        u32::MAX
                    } else {
                        31 - a.leading_zeros()
                    };
                    let lo = if a == 0 { u32::MAX } else { a.trailing_zeros() };
                    let mask = a.reverse_bits() ^ hi.wrapping_mul(257) ^ lo;
                    let rgba = [(b as i32).min(c as i32) as u32, mask, a.count_ones(), d];
                    if x < 7 && y < 3 {
                        image.extend(rgba);
                        echo.extend(rgba);
                    } else {
                        echo.extend([0; 4]);
                    }
                    echo.extend([
                        if null { 0 } else { 5 | 3 << 16 },
                        u32::from(!null),
                        7 | 3 << 16,
                        (n * 4) as u32,
                    ]);
                }
            }
            echo.extend([0xcdcdcdcd; 4]);
            assert_eq!(read_texture(&dst), image, "signed texels, null={null}");
            let actual = read(&out);
            if k.reference && null && actual.get(4..6) == Some(&[65537, 1]) {
                // D3D11.3 §22.4.14 requires all zero dimensions on an
                // unbound texture. The reference can expose a 1x1 dummy
                // instead. Diagnose just that exact discrepancy. Still
                // compare every lane and guard. Native must always give zero.
                eprintln!("reference divergence: null SRV reports 1x1, one mip");
                for lane in echo[..n].chunks_exact_mut(8) {
                    lane[4..6].copy_from_slice(&[65537, 1]);
                }
            }
            assert_eq!(
                actual, echo,
                "UAV read after write, dimensions, null={null}"
            );
        }
    }
}

#[test]
#[ignore = "requires PORT_NATIVE_DXIL_MANIFEST and a physical Metal 4 device"]
fn compile_manifest() {
    let g = Gpu::new();
    super::corpus::replay(|t| {
        objc2::rc::autoreleasepool(|_| {
            let k = g.native(t);
            let count = k.threads.into_iter().product::<u32>();
            assert!(count as usize <= k.pso.maxTotalThreadsPerThreadgroup());
        })
    });
}

fn original_compute(hash: u128) -> (Vec<u8>, std::sync::Arc<RootSignature>) {
    use crate::pso_manifest::{PortablePsoManifest, PsoRecipe};
    let manifest = PortablePsoManifest::load(
        std::env::var_os("PORT_NATIVE_DXIL_MANIFEST").expect("portable recipe directory"),
    )
    .unwrap();
    let roots = manifest
        .entries
        .iter()
        .filter_map(|e| match e.recipe {
            PsoRecipe::Compute {
                cs_hash, rs_hash, ..
            } if cs_hash == hash => Some(rs_hash),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        roots.len(),
        1,
        "expected a unique original shader/root pair"
    );
    let bytes = manifest.read_blob(hash).unwrap();
    let blob = manifest.read_blob(*roots.first().unwrap()).unwrap();
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&blob).unwrap());
    (bytes, rs)
}

fn captured_root(
    g: &Gpu,
    rs: &RootSignature,
    entries: &[(&ResourceAccess, Slot)],
    buffers: &mut Vec<Buffer>,
) -> Vec<u8> {
    use std::collections::BTreeMap;
    let l = rs.layout();
    let param = |off| l.parameters.iter().position(|p| p.offset == off).unwrap();
    let mut root = l.new_argument_buffer();
    let mut tables = BTreeMap::<u32, Vec<Slot>>::new();
    for &(r, slot) in entries {
        match r.binding {
            Binding::Root { offset } if slot.gpu_va != 0 => {
                root.set_root_descriptor(l, param(offset), slot.gpu_va);
            }
            Binding::Table { offset, index } => {
                r.check_descriptor(&slot).unwrap();
                assert!(index < 65536);
                let slots = tables.entry(offset).or_default();
                slots.resize(slots.len().max(index as usize + 1), Slot::NULL);
                assert_eq!(
                    std::mem::replace(&mut slots[index as usize], slot),
                    Slot::NULL
                );
            }
            _ => panic!("expected table or root address"),
        }
    }
    for (off, slots) in tables {
        let table = g.table(&slots);
        root.set_descriptor_table(l, param(off), table.gpuAddress());
        buffers.push(table);
    }

    root.bytes
}

/// The caller supplies a trusted original kernel whose documented contract
/// copies one color texel per XY invocation. No lookup by shader identity
/// occurs in the compiler. Use the actual recipe root and original bytecode.
fn captured_copy(reference: bool) {
    let hash = u128::from_str_radix(
        &std::env::var("PORT_NATIVE_DXIL_COPY").expect("original copy shader blob hash"),
        16,
    )
    .unwrap();
    let (bytes, rs) = original_compute(hash);
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(&bytes, Some(&rs), &opts)).unwrap();
    let [src, dst] = t.access.as_slice() else {
        panic!("expected one SRV and one UAV")
    };
    assert_eq!((src.class, dst.class), (Class::Srv, Class::Uav));
    assert!(src.texel_load && !src.sampled && !src.write && dst.write && !dst.read);
    assert_eq!(src.kind, dst.kind);
    let format = match src.kind {
        ResourceKind::Texture2d { component: 9 } => MTLPixelFormat::RGBA32Float,
        ResourceKind::Texture2d { component: 4 } => MTLPixelFormat::RGBA32Sint,
        ResourceKind::Texture2d { component: 5 } => MTLPixelFormat::RGBA32Uint,
        _ => panic!("expected an ordinary 32-bit color texture pair"),
    };
    let g = Gpu::new();
    for k in g.kernels(&bytes, &rs, reference) {
        let [x, y, z] = k.threads;
        assert_eq!(z, 1);
        let (w, h) = ((2 * x + 1) as usize, (3 * y + 1) as usize);
        let input = g.texture(format, w, h, MTLTextureUsage::ShaderRead);
        let output = g.texture(format, w, h, MTLTextureUsage::ShaderWrite);
        let data: Vec<u32> = (0..w * h * 4)
            .map(|i| ((i as f32 - 121.) / 16.).to_bits())
            .collect();
        let mut expected = vec![0xcdcdcdcd; data.len()];
        upload(&input, &data);
        upload(&output, &expected);
        for j in 0..h - 1 {
            let row = j * w * 4..(j * w + w - 1) * 4;
            expected[row.clone()].copy_from_slice(&data[row]);
        }
        let texture = |t: &Texture| Slot::texture(rid(t.gpuResourceID()), 0., 0);
        let mut buffers = vec![];
        let root = captured_root(
            &g,
            &rs,
            &[(src, texture(&input)), (dst, texture(&output))],
            &mut buffers,
        );
        g.dispatch(
            &k,
            &root,
            &buffers.iter().collect::<Vec<_>>(),
            &[&input, &output],
            [2, 3, 1],
        );
        assert_eq!(
            read_texture(&output),
            expected,
            "full destination and guard row/column"
        );
        assert_eq!(read_texture(&input), data, "unchanged source");
        eprintln!(
            "copy {hash:032x}, {} texels plus guards, reference={}",
            (w - 1) * (h - 1),
            k.reference
        );
    }
}

#[test]
#[ignore = "requires a trusted PORT_NATIVE_DXIL_COPY, its manifest and Metal 4"]
fn copy_from_manifest() {
    captured_copy(false);
}

#[test]
#[ignore = "requires a trusted PORT_NATIVE_DXIL_COPY, its manifest, Metal 4 and the reference converter"]
fn compare_copy_from_manifest() {
    captured_copy(true);
}

fn guarded(g: &Gpu, reference: bool) {
    let rs = guard_root();
    let l = rs.layout();
    let words = [0, 3, 6, 1, 0, 7, 2, 0];
    let src = g.buffer(&bytes(&words));
    for k in g.kernels(GUARD, &rs, reference) {
        for (read_count, write_count) in [(8, 16), (5, 13), (0, 16), (8, 0)] {
            // The compatibility producer was built with default unchecked
            // buffer options. Only submit in-view accesses on that path.
            if k.reference && (read_count, write_count) != (8, 16) {
                continue;
            }
            let out = g.buffer(&[0xcd; 18 * 4]);
            let slot = |b: &Buffer, n: usize| {
                if n == 0 {
                    Slot::NULL
                } else {
                    Slot::buffer(b.gpuAddress(), (n * 4) as u64)
                }
            };
            let table = g.table(&[slot(&src, read_count), slot(&out, write_count)]);
            let mut root = l.new_argument_buffer();
            root.set_descriptor_table(l, 0, table.gpuAddress());
            g.dispatch(&k, &root.bytes, &[&src, &out, &table], &[], [1, 1, 1]);
            let load = |i: usize| words[..read_count].get(i).copied().unwrap_or(0);
            let mut expected = [0xcdcdcdcd; 18];
            for lane in 0..8 {
                let key = load(lane);
                if 2 * lane < write_count {
                    expected[2 * lane] = u32::from(key != 0);
                }
                if key != 0 && lane % 2 != 0 && 2 * lane + 1 < write_count {
                    expected[2 * lane + 1] = load(key as usize).pow(2);
                }
            }
            assert_eq!(
                read(&out),
                expected,
                "view words {read_count}/{write_count}"
            );
        }
    }
}

fn paths(g: &Gpu, reference: bool) {
    fn oracle(lane: u32, mut x: u32) -> u32 {
        for i in 0..(lane & 7) {
            let mut j = 0;
            while j < (x & 7) {
                match (x >> 8) & 3 {
                    0 => x = x.wrapping_mul(13).wrapping_add(i),
                    1 => x ^= j * 0x8888 + 75,
                    2 => {
                        x = x.wrapping_mul(29).wrapping_sub(j);
                        j += 1;
                        continue;
                    }
                    _ => return x ^ 0x5afed029,
                }
                if x & 64 != 0 {
                    break;
                }
                j += 1;
            }
            if x & 16 != 0 {
                break;
            }
            x = (x << 3) ^ i;
        }
        x
    }
    let rs = guard_root();
    let l = rs.layout();
    let data: Vec<_> = (0..4096u32)
        .map(|i| i.wrapping_mul(0x9e3779b9) ^ (i >> 4))
        .collect();
    let src = g.buffer(&bytes(&data));
    let mut expected: Vec<_> = data
        .iter()
        .enumerate()
        .map(|(i, &x)| oracle(i as u32, x))
        .collect();
    expected.extend([0xcdcdcdcd; 4]);
    for k in g.kernels(PATHS, &rs, reference) {
        let dst = g.buffer(&vec![0xcd; expected.len() * 4]);
        let table = g.table(&[
            Slot::buffer(src.gpuAddress(), src.length() as u64),
            Slot::buffer(dst.gpuAddress(), dst.length() as u64),
        ]);
        let mut root = l.new_argument_buffer();
        root.set_descriptor_table(l, 0, table.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&src, &dst, &table], &[], [512, 1, 1]);
        assert_eq!(read(&dst), expected);
    }
}
