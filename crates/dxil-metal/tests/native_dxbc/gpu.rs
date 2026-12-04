//! Serial Metal 4 execution. No disk cache or game installation. Only the
//! explicitly selected differential test opens either reference converter.
#[path = "arithmetic.rs"]
mod arithmetic;
#[path = "capture.rs"]
mod capture;
#[path = "views.rs"]
mod views;

use super::*;
use dxil_metal::runtime::{self, BufferView, DescriptorTableEntry as Entry};
use objc2::{rc::Retained, runtime::ProtocolObject as Obj};
use objc2_foundation::{NSString, NSURL};
use objc2_metal::*;
use std::{ffi::c_void, ptr::NonNull};

type Buffer = Retained<Obj<dyn MTLBuffer>>;
type Texture = Retained<Obj<dyn MTLTexture>>;
type Allocation = Obj<dyn MTLAllocation>;
type Function = Retained<MTL4FunctionDescriptor>;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Scene {
    Guest,
    GuestSample,
    Cube(usize),
    Array(usize),
    Static,
    Textured,
    Coarse,
    Ids,
}

struct Gpu {
    dev: Retained<Obj<dyn MTLDevice>>,
    compiler: Retained<Obj<dyn MTL4Compiler>>,
}

pub(super) fn check_source(t: &native_dxbc::Translation) {
    if let Some(g) = Gpu::new() {
        g.native(t);
    }
}

fn id(v: MTLResourceID) -> u64 {
    // Metal defines MTLResourceID as an opaque 64-bit payload.
    unsafe { std::mem::transmute::<MTLResourceID, u64>(v) }
}
fn size(w: usize, h: usize) -> MTLSize {
    MTLSize { width: w, height: h, depth: 1 }
}
fn region(w: usize, h: usize) -> MTLRegion {
    MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: size(w, h) }
}
fn rgba(v: &[[f32; 4]]) -> Vec<u8> {
    v.iter().flatten().flat_map(|x| x.to_le_bytes()).collect()
}

fn layer_color(i: usize) -> [f32; 4] {
    [i as f32 + 1., 7., 3., 1.]
}

impl Gpu {
    fn new() -> Option<Self> {
        let Some(dev) = MTLCreateSystemDefaultDevice() else {
            eprintln!("SKIP native DXBC execution (no Metal device)");
            return None;
        };
        eprintln!("native DXBC Metal 4 on {}", dev.name());
        let compiler = dev.newCompilerWithDescriptor_error(&MTL4CompilerDescriptor::new()).unwrap();
        Some(Self { dev, compiler })
    }

    fn native(&self, t: &native_dxbc::Translation) -> Function {
        self.source(&t.msl, &t.reflection.function_name)
    }

    fn source(&self, source: &str, entry: &str) -> Function {
        let opts = MTLCompileOptions::new();
        opts.setLanguageVersion(MTLLanguageVersion(4 << 16));
        opts.setMathMode(MTLMathMode::Safe);
        opts.setMathFloatingPointFunctions(MTLMathFloatingPointFunctions::Precise);
        let desc = MTL4LibraryDescriptor::new();
        desc.setSource(Some(&NSString::from_str(source)));
        desc.setOptions(Some(&opts));
        let lib = self.compiler.newLibraryWithDescriptor_error(&desc).expect("native MSL");
        let name = NSString::from_str(entry);
        lib.newFunctionWithName(&name).expect("reflected Metal entry");
        let f = MTL4LibraryFunctionDescriptor::new();
        f.setLibrary(Some(&lib));
        f.setName(Some(&name));
        Retained::into_super(f)
    }

