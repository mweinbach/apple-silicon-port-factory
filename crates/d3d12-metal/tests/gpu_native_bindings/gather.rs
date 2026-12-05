//! A real fragment gather with large gradients, varying offsets, a
//! divergent null SRV and a static sampler that excludes mip zero for Sample.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        pipeline::{GraphicsDesc, GraphicsPipeline},
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    types::Rect,
};
use objc2_metal::MTLCullMode;

#[path = "gather/capture.rs"]
mod capture;
#[path = "gather/placed.rs"]
mod placed;
#[path = "gather/portable.rs"]
mod portable;

pub(super) fn draw(q: &Queue) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 2, 0)])],
        vec![StaticSampler {
            min_lod: 1.,
            ..Default::default() // wrap, trilinear
        }],
    );
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs: include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil"),
        ps: Some(include_bytes!(
            "../../../dxil-metal/src/native_dxil/fixtures/gather_pixel.dxil"
        )),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: DepthStencilState::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![2],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs.clone(), &d, "fragment gather").unwrap());
    assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    placed::draw(q, &p, &rs);

    let image = texture(2, 1, 2, 0);
    let target = texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET);
    let mut colors = [99f32.to_bits(); 192];
    for i in 0..8 {
        colors[i / 4 * 64 + i % 4 * 4] = (i as f32 + 1.).to_bits();
    }
    let src = buffer(&colors);
    let rb = buffer(&[GUARD; 128]);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "gather textures").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    for level in 0..=1 {
        list.copy_texture_region(
            CopyLoc::Subresource(&image, level),
            [0; 3],
            CopyLoc::Footprint(
                &src,
                PlacedFootprint {
                    offset: u64::from(level) * 512,
                    ..footprint(4 >> level, 2 >> level)
                },
            ),
            None,
        )
        .unwrap();
    }
    list.barrier();
    list.set_graphics_pipeline(p);
    list.gfx.topology = 4;
    list.set_render_targets(vec![TargetView::rtv(&target, None).unwrap()], None);
    list.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
    list.set_scissors(vec![Rect {
        left: 0,
        top: 0,
        right: 4,
        bottom: 2,
    }]);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.gfx_root.set_root_signature(rs).unwrap();
    list.gfx_root.set_table(0, heap.gpu_base).unwrap();
    list.draw(3, 1, 0, 0).unwrap();
    list.barrier();
    list.copy_texture_region(
        CopyLoc::Footprint(&rb, footprint(4, 2)),
        [0; 3],
        CopyLoc::Subresource(&target, 0),
        None,
    )
    .unwrap();
    list.close().unwrap();

    put(&heap, 0, views::srv_entry(Some(&image), None).unwrap());
    let clamped = desc(&[2, 4, 0x1688, 0, 0, 2, 0, 1f32.to_bits()]);
    put(
        &heap,
        1,
        views::srv_entry(Some(&image), Some(&clamped)).unwrap(),
    );
    rejected(q, &list, "ResourceMinLODClamp");
    assert_eq!(read::<1>(&rb), [GUARD]);
    put(&heap, 1, NULL);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();

    // UV is an integer number of periods. The offsets wrap the upper
    // left tap to (x,y). Odd columns select the null descriptor.
    let got = read::<128>(&rb);
    for y in 0..2 {
        for x in 0..4 {
            let a = (1 + 4 * y + x) as f32;
            let b = (1 + 4 * (1 - y) + x) as f32;
            let want = if x % 2 == 0 {
                [b, b + 1., a + 1., a]
            } else {
                [0.; 4]
            };
            let start = y * 64 + x * 4;
            assert_eq!(
                &got[start..start + 4],
                &want.map(f32::to_bits),
                "pixel ({x},{y})"
            );
        }
    }
}
