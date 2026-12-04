//! Check the same TLAS ABI from the shared vertex and pixel stage wrappers.
use super::{
    mk_buf, ready, signed,
    state::{single_triangle, write_scene},
};
use d3d12_metal::{
    layout::PlacedFootprint,
    metal::{
        cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView},
        descriptor::{heap_kind, DescriptorHeap},
        pipeline::{GraphicsDesc, GraphicsPipeline},
        queue::{ListType, Queue},
        resource::Resource,
    },
    state::{BlendDesc, RasterState},
    topology::{d3d as topo, topology_type},
    types::{dim, heap_type, resource_flags, HeapProperties, Rect, ResourceDesc},
};
use dxil_metal::{CompilerPolicy, ShaderPipeline, ShaderProducer};
use objc2_metal::*;
use std::sync::Arc;

#[test]
fn rayquery_vertex_and_pixel() {
    if !ready() {
        return;
    }
    let native = CompilerPolicy::from_env().unwrap() == CompilerPolicy::Native;
    if !d3d12_metal::metal::device()
        .unwrap()
        .dev
        .supportsRaytracingFromRender()
    {
        assert!(
            !native,
            "render query test requires supportsRaytracingFromRender"
        );
        eprintln!("skipping render queries on this device");
        return;
    }
    let vs = signed(include_bytes!("../fixtures/rayquery_render.vs.dxil"));
    let ps = signed(include_bytes!("../fixtures/rayquery_render.ps.dxil"));
    let rs = ShaderPipeline::global()
        .unwrap()
        .root_signature(&vs)
        .unwrap();
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let desc = GraphicsDesc {
        vs: &vs,
        ps: Some(&ps),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: Default::default(),
        input_layout: vec![],
        strip_cut: 0,
        topology_type: topology_type::TRIANGLE,
        rtv_formats: vec![28],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs.clone(), &desc, "inline render").unwrap());
    let producers = [p.vs.producer, p.ps.as_ref().unwrap().producer];
    if native {
        assert_eq!(producers, [ShaderProducer::NativeDxil; 2]);
    }
    eprintln!("rayquery render via {producers:?}");

    let queue = Queue::new(ListType::Direct, "query render").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    let mut scratch = vec![];
    let scene = single_triangle(&mut list, &mut scratch, 0., 19, 7);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "pixel scene").unwrap();
    write_scene(&heap, 0, scene.gpu_va);

    let target = Resource::new_committed(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 4,
            Height: 4,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 28,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_RENDER_TARGET,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        MTLTextureUsage::empty(),
        "query color",
    )
    .unwrap();
    let readback = mk_buf(&[0xab; 4 * 256]);
    let rtv = TargetView::rtv(&target, None).unwrap();
    unsafe { list.clear_rtv(&rtv, [0.; 4], &[]).unwrap() };
    list.set_render_targets(vec![rtv], None);
    list.set_viewports(vec![MTLViewport {
        originX: 0.,
        originY: 0.,
        width: 4.,
        height: 4.,
        znear: 0.,
        zfar: 1.,
    }]);
    list.set_scissors(vec![Rect {
        left: 0,
        top: 0,
        right: 4,
        bottom: 4,
    }]);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.gfx_root.set_root_signature(rs).unwrap();
    list.gfx_root.set_descriptor(0, scene.gpu_va).unwrap();
    list.gfx_root.set_table(1, heap.gpu_base).unwrap();
    list.set_graphics_pipeline(p);
    list.gfx.topology = topo::TRIANGLELIST;
    list.draw(3, 1, 0, 0).unwrap();
    let fp = PlacedFootprint {
        offset: 0,
        format: 28,
        width: 4,
        height: 4,
        depth: 1,
        row_pitch: 256,
        _pad: 0,
    };
    list.copy_texture_region(
        CopyLoc::Footprint(&readback, fp),
        [0; 3],
        CopyLoc::Subresource(&target, 0),
        None,
    )
    .unwrap();
    list.close().unwrap();
    queue.try_submit(&[&list.cb]).unwrap();
    queue.wait_idle();
    for y in 0..4 {
        for x in 0..4 {
            let pixel = unsafe {
                readback
                    .cpu_ptr()
                    .unwrap()
                    .add(y * 256 + x * 4)
                    .cast::<[u8; 4]>()
                    .read()
            };
            let hit = if x + y <= 2 { 255 } else { 0 };
            assert_eq!(pixel, [255, hit, hit, 255], "pixel ({x}, {y})");
        }
    }
}