    fn reference(&self, bytes: &[u8], rs: &RootSignature) -> Function {
        let sh = compile_uncached(&CompileRequest::new(bytes, Some(rs), &CompileOptions::default()))
            .expect("DXILConv + MSC reference");
        assert_eq!(sh.producer, ShaderProducer::Msc, "the reference must be independent");
        let file = std::env::temp_dir().join(format!("port-dxbc-ref-{}-{:032x}.metallib", std::process::id(), sh.key));
        std::fs::write(&file, &sh.metallib).unwrap();
        let url = NSURL::fileURLWithPath(&NSString::from_str(file.to_str().unwrap()));
        let lib = self.dev.newLibraryWithURL_error(&url).unwrap();
        std::fs::remove_file(file).unwrap();
        let f = MTL4LibraryFunctionDescriptor::new();
        f.setLibrary(Some(&lib));
        f.setName(Some(&NSString::from_str(&sh.function_name)));
        if !sh.reflection.needs_function_constants && sh.reflection.function_constants.is_empty() {
            return Retained::into_super(f);
        }
        let values = MTLFunctionConstantValues::new();
        let all = u64::MAX;
        let zero = [0u64; 8];
        for fc in &sh.reflection.function_constants {
            let (ptr, ty) =
                if matches!(fc.name.as_str(), air_tbuf::TBUF_READ_MASK_FC_NAME | air_tbuf::TBUF_WRITE_MASK_FC_NAME) {
                    (NonNull::from(&all).cast(), MTLDataType::ULong)
                } else {
                    (NonNull::from(&zero).cast(), MTLDataType(fc.ty as usize))
                };
            unsafe {
                values.setConstantValue_type_withName(ptr, ty, &NSString::from_str(&fc.name));
            }
        }
        let spec = MTL4SpecializedFunctionDescriptor::new();
        spec.setFunctionDescriptor(Some(&f));
        spec.setConstantValues(Some(&values));
        Retained::into_super(spec)
    }

