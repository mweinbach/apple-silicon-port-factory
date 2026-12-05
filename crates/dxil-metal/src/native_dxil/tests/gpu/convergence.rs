//! Compare the original DXIL through the reference converter and both
//! native modes against independently calculated output, including holes.
use super::super::convergence::{
    check_sites, pixel_root, GRADIENTS, PUBLISHED, RENDEZVOUS, TRIANGLES,
};
use super::super::waves::wave_root;
use super::*;

mod capture;
mod collectives;
mod gradients;

const GUARD: u32 = 0xcdcd_cdcd;

fn compute(g: &Gpu, dxil: &[u8], values: &[u32], expected: &[u32], reference: bool) {
    let rs = wave_root();
    let layout = rs.layout();
    let input: Vec<_> = values
        .iter()
        .flat_map(|&x| [x, GUARD, GUARD, GUARD])
        .collect();
    let src = g.buffer(&bytes(&input));
    for k in g.kernels(dxil, &rs, reference) {
        ComputeWaveRequirement::from_dxil(dxil)
            .unwrap()
            .check(k.pso.threadExecutionWidth())
            .unwrap();
        let dst = g.buffer(&bytes(&vec![GUARD; expected.len() + 4]));
        let mut root = layout.new_argument_buffer();
        root.set_root_descriptor(layout, 0, src.gpuAddress());
        root.set_root_descriptor(layout, 1, dst.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&src, &dst], &[], [4, 1, 1]);
        assert_eq!(read(&src), input);
        let got = read(&dst);
        assert_eq!(&got[expected.len()..], &[GUARD; 4]);
        for (p, (got, want)) in got
            .chunks_exact(2)
            .zip(expected.chunks_exact(2))
            .enumerate()
        {
            assert_eq!(got, want, "lane {p}, reference={}", k.reference);
        }
    }
}

fn groups(g: &Gpu, reference: bool) {
    // One wave. Exercise full, partial and empty masks, both with and
    // without exchange. Count active lanes *after* the early return.
    let values: Vec<_> = (0..128u32)
        .map(|p| match p / 32 {
            0 => p * 2,
            1 => p,
            2 => (p << 16) | p,
            _ => p | 1,
        })
        .collect();
    let expected: Vec<_> = values
        .iter()
        .enumerate()
        .flat_map(|(p, &x)| {
            if x & 1 != 0 {
                [GUARD; 2]
            } else if p / 32 == 2 {
                [x, 16]
            } else {
                [values[p ^ 31], 32]
            }
        })
        .collect();
    compute(g, RENDEZVOUS, &values, &expected, reference);

    // Two waves. Only the last lane supplies the minimum, controlling
    // zero through three outer iterations. The inner loop can break or
    // continue independently. Every exchange crosses the wave boundary.
    let mut values = Vec::new();
    let mut expected = Vec::new();
    for count in 0..4 {
        let mut lanes: [[u32; 2]; 64] = std::array::from_fn(|i| {
            let x = if i == 63 { count } else { 97 + 31 * i as u32 };
            values.push(x);
            [x, i as u32 + 5]
        });
        for k in 0..count {
            for (i, [x, y]) in lanes.iter_mut().enumerate() {
                for j in 0..(i as u32 & 7) {
                    match x.wrapping_add(j) & 3 {
                        0 => *x = x.wrapping_add(73) ^ *y,
                        1 => *x ^= *y,
                        2 => {
                            *x = x.wrapping_mul(5);
                            continue;
                        }
                        _ => *x ^= j + 3,
                    }
                    if *x & 16 != 0 {
                        break;
                    }
                    std::mem::swap(x, y);
                }
            }
            let before = lanes;
            for (i, lane) in lanes.iter_mut().enumerate() {
                lane[0] = before[i ^ 63][0].wrapping_add(k);
            }
        }
        expected.extend_from_slice(lanes.as_flattened());
    }
    compute(g, PUBLISHED, &values, &expected, reference);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_converged_groups() {
    groups(&Gpu::new(), false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn compare_converged_groups() {
    groups(&Gpu::new(), true);
}

fn mip_colors(g: &Gpu, base: u32) -> Texture {
    let d = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA32Float,
            16,
            16,
            true,
        )
    };
    d.setUsage(MTLTextureUsage::ShaderRead);
    d.setStorageMode(MTLStorageMode::Shared);
    let t = g.device.newTextureWithDescriptor(&d).unwrap();
    for mip in 0..5 {
        let side = 16 >> mip;
        let data = vec![(base + mip as u32) as f32; 4 * side * side];
        // A full tightly packed RGBA32F level, copied before data is dropped.
        unsafe {
            t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(side, side),
                mip,
                NonNull::new(data.as_ptr().cast_mut().cast()).unwrap(),
                16 * side,
            );
        }
    }
    t
}

