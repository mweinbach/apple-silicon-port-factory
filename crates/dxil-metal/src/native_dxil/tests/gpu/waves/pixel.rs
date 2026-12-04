//! Draw an asymmetric coverage edge and discard a second set of lanes inside
//! the triangle. Quad reads must still see them. Wave collectives must not.
use super::*;

const PIXEL: &[u8] = include_bytes!("../../../fixtures/pixel_waves.dxil");

// In the 8x8 viewport the diagonal is x+y=7.5, away from pixel centers.
const TRIANGLE: &str = r#"
vertex float4 triangle(uint i [[vertex_id]]) {
    return float4(i == 1 ? 0.875f : -1.0f, i == 2 ? -0.875f : 1.0f, 0.5f, 1.0f);
}
"#;

fn draw(g: &Gpu, t: Translation) -> [Vec<u32>; 4] {
    let opts = MTLCompileOptions::new();
    opts.setLanguageVersion(MTLLanguageVersion(4 << 16));
    opts.setMathMode(MTLMathMode::Safe);
    let desc = MTL4LibraryDescriptor::new();
    desc.setOptions(Some(&opts));
    desc.setSource(Some(&NSString::from_str(&(t.msl + TRIANGLE))));
    let library = g
        .compiler
        .compiler()
        .newLibraryWithDescriptor_error(&desc)
        .unwrap();
    let function = |name: &str| {
        let f = MTL4LibraryFunctionDescriptor::new();
        f.setName(Some(&NSString::from_str(name)));
        f.setLibrary(Some(&library));
        f
    };
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&function("triangle")));
    desc.setFragmentFunctionDescriptor(Some(&function(&t.reflection.function_name)));
    let pass = MTL4RenderPassDescriptor::new();
    let d = &g.device;
    let set = d
        .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
        .unwrap();
    let textures: [_; 4] = std::array::from_fn(|index| {
        let format = MTLPixelFormat::RGBA32Uint;
        let tex = g.texture(format, 8, 8, MTLTextureUsage::RenderTarget);
        set.addAllocation(Obj::from_ref(&*tex));
        // Both attachment arrays have at least four slots on Metal 4.
        unsafe { desc.colorAttachments().objectAtIndexedSubscript(index) }.setPixelFormat(format);
        let a = unsafe { pass.colorAttachments().objectAtIndexedSubscript(index) };
        a.setTexture(Some(&tex));
        a.setLoadAction(MTLLoadAction::Clear);
        a.setStoreAction(MTLStoreAction::Store);
        a.setClearColor(MTLClearColor {
            red: 0.,
            green: 0.,
            blue: 0.,
            alpha: 0.,
        });
        tex
    });
    set.commit();
    let pso = g.compiler.render_pipeline(None, &desc).unwrap();
    let q = d.newMTL4CommandQueue().unwrap();
    q.addResidencySet(&set);
    let allocator = d.newCommandAllocator().unwrap();
    let cb = d.newCommandBuffer().unwrap();
    cb.beginCommandBufferWithAllocator(&allocator);
    let enc = cb.renderCommandEncoderWithDescriptor(&pass).unwrap();
    enc.setRenderPipelineState(&pso);
    enc.setViewport(MTLViewport {
        originX: 0.,
        originY: 0.,
        width: 8.,
        height: 8.,
        znear: 0.,
        zfar: 1.,
    });
    // The vertex function generates all three positions from the vertex ID.
    unsafe { enc.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3) };
    enc.endEncoding();
    cb.endCommandBuffer();
    let done = d.newSharedEvent().unwrap();
    let mut pointer = NonNull::from(&*cb);
    // The command buffer and its resident targets live through completion.
    unsafe { q.commit_count(NonNull::from(&mut pointer), 1) };
    q.signalEvent_value(Obj::from_ref(&*done), 1);
    assert!(done.waitUntilSignaledValue_timeoutMS(1, 30_000));
    textures.each_ref().map(read_texture)
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn draw_pixel_helpers() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(PIXEL, None, &opts);
    for t in [
        translate_unoptimized(&req).unwrap(),
        translate(&req).unwrap(),
    ] {
        check(draw(&g, t));
    }
}

fn check(targets: [Vec<u32>; 4]) {
    let live = |p: u32| {
        let (x, y) = (p % 8, p / 8);
        x + y <= 6 && !(x == 2 && y & 1 != 0)
    };
    let row = |rt: usize, p: u32| &targets[rt][p as usize * 4..][..4];
    let mut waves = BTreeMap::<u32, BTreeMap<u32, u32>>::new();
    for p in 0..64 {
        if !live(p) {
            for rt in 0..4 {
                assert_eq!(row(rt, p), [0; 4], "uncovered or discarded pixel {p}");
            }
            continue;
        }
        let helper = [p, p ^ 1, p ^ 8, p ^ 9].into_iter().any(|q| !live(q));
        assert_eq!(
            row(0, p),
            [p ^ 1, p ^ 8, helper as u32, (!helper) as u32],
            "quad at {p}"
        );
        let members = row(1, p);
        assert!(members[0] < 32 && members[1] == 32);
        assert_eq!(members[0] & 3, (p & 1) | ((p >> 2) & 2));
        for neighbor in [p ^ 1, p ^ 8, p ^ 9].into_iter().filter(|&q| live(q)) {
            let other = row(1, neighbor);
            assert_eq!((members[2], members[0] / 4), (other[2], other[0] / 4));
        }
        assert!(waves
            .entry(members[2])
            .or_default()
            .insert(members[0], p)
            .is_none());
    }
    for (leader, members) in waves {
        assert_eq!(*members.first_key_value().unwrap().1, leader);
        let mask = members.keys().fold(0u32, |m, l| m | (1 << l));
        for (&lane, &p) in &members {
            assert_eq!(row(1, p)[3], u32::from(p == leader));
            assert_eq!(row(3, p), [mask, 0, 0, 0], "ballot at {p}");
            let neighbor_first = live(p ^ 1) && row(1, p ^ 1)[3] != 0;
            assert_eq!(
                row(2, p),
                [
                    members.len() as u32,
                    members.range(..lane).count() as u32,
                    members.values().sum(),
                    neighbor_first as u32
                ],
                "wave at {p}"
            );
        }
    }
}