    fn buffer(&self, data: &[u8]) -> Buffer {
        let b = self.dev.newBufferWithLength_options(data.len(), MTLResourceOptions::StorageModeShared).unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), b.contents().as_ptr().cast(), data.len());
        }
        b
    }
    fn table(&self, entries: &[Entry]) -> Buffer {
        self.buffer(&entries.iter().flat_map(Entry::to_bytes).collect::<Vec<_>>())
    }
    fn texture(&self, w: usize, h: usize, usage: MTLTextureUsage) -> Texture {
        let d = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA32Float,
                w,
                h,
                false,
            )
        };
        d.setUsage(usage);
        d.setStorageMode(MTLStorageMode::Shared);
        self.dev.newTextureWithDescriptor(&d).unwrap()
    }

    fn layered_texture(&self, cube: bool) -> Texture {
        let d = MTLTextureDescriptor::new();
        d.setTextureType(if cube { MTLTextureType::TypeCube } else { MTLTextureType::Type2DArray });
        d.setPixelFormat(MTLPixelFormat::RGBA32Float);
        d.setStorageMode(MTLStorageMode::Shared);
        d.setUsage(MTLTextureUsage::ShaderRead);
        unsafe {
            d.setWidth(2);
            d.setHeight(2);
            d.setArrayLength(if cube { 1 } else { 3 });
        }
        let t = self.dev.newTextureWithDescriptor(&d).unwrap();
        for i in 0..if cube { 6 } else { 3 } {
            let data = rgba(&[layer_color(i); 4]);
            unsafe {
                t.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                    region(2, 2),
                    0,
                    i,
                    NonNull::new(data.as_ptr() as *mut c_void).unwrap(),
                    32,
                    64,
                );
            }
        }
        t
    }

    fn submit(
        &self,
        root: &Buffer,
        resident: &[&Allocation],
        encode: impl FnOnce(&Obj<dyn MTL4CommandBuffer>, &Obj<dyn MTL4ArgumentTable>),
    ) {
        let res = self.dev.newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new()).unwrap();
        res.addAllocation(Obj::from_ref(&**root));
        for a in resident {
            res.addAllocation(a);
        }
        res.commit();
        let queue = self.dev.newMTL4CommandQueue().unwrap();
        let alloc = self.dev.newCommandAllocator().unwrap();
        let cb = self.dev.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&alloc);
        cb.useResidencySet(&res);
        let d = MTL4ArgumentTableDescriptor::new();
        d.setMaxBufferBindCount(7);
        d.setInitializeBindings(true);
        d.setSupportAttributeStrides(true);
        let args = self.dev.newArgumentTableWithDescriptor_error(&d).unwrap();
        unsafe {
            args.setAddress_atIndex(root.gpuAddress(), runtime::ARGUMENT_BUFFER_BIND_POINT as usize);
        }
        encode(&cb, &args);
        cb.endCommandBuffer();
        let done = self.dev.newSharedEvent().unwrap();
        let mut command = NonNull::from(&*cb);
        unsafe {
            queue.commit_count(NonNull::from(&mut command), 1);
        }
        queue.signalEvent_value(Obj::from_ref(&*done), 1);
        assert!(done.waitUntilSignaledValue_timeoutMS(1, 30000), "Metal 4 timeout");
    }

    fn compute_pso(&self, f: &Function) -> Retained<Obj<dyn MTLComputePipelineState>> {
        let d = MTL4ComputePipelineDescriptor::new();
        d.setComputeFunctionDescriptor(Some(f));
        self.compiler.newComputePipelineStateWithDescriptor_compilerTaskOptions_error(&d, None).unwrap()
    }
    fn dispatch(&self, f: &Function, threads: MTLSize, root: &Buffer, resident: &[&Allocation]) {
        let pso = self.compute_pso(f);
        self.submit(root, resident, |cb, args| {
            let enc = cb.computeCommandEncoder().unwrap();
            enc.setComputePipelineState(&pso);
            enc.setArgumentTable(Some(args));
            enc.dispatchThreadgroups_threadsPerThreadgroup(size(1, 1), threads);
            enc.endEncoding();
        });
    }

    fn guest_compute(&self, reference: bool, software: bool, first: usize) -> Vec<u8> {
        let rs = compute_root();
        let bytes = guest_cs();
        let t = run(&bytes, Some(&rs)).unwrap();
        let f = if reference { self.reference(&bytes, &rs) } else { self.native(&t) };
        let color = [0.25, 0.5, 0.75, 1.0];
        let constants = self.buffer(&rgba(&[color]));
        // Include a leading guard element so dropping the descriptor's
        // element offset would corrupt the sentinel. Dispatch 64 lanes.
        let width = 64 + first;
        let output = self.buffer(&vec![0xcd; (width + 1) * 16]);
        let d = MTLTextureDescriptor::new();
        d.setTextureType(MTLTextureType::TypeTextureBuffer);
        d.setPixelFormat(MTLPixelFormat::RGBA32Float);
        unsafe {
            d.setWidth(width);
        }
        d.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
        d.setStorageMode(MTLStorageMode::Shared);
        let view = output.newTextureWithDescriptor_offset_bytesPerRow(&d, 0, width * 16).unwrap();
        let mut entries = [Entry::NULL; 150];
        entries[0] = Entry::buffer(constants.gpuAddress(), 16);
        entries[142] = if software {
            Entry::buffer(
                output.gpuAddress() + 16 * first as u64,
                runtime::buffer_metadata_sw(
                    64 * 16,
                    runtime::SwTypedFormat::R32G32B32A32Float,
                    runtime::DEFAULT_SWIZZLE,
                ),
            )
        } else {
            Entry::buffer_view(&BufferView {
                gpu_va: output.gpuAddress(),
                size: (width * 16) as u64,
                texture_buffer_view_id: id(view.gpuResourceID()),
                texture_view_offset_in_elements: first as u32,
                typed_buffer: true,
            })
        };
        let table = self.table(&entries);
        let mut root = rs.layout().new_argument_buffer();
        root.set_descriptor_table(rs.layout(), 0, table.gpuAddress());
        let root = self.buffer(&root.bytes);
        self.dispatch(
            &f,
            size(64, 1),
            &root,
            &[Obj::from_ref(&*table), Obj::from_ref(&*constants), Obj::from_ref(&*output), Obj::from_ref(&*view)],
        );
        let got =
            unsafe { std::slice::from_raw_parts(output.contents().as_ptr().cast::<u8>(), (width + 1) * 16) }.to_vec();
        let data = rgba(&[color]);
        let guard = [0xcd; 16];
        let written =
            got.chunks_exact(16).enumerate().filter_map(|(i, x)| (x == data).then_some(i)).collect::<Vec<_>>();
        for (i, x) in got.chunks_exact(16).enumerate() {
            assert_eq!(
                x,
                if (first..width).contains(&i) { data.as_slice() } else { &guard },
                "element {i}, reference={reference} software={software} first={first}, color written to {written:?}"
            );
        }
        got
    }

    fn render(&self, reference: bool, scene: Scene) -> Vec<[f32; 4]> {
        let rs = if scene == Scene::Static {
            let mut srv = range(Class::Srv, 1);
            srv.offset_in_descriptors_from_table_start = 3;
            let mut d = desc(vec![
                RootParameter {
                    visibility: 5,
                    kind: RootParameterKind::Constants { shader_register: 0, register_space: 0, num_32bit_values: 3 },
                },
                table(5, vec![srv]),
            ]);
            let state = StaticSampler {
                filter: 0,
                address_u: 3,
                address_v: 3,
                address_w: 3,
                visibility: 5,
                ..Default::default()
            };
            d.static_samplers = vec![StaticSampler { shader_register: 3, ..state }, state];
            RootSignature::new_deferred(d)
        } else {
            graphics_root()
        };
        let (v, p) = match scene {
            Scene::Guest => (guest_vs(), guest_ps()),
            Scene::GuestSample | Scene::Static => (guest_vs(), guest_sample_ps()),
            Scene::Cube(_) => (guest_vs(), sample_ps(6)),
            Scene::Array(_) => (guest_vs(), sample_ps(8)),
            Scene::Textured => textured(),
            Scene::Ids => system_ids(),
            Scene::Coarse => coarse(),
        };
        let vs = run(&v, Some(&rs)).unwrap();
        let ps = run(&p, Some(&rs)).unwrap();
        validate_pair(&vs, &ps).unwrap();
        let vertex = if reference { self.reference(&v, &rs) } else { self.native(&vs) };
        let fragment = if reference { self.reference(&p, &rs) } else { self.native(&ps) };
        let d = MTL4RenderPipelineDescriptor::new();
        d.setVertexFunctionDescriptor(Some(&vertex));
        d.setFragmentFunctionDescriptor(Some(&fragment));
        let attachment = unsafe { d.colorAttachments().objectAtIndexedSubscript(0) };
        attachment.setPixelFormat(MTLPixelFormat::RGBA32Float);
        let vd = MTLVertexDescriptor::new();
        let StageInfo::Vertex { inputs, .. } = &vs.reflection.info else { panic!() };
        for attr in inputs {
            let pos = attr.name == "POSITION0";
            let a = unsafe { vd.attributes().objectAtIndexedSubscript(11 + attr.attribute_index as usize) };
            a.setFormat(if pos { MTLVertexFormat::Float4 } else { MTLVertexFormat::Float2 });
            unsafe {
                a.setOffset(if pos { 0 } else { 16 });
                a.setBufferIndex(6);
            }
        }
        let layout = unsafe { vd.layouts().objectAtIndexedSubscript(6) };
        unsafe {
            layout.setStride(usize::MAX);
        }
        d.setVertexDescriptor(Some(&vd));
        let pso = self.compiler.newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(&d, None).unwrap();
        let vertices: [f32; 18] = [-1., 1., 0., 1., 0., 0., 3., 1., 0., 1., 2., 0., -1., -3., 0., 1., 0., 2.];
        let (base_vertex, base_instance) = if scene == Scene::Ids { (4, 7) } else { (0, 0) };
        let mut data = vec![0u8; base_vertex * 24];
        data.extend(vertices.into_iter().flat_map(f32::to_le_bytes));
        let vb = self.buffer(&data);
        let target = self.texture(8, 8, MTLTextureUsage::RenderTarget);
        let texels = [[1.0, 0., 0., 1.], [0., 1., 0., 1.], [0., 0., 1., 1.], [1., 1., 1., 1.]];
        let tex = match scene {
            Scene::Cube(_) => self.layered_texture(true),
            Scene::Array(_) => self.layered_texture(false),
            _ => {
                let t = self.texture(2, 2, MTLTextureUsage::ShaderRead);
                let data = rgba(&texels);
                unsafe {
                    t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                        region(2, 2),
                        0,
                        NonNull::new(data.as_ptr() as *mut c_void).unwrap(),
                        32,
                    );
                }
                t
            }
        };
        let sd = MTLSamplerDescriptor::new();
        sd.setSupportArgumentBuffers(true);
        let sampler = self.dev.newSamplerStateWithDescriptor(&sd).unwrap();
        let entry = Entry::sampler(id(sampler.gpuResourceID()), 0.0);
        let samplers = if scene == Scene::Static { self.table(&[Entry::NULL, entry]) } else { self.table(&[entry]) };
        let color = match scene {
            Scene::Cube(i) => {
                let mut dir = [0.; 4];
                dir[i / 2] = if i % 2 == 0 { 1. } else { -1. };
                dir
            }
            Scene::Array(i) => [0.5, 0.5, i as f32, 1.],
            _ => [0.25, 0.75, 0.5, 1.0],
        };
        let constants = self.buffer(&rgba(&[color]));
        let mut entries = [Entry::NULL; 150];
        entries[0] = Entry::buffer(constants.gpuAddress(), 16);
        entries[if scene == Scene::Static { 3 } else { 14 }] = Entry::texture(id(tex.gpuResourceID()), 0., 0);
        let resources = self.table(&entries);
        let mut root = rs.layout().new_argument_buffer();
        if scene == Scene::Static {
            root.set_constants(rs.layout(), 0, 0, &color.map(f32::to_bits)[..3]);
            root.set_descriptor_table(rs.layout(), 1, resources.gpuAddress());
            root.set_static_sampler_table(rs.layout(), samplers.gpuAddress());
        } else {
            root.set_descriptor_table(rs.layout(), 2, resources.gpuAddress());
            root.set_descriptor_table(rs.layout(), 3, samplers.gpuAddress());
        }
        let root = self.buffer(&root.bytes);
        let pass = MTL4RenderPassDescriptor::new();
        let ca = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        ca.setTexture(Some(&target));
        ca.setLoadAction(MTLLoadAction::Clear);
        ca.setStoreAction(MTLStoreAction::Store);
        self.submit(
            &root,
            &[
                Obj::from_ref(&*target),
                Obj::from_ref(&*vb),
                Obj::from_ref(&*tex),
                Obj::from_ref(&*samplers),
                Obj::from_ref(&*constants),
                Obj::from_ref(&*resources),
            ],
            |cb, args| {
                unsafe {
                    args.setAddress_attributeStride_atIndex(vb.gpuAddress(), 24, 6);
                }
                let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
                enc.setRenderPipelineState(&pso);
                enc.setArgumentTable_atStages(args, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
                enc.setViewport(MTLViewport { originX: 0., originY: 0., width: 8., height: 8., znear: 0., zfar: 1. });
                unsafe {
                    enc.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                        MTLPrimitiveType::Triangle,
                        base_vertex,
                        3,
                        1,
                        base_instance,
                    );
                }
                enc.endEncoding();
            },
        );
        let mut got = vec![[0.0f32; 4]; 64];
        unsafe {
            target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(got.as_mut_ptr().cast()).unwrap(),
                128,
                region(8, 8),
                0,
            );
        }
        for (i, pixel) in got.iter().enumerate() {
            let texel = texels[(i / 32) * 2 + (i % 8) / 4];
            let want = match scene {
                Scene::Guest => color,
                Scene::GuestSample | Scene::Static => texels[2],
                Scene::Cube(i) | Scene::Array(i) => layer_color(i),
                Scene::Textured => std::array::from_fn(|j| texel[j] * color[j]),
                Scene::Ids => [0., 0., 1., 1.],
                Scene::Coarse => [1., 0., 0., 1.],
            };
            assert_eq!(pixel, &want, "pixel {i}, reference={reference} scene={scene:?}");
        }
        got
    }
}