fn nearest(g: &Gpu) -> Retained<Obj<dyn MTLSamplerState>> {
    let sd = MTLSamplerDescriptor::new();
    sd.setSupportArgumentBuffers(true);
    sd.setMipFilter(MTLSamplerMipFilter::Nearest);
    g.device.newSamplerStateWithDescriptor(&sd).unwrap()
}

type Library = (Retained<Obj<dyn MTLLibrary>>, ShaderReflection);

fn render(
    g: &Gpu,
    rs: &RootSignature,
    stages: [&[u8]; 2],
    mode: Option<Passes>,
    root: &[u8],
    (buffers, textures): (&[Buffer], &[Texture]),
    formats: &[MTLPixelFormat],
) -> Vec<Vec<u32>> {
    let opts = CompileOptions::default();
    let libraries = stages.map(|bytes| {
        let req = CompileRequest::new(bytes, Some(rs), &opts);
        if let Some(passes) = mode {
            let t = translate_with_passes(&req, passes).unwrap();
            (g.native_library(&t), t.reflection)
        } else {
            let s = g.reference_shader(&req);
            (g.load_library(&s), s.reflection)
        }
    });
    render_with(
        g,
        libraries.each_ref(),
        root,
        &[],
        (buffers, textures),
        formats,
    )
}

fn render_with(
    g: &Gpu,
    stages: [&Library; 2],
    root: &[u8],
    heaps: &[Buffer],
    (buffers, textures): (&[Buffer], &[Texture]),
    formats: &[MTLPixelFormat],
) -> Vec<Vec<u32>> {
    let function = |(lib, reflection): &Library| -> Retained<MTL4FunctionDescriptor> {
        let f = MTL4LibraryFunctionDescriptor::new();
        f.setName(Some(&NSString::from_str(&reflection.function_name)));
        f.setLibrary(Some(lib));
        if !reflection.needs_function_constants && reflection.function_constants.is_empty() {
            return Retained::into_super(f);
        }
        // This pass writes independent color attachments with blending
        // disabled. Specialize only the matching converter constant.
        let values = MTLFunctionConstantValues::new();
        let mut disabled = 0u8;
        for c in &reflection.function_constants {
            assert_eq!(c.name, "dualSourceBlendingEnabled");
            assert_eq!(MTLDataType(c.ty as usize), MTLDataType::Bool);
            // Metal copies the one-byte Boolean from this live local.
            unsafe {
                values.setConstantValue_type_withName(
                    NonNull::from(&mut disabled).cast(),
                    MTLDataType::Bool,
                    &NSString::from_str(&c.name),
                );
            }
        }
        let spec = MTL4SpecializedFunctionDescriptor::new();
        spec.setFunctionDescriptor(Some(&f));
        spec.setConstantValues(Some(&values));
        Retained::into_super(spec)
    };
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&function(stages[0])));
    desc.setFragmentFunctionDescriptor(Some(&function(stages[1])));
    let pass = MTL4RenderPassDescriptor::new();
    assert!((1..=8).contains(&formats.len()));
    let mut targets = Vec::new();
    for (i, &format) in formats.iter().enumerate() {
        // Both attachment arrays have eight slots.
        let format_desc = unsafe { desc.colorAttachments().objectAtIndexedSubscript(i) };
        format_desc.setPixelFormat(format);
        let dst = g.texture(format, 8, 8, MTLTextureUsage::RenderTarget);
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(i) };
        color.setTexture(Some(&dst));
        color.setLoadAction(MTLLoadAction::Clear);
        color.setStoreAction(MTLStoreAction::Store);
        color.setClearColor(MTLClearColor {
            red: 0.,
            green: 0.,
            blue: 0.,
            alpha: 0.,
        });
        targets.push(dst);
    }
    let pso = g.compiler.render_pipeline(None, &desc).unwrap();
    let d = &g.device;
    let root = g.buffer(root);
    let ad = MTL4ArgumentTableDescriptor::new();
    ad.setMaxBufferBindCount(3);
    let args = d.newArgumentTableWithDescriptor_error(&ad).unwrap();
    // Direct resource and sampler heaps occupy slots 0 and 1, the root
    // image slot 2. All allocations stay live through completion.
    assert!(heaps.len() <= 2);
    unsafe {
        for (i, heap) in heaps.iter().enumerate() {
            args.setAddress_atIndex(heap.gpuAddress(), i);
        }
        args.setAddress_atIndex(root.gpuAddress(), ARGUMENT_BUFFER_BIND_POINT as usize);
    }
    let set = d
        .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
        .unwrap();
    for b in buffers.iter().chain(heaps).chain([&root]) {
        set.addAllocation(Obj::from_ref(&**b));
    }
    for t in textures.iter().chain(&targets) {
        set.addAllocation(Obj::from_ref(&**t));
    }
    set.commit();
    let q = d.newMTL4CommandQueue().unwrap();
    q.addResidencySet(&set);
    let allocator = d.newCommandAllocator().unwrap();
    let cb = d.newCommandBuffer().unwrap();
    cb.beginCommandBufferWithAllocator(&allocator);
    let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
    enc.setRenderPipelineState(&pso);
    enc.setArgumentTable_atStages(&args, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
    enc.setViewport(MTLViewport {
        originX: 0.,
        originY: 0.,
        width: 8.,
        height: 8.,
        znear: 0.,
        zfar: 1.,
    });
    // The vertex shader generates both triangles from the six vertex IDs.
    unsafe { enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 6) };
    enc.endEncoding();
    cb.endCommandBuffer();
    let done = d.newSharedEvent().unwrap();
    let mut pointer = NonNull::from(&*cb);
    unsafe { q.commit_count(NonNull::from(&mut pointer), 1) };
    q.signalEvent_value(Obj::from_ref(&*done), 1);
    assert!(done.waitUntilSignaledValue_timeoutMS(1, 30_000));

    targets.iter().map(read_texture).collect()
}

