//! Compare the unchanged DXIL against Apple's explicit array translation.
//! Use a separate process for each producer. The reference binds only
//! well-typed array views and never calls the native projection code.
use super::*;
use d3d12_metal::metal::{binding, device, pipeline as metal};
use dxil_metal::{compat, compile_uncached, CompileOptions, CompileRequest, ShaderStage};
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSRange;
use objc2_metal::*;
use std::ptr::NonNull;

fn reference(q: &Queue) -> Vec<u8> {
    let dev = &device().unwrap().dev;
    let rs = RootSignature::new(RootSignatureDesc::from_blob(PS).unwrap()).unwrap();
    let opts = CompileOptions {
        compatibility_flags: compat::FORCE_TEXTURE_ARRAY,
        ..Default::default()
    };
    let stage = |s, bytes: &[u8]| {
        let shader =
            compile_uncached(&CompileRequest::new(bytes, Some(&rs), &opts).stage(s)).unwrap();
        assert_eq!(shader.producer, ShaderProducer::Msc);
        metal::shader_function_descriptor(&metal::library(&shader).unwrap(), &shader)
    };
    let pd = MTL4RenderPipelineDescriptor::new();
    pd.setVertexFunctionDescriptor(Some(&stage(ShaderStage::Vertex, VS)));
    pd.setFragmentFunctionDescriptor(Some(&stage(ShaderStage::Fragment, PS)));
    for i in 0..2 {
        unsafe { pd.colorAttachments().objectAtIndexedSubscript(i) }
            .setPixelFormat(MTLPixelFormat::RGBA32Float);
    }
    let compiler = dev
        .newCompilerWithDescriptor_error(&MTL4CompilerDescriptor::new())
        .unwrap();
    let p = compiler
        .newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(&pd, None)
        .unwrap();
    let queue = dev.newMTL4CommandQueue().unwrap();
    let mut bytes = vec![];
    for (format, first, whole, filter) in cases() {
        let sampler = views::sampler_state(&filter.desc()).unwrap();
        let src = array(q, format, whole);
        let base = src.texture().unwrap();
        let levels = NSRange::new(usize::from(!whole), 2);
        let view = |start, swizzle| unsafe {
            base.newTextureViewWithPixelFormat_textureType_levels_slices_swizzle(
                base.pixelFormat(),
                MTLTextureType::Type2DArray,
                levels,
                NSRange::new(start, 2),
                swizzle,
            )
            .unwrap()
        };
        use MTLTextureSwizzle as S;
        let line = view(
            first as usize,
            MTLTextureSwizzleChannels {
                red: S::Red,
                green: S::Green,
                blue: S::Blue,
                alpha: S::Alpha,
            },
        );
        let neighbor = view(
            usize::from(!whole),
            MTLTextureSwizzleChannels {
                red: S::Blue,
                green: S::Red,
                blue: S::Green,
                alpha: S::Alpha,
            },
        );

        // Build the converter's 24-byte argument entries directly from
        // actual Metal IDs. The ordinary table aliases the line entry.
        let resources = buffer(&[0; 6 * 6]);
        let samplers = buffer(&[0; 4 * 6]);
        unsafe {
            let dst = resources.cpu_ptr().unwrap();
            dst.add(2 * 24 + 8)
                .cast::<MTLResourceID>()
                .write_unaligned(line.gpuResourceID());
            dst.add(5 * 24 + 8)
                .cast::<MTLResourceID>()
                .write_unaligned(neighbor.gpuResourceID());
            samplers
                .cpu_ptr()
                .unwrap()
                .add(3 * 24)
                .cast::<MTLResourceID>()
                .write_unaligned(sampler.gpuResourceID());
        }
        let va = resources.gpu_va + 48;
        let width = if whole { 128f32 } else { 16. };
        let roots = [1., 2.].map(|step| {
            buffer(&[
                (2 << 16) | 5,
                3 << 16,
                (step / width).to_bits(),
                (4. / width).to_bits(),
                va as u32,
                (va >> 32) as u32,
            ])
        });
        let args = buffer(&[3, 1, 0, 0, 0, 0, 0, 0]);
        let td = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA32Float,
                4,
                2,
                false,
            )
        };
        td.setStorageMode(MTLStorageMode::Shared);
        td.setUsage(MTLTextureUsage::RenderTarget);
        let targets = [(); 2].map(|_| dev.newTextureWithDescriptor(&td).unwrap());
        let pass = MTL4RenderPassDescriptor::new();
        let resident = dev
            .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
            .unwrap();
        for b in [&resources, &samplers, &roots[0], &roots[1], &args] {
            resident.addAllocation(ProtocolObject::from_ref(b.buffer().unwrap()));
        }
        for t in [base, &line, &neighbor] {
            resident.addAllocation(ProtocolObject::from_ref(t));
        }
        for (i, t) in targets.iter().enumerate() {
            resident.addAllocation(ProtocolObject::from_ref(&**t));
            let a = unsafe { pass.colorAttachments().objectAtIndexedSubscript(i) };
            a.setTexture(Some(t));
            a.setLoadAction(MTLLoadAction::Clear);
            a.setStoreAction(MTLStoreAction::Store);
        }
        resident.commit();
        let table = binding::new_argument_table("typed array reference").unwrap();
        let alloc = dev.newCommandAllocator().unwrap();
        let cb = dev.newCommandBuffer().unwrap();
        cb.beginCommandBufferWithAllocator(&alloc);
        cb.useResidencySet(&resident);
        let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
        enc.setRenderPipelineState(&p);
        enc.setArgumentTable_atStages(&table, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
        enc.setViewport(MTLViewport {
            originX: 0.,
            originY: 0.,
            width: 4.,
            height: 2.,
            znear: 0.,
            zfar: 1.,
        });
        for (y, root) in roots.iter().enumerate() {
            enc.setScissorRect(MTLScissorRect {
                x: 0,
                y,
                width: 4,
                height: 1,
            });
            unsafe {
                table.setAddress_atIndex(resources.gpu_va, 0);
                table.setAddress_atIndex(samplers.gpu_va, 1);
                table.setAddress_atIndex(root.gpu_va, 2);
                table.setAddress_atIndex(args.gpu_va, 4);
                table.setAddress_atIndex(args.gpu_va + 16, 5);
                enc.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                    MTLPrimitiveType::Triangle,
                    0,
                    3,
                    1,
                    0,
                );
            }
        }
        enc.endEncoding();
        cb.endCommandBuffer();
        let done = dev.newSharedEvent().unwrap();
        let mut one = NonNull::from(&*cb);
        unsafe { queue.commit_count(NonNull::from(&mut one), 1) };
        queue.signalEvent_value(ProtocolObject::from_ref(&*done), 1);
        assert!(done.waitUntilSignaledValue_timeoutMS(1, 10_000));
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: 4,
                height: 2,
                depth: 1,
            },
        };
        for t in targets {
            let mut dst = [0u8; 128];
            unsafe {
                t.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::new(dst.as_mut_ptr().cast()).unwrap(),
                    64,
                    region,
                    0,
                )
            };
            bytes.extend(dst);
        }
    }
    bytes
}