fn layered_scenes() -> impl Iterator<Item = Scene> {
    (0..6).map(Scene::Cube).chain((0..3).map(Scene::Array))
}

#[test]
fn native_guest_and_textured_readback() {
    let Some(g) = Gpu::new() else { return };
    g.gather_readback(false, [63, 65]);
    for direct in [false, true] {
        g.group_readback(false, direct);
    }
    for software in [false, true] {
        for first in [0, 1] {
            g.guest_compute(false, software, first);
        }
    }
    for scene in [Scene::Guest, Scene::GuestSample, Scene::Coarse, Scene::Textured, Scene::Ids, Scene::Static] {
        g.render(false, scene);
    }
    for scene in layered_scenes() {
        g.render(false, scene);
    }
}

#[test]
#[ignore = "requires physical Metal 4, DXILConv and Metal Shader Converter"]
fn differential_guest_and_textured_readback() {
    let g = Gpu::new().expect("Metal device");
    assert_eq!(g.gather_readback(false, [u32::MAX, 1]), g.gather_readback(true, [u32::MAX, 1]));
    for direct in [false, true] {
        assert_eq!(g.group_readback(false, direct), g.group_readback(true, direct));
    }
    for software in [false, true] {
        assert_eq!(g.guest_compute(false, software, 0), g.guest_compute(true, software, 0));
    }
    for scene in [Scene::Guest, Scene::GuestSample, Scene::Coarse, Scene::Textured] {
        assert_eq!(g.render(false, scene), g.render(true, scene));
    }
    for scene in layered_scenes() {
        assert_eq!(g.render(false, scene), g.render(true, scene));
    }
    if std::env::var_os("PORT_DXBC_COMPARE_SHIFTED").is_some() {
        for software in [true, false] {
            assert_eq!(g.guest_compute(false, software, 1), g.guest_compute(true, software, 1));
        }
    }
}