fn draw(g: &Gpu, mode: Option<Passes>, null: bool) {
    let rs = pixel_root();
    let tex = [mip_colors(g, 10), mip_colors(g, 20)];
    let indices = g.buffer(&bytes(&[1, 1, 1, GUARD, 0, GUARD, GUARD, GUARD]));
    let views = g.table(&[
        Slot::buffer(indices.gpuAddress(), indices.length() as u64),
        Slot::texture(rid(tex[0].gpuResourceID()), 0., 0),
        if null {
            Slot::NULL
        } else {
            Slot::texture(rid(tex[1].gpuResourceID()), 0., 0)
        },
    ]);
    let sampler = nearest(g);
    let samplers = g.table(&[Slot::sampler(rid(sampler.gpuResourceID()), 0.)]);
    let l = rs.layout();
    let mut root = l.new_argument_buffer();
    root.set_descriptor_table(l, 0, views.gpuAddress());
    root.set_descriptor_table(l, 1, samplers.gpuAddress());
    let targets = render(
        g,
        &rs,
        [TRIANGLES, GRADIENTS],
        mode,
        &root.bytes,
        (&[indices, views, samplers], &tex),
        &[MTLPixelFormat::RGBA32Float],
    );

    // Fine X changes by 1.5 or 4 pixels, hence 3 or 8 texels per pixel
    // and nearest mip 2 or 3. The second sample adds one level of bias.
    // Check helper edges on the diagonal as well as discarded neighbors.
    for (p, pixel) in targets[0].chunks_exact(4).enumerate() {
        let (x, y) = (p % 8, p / 8);
        let first = x + y < 7;
        let (dx, mip) = if x & 2 == 0 { (1.5, 2.) } else { (4., 3.) };
        let base = if first { 20. } else { 10. };
        let want = if y & 3 == 1 && x & 1 != 0 {
            [0.; 4]
        } else if first && null {
            [0., 0., dx, 1.]
        } else {
            [base + mip, base + mip + 1., dx, 1.]
        };
        let got = <[u32; 4]>::try_from(pixel).unwrap().map(f32::from_bits);
        assert_eq!(got, want, "pixel ({x}, {y}), {mode:?}, null={null}");
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn draw_fragment_quads() {
    let g = Gpu::new();
    for passes in [Passes::NONE, Passes::default()] {
        for null in [false, true] {
            draw(&g, Some(passes), null);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn compare_fragment_quads() {
    let g = Gpu::new();
    for mode in [Some(Passes::NONE), Some(Passes::default()), None] {
        draw(&g, mode, false);
    }
}