#[test]
#[ignore = "requires Metal 4, offline Metal tools and Metal Shader Converter"]
fn typed_array() {
    const CHILD: &str = "PORT_TEST_LINE_CONVERTER";
    if let Some(root) = env::var_os(CHILD) {
        let q = Queue::new(ListType::Direct, "line comparison").unwrap();
        let (producer, bytes) = if dxil_metal::CompilerPolicy::from_env().unwrap() == dxil_metal::CompilerPolicy::Native {
            let pixels = colors(&q, &pipeline(PS));
            converters::assert_no_converters();
            ("native", pixels)
        } else {
            ("array", reference(&q))
        };
        fs::write(std::path::Path::new(&root).join(producer), bytes).unwrap();
        return;
    }
    let root = private_root();
    for producer in ["native", "array"] {
        let mut cmd = test_child("texture1d::heap::reference::typed_array");
        cmd.env(CHILD, &root)
            .env("PORT_SHADER_BACKEND", "inprocess")
            .env("PORT_SHADER_CACHE", root.join("shaders"))
            .env("PORT_PSO_CACHE", root.join("psos"));
        if producer == "native" {
            cmd.env("PORT_SHADER_COMPILER", "native")
                .env("METAL_IRCONVERTER_DYLIB", root.join("absent.dylib"));
        } else {
            cmd.env("PORT_SHADER_COMPILER", "msc");
        }
        assert!(
            cmd.status().unwrap().success(),
            "{producer} failed in {root:?}"
        );
    }
    let native = fs::read(root.join("native")).unwrap();
    let reference = fs::read(root.join("array")).unwrap();
    assert_eq!(native.len(), cases().count() * 2 * 128);
    assert_eq!(native.len(), reference.len());
    let mut exact = 0;
    for (i, (a, b)) in native
        .chunks_exact(4)
        .zip(reference.chunks_exact(4))
        .enumerate()
    {
        exact += usize::from(a == b);
        let a = f32::from_le_bytes(a.try_into().unwrap());
        let b = f32::from_le_bytes(b.try_into().unwrap());
        assert!(
            (a - b).abs() < 1. / 4095.,
            "component {i}: native {a} vs array {b}"
        );
    }
    eprintln!(
        "typed array agreement, {exact}/{} components bit-identical",
        native.len() / 4
    );
    fs::remove_dir_all(root).unwrap();
}