impl Gpu {
    fn group_readback(&self, reference: bool, direct: bool) -> Vec<u32> {
        let bytes = grouped();
        let rs = if direct {
            let mut params = vec![RootParameter {
                visibility: 0,
                kind: RootParameterKind::Constants { shader_register: 0, register_space: 0, num_32bit_values: 32 },
            }];
            for kind in [RootDescriptorKind::Srv, RootDescriptorKind::Uav] {
                params.push(RootParameter {
                    visibility: 0,
                    kind: RootParameterKind::Descriptor(
                        kind,
                        RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
                    ),
                });
            }
            RootSignature::new_deferred(desc(params))
        } else {
            compute_root()
        };
        let t = run(&bytes, Some(&rs)).unwrap();
        let f = if reference { self.reference(&bytes, &rs) } else { self.native(&t) };
        let constants: Vec<u32> = (0..8).flat_map(|i| [999, 3 * i, 999, 999]).collect();
        let cb = self.buffer(&words(&constants));
        let src = self.buffer(&words(&(0..8).flat_map(|i| [999, 5 * i + 2]).collect::<Vec<_>>()));
        let out = self.buffer(&[0xcd; 144]);
        let mut items = [Entry::NULL; 150];
        items[0] = Entry::buffer(cb.gpuAddress(), 128);
        items[14] = Entry::buffer(src.gpuAddress(), 64);
        items[142] = Entry::buffer(out.gpuAddress(), 128);
        let table = self.table(&items);
        let mut root = rs.layout().new_argument_buffer();
        if direct {
            root.set_constants(rs.layout(), 0, 0, &constants);
            root.set_root_descriptor(rs.layout(), 1, src.gpuAddress());
            root.set_root_descriptor(rs.layout(), 2, out.gpuAddress());
        } else {
            root.set_descriptor_table(rs.layout(), 0, table.gpuAddress());
        }
        let root = self.buffer(&root.bytes);
        self.dispatch(
            &f,
            size(8, 1),
            &root,
            &[Obj::from_ref(&*table), Obj::from_ref(&*cb), Obj::from_ref(&*src), Obj::from_ref(&*out)],
        );
        let got = read_words(&out);
        let lane = |i: u32| 8 * i + 2;
        for i in 0..8usize {
            let sum = ((i as u32 & 1)..8).step_by(2).map(lane).sum::<u32>();
            let v = lane((7 - i) as u32);
            let z = match i & 3 {
                0 => v + 17,
                1 => v << 2,
                _ => v ^ 0xabcd,
            };
            assert_eq!(
                &got[4 * i..4 * i + 4],
                &[lane(i as u32), sum, z, (v >> 1) & 15],
                "thread {i}, reference={reference} direct={direct}"
            );
        }
        assert_eq!(&got[32..], &[0xcdcdcdcd; 4]);
        got
    }
}

