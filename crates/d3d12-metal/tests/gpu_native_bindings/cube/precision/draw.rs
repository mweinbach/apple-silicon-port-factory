//! Real fragment gradients with independently selected direct heaps.
//! Unselected slots include holes and an unsupported spatial combination.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        pipeline::{GraphicsDesc, GraphicsPipeline},
    },
    state::{BlendDesc, RasterState},
    types::Rect,
};
use dxil_metal::{native_dxil::Binding, root_signature::flags};
use objc2_metal::MTLCullMode;

pub(super) fn run(q: &Queue, image: &Resource) {
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | flags::SAMPLER_HEAP_DIRECTLY_INDEXED,
        parameters: vec![RootParameter {
            visibility: 5,
            kind: Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 1,
            },
        }],
        static_samplers: vec![],
    });
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs: include_bytes!("../../../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil"),
        ps: Some(include_bytes!("../../../fixtures/cube_precision.ps.dxil")),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: Default::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![3],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs.clone(), &d, "direct cube filtering").unwrap());
    let ps = p.ps.as_ref().unwrap();
    assert_eq!(ps.producer, ShaderProducer::NativeDxil);
    let Some(NativeBindings::Dxil(rows)) = &ps.native_bindings else {
        panic!()
    };
    let selected: Vec<_> = rows
        .iter()
        .filter(|r| r.sampled || r.class == Class::Sampler)
        .collect();
    assert!(selected.iter().any(|r| r.sampled));
    assert!(selected.iter().any(|r| r.class == Class::Sampler));
    for r in selected {
        assert!(matches!(r.binding, Binding::Heap { .. }) && r.root_index.is_some());
    }
    let heap = tracked::new(4, true, "direct images").unwrap();
    let samplers = sampler_heap::new(4, true, "direct samplers").unwrap();
    let set = |i: usize, d: &views::SamplerDesc| unsafe {
        sampler_heap::write(samplers.cpu_base + i * 24, d).unwrap();
        descriptor::bump_desc_heap_gen();
    };
    set(1, &state(0x11));
    set(2, &state(1));
    let target = texture(3, 1, 1, resource_flags::ALLOW_RENDER_TARGET);
    let out = buffer(&[GUARD; 128]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |sampler: u32| {
        write(&out, &[GUARD; 128]);
        let mut l = CommandList::new(ListType::Direct).unwrap();
        l.begin(&alloc).unwrap();
        l.set_graphics_pipeline(p.clone());
        l.gfx.topology = 4;
        l.set_render_targets(vec![TargetView::rtv(&target, None).unwrap()], None);
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: 4,
            bottom: 2,
        }]);
        l.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
        l.gfx_root.set_root_signature(rs.clone()).unwrap();
        l.gfx_root
            .set_constants(0, 0, &[3 | (sampler << 2)])
            .unwrap();
        l.draw(3, 1, 0, 0).unwrap();
        l.barrier();
        l.copy_texture_region(
            CopyLoc::Footprint(
                &out,
                PlacedFootprint {
                    format: 3,
                    ..footprint(4, 2)
                },
            ),
            [0; 3],
            CopyLoc::Subresource(&target, 0),
            None,
        )
        .unwrap();
        l.close().unwrap();
        l
    };
    for clamped in [false, true] {
        let mut d = state(0x15);
        if clamped {
            d.min_lod = 0.25;
            d.max_lod = 0.25;
        }
        views::sampler_entry(&d).unwrap();
        let l = record(2);
        unsafe {
            tracked::write_srv(heap.cpu_base + 3 * 24, Some(image), Some(&desc(TWO))).unwrap();
        }
        set(2, &d);
        submit(q, &l);
        for row in read::<128>(&out).chunks_exact(64) {
            for (x, got) in row[..16].chunks_exact(4).enumerate() {
                // +X has footprint two and +Z has footprint one half.
                let a = if x % 2 == 0 { HALF } else { RIGHT };
                let quarter = mix(a, LAST, 0.25)[0];
                let expected = if clamped {
                    // Instruction minimum 0.5 exceeds the sampler maximum.
                    [quarter, quarter, 0., quarter]
                } else {
                    [
                        if x % 2 == 0 { LAST[0] } else { a[0] },
                        a[0],
                        mix(a, LAST, 0.5)[0],
                        quarter,
                    ]
                };
                assert_eq!(got, expected.map(f32::to_bits), "x={x} clamped={clamped}");
            }
            assert!(row[16..].iter().all(|&x| x == GUARD));
        }
    }
    // Selecting the neighboring mixed-filter slot must hit the existing
    // instruction clamp restriction before the packed pair check.
    rejected(
        q,
        &record(1),
        "instruction MinLOD needs representable sampler limits",
    );
}
