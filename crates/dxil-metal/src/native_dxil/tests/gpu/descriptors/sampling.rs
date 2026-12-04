//! Comparison and ordinary states share one heap. Exercise both a table
//! pointer inside that heap and absolute, lane-varying sampler indices.
use super::*;
use objc2_foundation::NSRange;

pub(super) fn depth(g: &Gpu, reference: bool) {
    let rs = depth_root();
    let t = translate(&CompileRequest::new(
        DEPTH_HEAP,
        Some(&rs),
        &CompileOptions::default(),
    ))
    .unwrap();
    dispatch_depth(g, &rs, &t.access, g.kernels(DEPTH_HEAP, &rs, reference));
}

pub(super) fn dispatch_depth(
    g: &Gpu,
    rs: &RootSignature,
    access: &[ResourceAccess],
    kernels: impl IntoIterator<Item = Kernel>,
) {
    let layout = rs.layout();
    let texture = images::depth_image(g, false);
    // Same format, second mip only. The parent owns the resident allocation.
    let mip = unsafe {
        texture.newTextureViewWithPixelFormat_textureType_levels_slices(
            MTLPixelFormat::Depth32Float,
            MTLTextureType::Type2D,
            NSRange::new(1, 1),
            NSRange::new(0, 1),
        )
    }
    .unwrap();
    let sampler = |compare, min_lod| {
        let desc = MTLSamplerDescriptor::new();
        desc.setSupportArgumentBuffers(true);
        desc.setMipFilter(MTLSamplerMipFilter::Nearest);
        desc.setLodMinClamp(min_lod);
        if let Some(f) = compare {
            desc.setCompareFunction(f);
        }
        g.device.newSamplerStateWithDescriptor(&desc).unwrap()
    };
    let states = [
        sampler(Some(MTLCompareFunction::LessEqual), 0.),
        sampler(Some(MTLCompareFunction::Greater), 0.),
        sampler(None, 0.),
        sampler(None, 1.),
    ];
    let mut samplers = [Slot::NULL; 8];
    for (i, state) in states.iter().enumerate() {
        samplers[4 + i] = Slot::sampler(rid(state.gpuResourceID()), 0.);
    }
    samplers[1] = samplers[5];
    samplers[2] = samplers[4];
    for k in kernels {
        for null in [false, true] {
            if null && k.reference {
                continue;
            }
            let out = g.buffer(&bytes(&[GUARD; LANES * 4 + 4]));
            let mut resources = [Slot::NULL; 4];
            resources[0] = Slot::buffer(out.gpuAddress(), LANES as u64 * 16);
            resources[2] = Slot::texture(rid(texture.gpuResourceID()), 0., 0);
            if !null {
                resources[3] = Slot::texture(rid(mip.gpuResourceID()), 0., 0);
            }
            for r in access {
                check_slots(
                    r,
                    match (r.class, r.binding) {
                        (Class::Sampler, Binding::Table { .. }) => &samplers[1..],
                        (Class::Sampler, _) => &samplers,
                        _ => &resources,
                    },
                );
            }
            let mut old = samplers;
            old.swap(1, 2);
            old.swap(4, 5);
            old.swap(6, 7);
            let smp = g.table(&old);
            let mut old = resources;
            old.swap(2, 3);
            let heap = g.table(&old);
            let mut root = layout.new_argument_buffer();
            root.set_descriptor_table(
                layout,
                0,
                smp.gpuAddress() + std::mem::size_of::<Slot>() as u64,
            );
            g.dispatch_bound(
                &k,
                &root.bytes,
                (&[&out], &[&texture]),
                [2, 1, 1],
                [Some(&heap), Some(&smp)],
                || {
                    rewrite(&heap, &resources);
                    rewrite(&smp, &samplers);
                },
            );
            let mut expected = Vec::new();
            for id in 0..LANES {
                let view = (id >> 2) & 1;
                let value = images::depth(0, view, (id >> 3) & 3, id >> 5);
                let less_equal = if 0.5 <= value { 1. } else { 0. };
                let greater = 1. - less_equal;
                let result = if null && view == 1 {
                    [0.; 4]
                } else {
                    // Table order reverses the direct predicates. The
                    // second ordinary sampler clamps to mip one (all zero).
                    [
                        if id & 1 == 0 { less_equal } else { greater },
                        if id & 2 == 0 { greater } else { less_equal },
                        if id & 2 == 0 { value } else { 0. },
                        0.,
                    ]
                };
                expected.extend(result.map(f32::to_bits));
            }
            expected.extend([GUARD; 4]);
            assert_eq!(
                read(&out),
                expected,
                "null={null}, reference={}",
                k.reference
            );
        }
    }
}
