//! Draw a resource-free fragment fixture with vertex-ID generated inputs.
use super::*;

pub(super) fn pixels<const N: usize>(
    g: &Gpu,
    t: Translation,
    (source, entry): (&str, &str),
    (primitive, count): (MTLPrimitiveType, usize),
    side: usize,
    format: MTLPixelFormat,
) -> [Vec<u32>; N] {
    assert!((1..=4).contains(&N));
    let opts = MTLCompileOptions::new();
    opts.setLanguageVersion(MTLLanguageVersion(4 << 16));
    opts.setMathMode(MTLMathMode::Safe);
    let desc = MTL4LibraryDescriptor::new();
    desc.setOptions(Some(&opts));
    desc.setSource(Some(&NSString::from_str(&(t.msl + source))));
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
    desc.setVertexFunctionDescriptor(Some(&function(entry)));
    desc.setFragmentFunctionDescriptor(Some(&function(&t.reflection.function_name)));
    let pass = MTL4RenderPassDescriptor::new();
    let d = &g.device;
    let set = d
        .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
        .unwrap();
    let textures: [_; N] = std::array::from_fn(|index| {
        let tex = g.texture(format, side, side, MTLTextureUsage::RenderTarget);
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
        width: side as f64,
        height: side as f64,
        znear: 0.,
        zfar: 1.,
    });
    // Each fixture generates all positions from the vertex ID.
    unsafe { enc.drawPrimitives_vertexStart_vertexCount(primitive, 0, count) };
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