fn read_words(b: &Buffer) -> Vec<u32> {
    assert_eq!(b.length() % 4, 0);
    // StorageModeShared, called only after waiting on the submission event.
    unsafe { std::slice::from_raw_parts(b.contents().as_ptr().cast::<u32>(), b.length() / 4) }.to_vec()
}

// Exercise the VS and GS register bodies in a single library. A kernel
// captures emit/cut events directly, independently of mesh rasterization.
#[test]
fn linked_register_body_events() {
    use native_dxbc::registers::decode;
    let Some(g) = Gpu::new() else { return };
    let rs = geometry_root();
    let opts = CompileOptions::default();
    let vs = decode(&CompileRequest::new(&guest_vs(), Some(&rs), &opts))
        .unwrap()
        .emit("v0=uint4(x,10u,20u,30u);", "return o0;", "", "")
        .unwrap();
    let gs = decode(&CompileRequest::new(&geometry(0, 0), Some(&rs), &opts))
        .unwrap()
        .emit(
            "for(uint i=0;i<3;++i) v0[i]=vs::run(i);",
            "return;",
            "sink[n++]=uint4(o0.xyz,o1.x);",
            "sink[n++]=uint4(123u);",
        )
        .unwrap();
    let source = format!(
        r#"#include <metal_stdlib>
using namespace metal;
namespace vs {{
{}
uint4 run(uint x) {{ {} }}
}}
namespace gs {{
{}
constant uint params[]={{77u}};
void run(device uint4 *sink) {{
    constant uint *root=params;
    uint n=0;
    {}
}}
}}
kernel void events(device uint4 *sink [[buffer(2)]]) {{ gs::run(sink); }}
"#,
        vs.prelude, vs.body, gs.prelude, gs.body
    );
    let f = g.source(&source, "events");
    let sink = g.buffer(&[0xcd; 80]);
    g.dispatch(&f, size(1, 1), &sink, &[]);
    assert_eq!(
        read_words(&sink),
        [
            2, 10, 20, 77, 1, 10, 20, 77, 0, 10, 20, 77, 123, 123, 123, 123, 0xcdcdcdcd, 0xcdcdcdcd, 0xcdcdcdcd,
            0xcdcdcdcd
        ]
    );
}

impl Gpu {
    fn gather_readback(&self, reference: bool, offsets: [u32; 2]) -> Vec<u32> {
        let rs = compute_root();
        let bytes = gather(offsets[0], offsets[1], &[]);
        let t = run(&bytes, Some(&rs)).unwrap();
        let f = if reference { self.reference(&bytes, &rs) } else { self.native(&t) };
        let tex = self.texture(4, 4, MTLTextureUsage::ShaderRead);
        let data = rgba(&(0..16).map(|i| [999., i as f32, 999., 999.]).collect::<Vec<_>>());
        unsafe {
            tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(4, 4),
                0,
                NonNull::new(data.as_ptr() as *mut c_void).unwrap(),
                64,
            );
        }
        let sd = MTLSamplerDescriptor::new();
        sd.setSupportArgumentBuffers(true);
        let sampler = self.dev.newSamplerStateWithDescriptor(&sd).unwrap();
        let samplers = self.table(&[Entry::sampler(id(sampler.gpuResourceID()), 0.0)]);
        let out = self.buffer(&[0xcd; 48]);
        let mut entries = [Entry::NULL; 150];
        entries[14] = Entry::texture(id(tex.gpuResourceID()), 0., 0);
        entries[142] = Entry::buffer(out.gpuAddress(), 32);
        let table = self.table(&entries);
        let mut root = rs.layout().new_argument_buffer();
        root.set_descriptor_table(rs.layout(), 0, table.gpuAddress());
        root.set_descriptor_table(rs.layout(), 1, samplers.gpuAddress());
        let root = self.buffer(&root.bytes);
        self.dispatch(
            &f,
            size(2, 1),
            &root,
            &[Obj::from_ref(&*table), Obj::from_ref(&*samplers), Obj::from_ref(&*tex), Obj::from_ref(&*out)],
        );
        let got = read_words(&out);
        // Lower left, lower right, upper right, upper left.
        assert_eq!(
            got[..8].iter().copied().map(f32::from_bits).collect::<Vec<_>>(),
            [8., 9., 5., 4., 10., 11., 7., 6.],
            "reference={reference}, offsets={offsets:?}"
        );
        assert_eq!(got[8..], [0xcdcdcdcd; 4]);
        got
    }
}
