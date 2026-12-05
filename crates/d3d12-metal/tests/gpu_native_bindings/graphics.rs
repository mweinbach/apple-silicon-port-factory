//! The VS and PS have disjoint visibility for the same register, and the
//! sampled texture is reached through a hole in the PS descriptor table.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        pipeline::{GraphicsDesc, GraphicsPipeline},
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    types::Rect,
};
use dxil_metal::{root_signature::flags, InputElement};
use objc2_metal::MTLCullMode;

pub(super) fn draw(q: &Queue) {
    let constants = |visibility| RootParameter {
        kind: Param::Constants {
            shader_register: 0,
            register_space: 1,
            num_32bit_values: 4,
        },
        visibility,
    };
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: flags::ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        parameters: vec![
            constants(1),
            RootParameter {
                visibility: 5,
                kind: Param::DescriptorTable(vec![range(Class::Srv, 2, 1, 2, 1)]),
            },
            constants(5),
        ],
        static_samplers: vec![
            StaticSampler {
                visibility: 1,
                shader_register: 2,
                register_space: 1,
                ..Default::default()
            },
            StaticSampler {
                visibility: 5,
                shader_register: 2,
                register_space: 1,
                filter: 0,
                address_u: 3,
                address_v: 3,
                address_w: 3,
                ..Default::default()
            },
        ],
    });
    let attr = |semantic: &str, semantic_index, format, aligned_byte_offset| InputElement {
        semantic_name: semantic.into(),
        semantic_index,
        format,
        input_slot: 0,
        aligned_byte_offset,
        input_slot_class: 0,
        instance_data_step_rate: 0,
    };
    let mut blend = BlendDesc::default();
    blend.RenderTarget[0].RenderTargetWriteMask = 15;
    let d = GraphicsDesc {
        vs: include_bytes!("../../../dxil-metal/tests/fixtures/native_graphics.vs.dxil"),
        ps: Some(include_bytes!(
            "../../../dxil-metal/tests/fixtures/native_graphics.ps.dxil"
        )),
        blend,
        sample_mask: u32::MAX,
        raster: RasterState {
            cull: MTLCullMode::None,
            ..Default::default()
        },
        depth_stencil: DepthStencilState::default(),
        input_layout: vec![
            attr("POSITION", 0, 2, 0),
            attr("DATA", 3, 16, 16),
            attr("TAG", 0, 43, 24),
        ],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![2, 3, 2],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs.clone(), &d, "native descriptor draw").unwrap());
    assert_eq!(p.vs.producer, ShaderProducer::NativeDxil);
    assert_eq!(p.ps.as_ref().unwrap().producer, ShaderProducer::NativeDxil);
    let vertex = |x: f32, y: f32| [x, y, 0., 1., 0.25, 0.5, 0.].map(f32::to_bits);
    let vb = buffer(&[vertex(-1., -1.), vertex(3., -1.), vertex(-1., 3.)].concat());
    let targets = [2, 3, 2].map(|fmt| texture(fmt, 1, 1, resource_flags::ALLOW_RENDER_TARGET));
    let rb = buffer(&[GUARD; 128]);
    let after = buffer(&[GUARD; 128]);
    let source = colors_resource(q, [11., 22.]);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 3, true, "PS textures").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let copy = |list: &mut CommandList, dst: &Resource| {
        list.barrier();
        list.copy_texture_region(
            CopyLoc::Footprint(dst, footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(&targets[0], 0),
            None,
        )
        .unwrap();
    };
    let record = |list: &mut CommandList, indirect: Option<(&IndirectLayout, &Resource)>| {
        list.begin(&alloc).unwrap();
        list.set_graphics_pipeline(p.clone());
        list.gfx.topology = 4;
        list.gfx.vbs[0] = (vb.gpu_va, vb.desc.Width as u32, 28);
        list.set_render_targets(
            targets
                .iter()
                .map(|t| TargetView::rtv(t, None).unwrap())
                .collect(),
            None,
        );
        list.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        list.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: 4,
            bottom: 2,
        }]);
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.gfx_root.set_root_signature(rs.clone()).unwrap();
        list.gfx_root
            .set_constants(0, 0, &[1f32.to_bits(); 4])
            .unwrap();
        list.gfx_root.set_table(1, heap.gpu_base).unwrap();
        list.gfx_root
            .set_constants(2, 0, &[1f32.to_bits(), 0, 0, 0])
            .unwrap();
        if let Some((layout, args)) = indirect {
            list.execute_indirect(layout, 1, args.gpu_va, None, None)
                .unwrap();
        } else {
            list.draw(3, 1, 0, 0).unwrap();
        }
        copy(list, &rb);
        if indirect.is_some_and(|(layout, _)| !layout.patches.is_empty()) {
            list.draw(3, 1, 0, 0).unwrap();
            copy(list, &after);
        }
        list.close().unwrap();
    };
    // Leave one slot in the current pools. Begin must make another pool
    // visible before encoding the draw. Consume the last old slot after
    // Close, then publish the sampled mip into the newly reserved space.
    use d3d12_metal::metal::view_pool;
    use objc2_metal::MTLPixelFormat;
    q.wait_idle();
    let initial = view_pool::stats();
    let remaining = initial.capacity - initial.active_views;
    assert!(remaining > 0);
    let fill = buffer(&vec![0; remaining * 64]);
    let occupy = |i: usize| {
        fill.buffer_texture_view_id(MTLPixelFormat::R32Uint, i as u64 * 256, 1, false)
            .unwrap()
    };
    for i in 0..remaining - 1 {
        occupy(i);
    }
    assert_eq!(view_pool::stats().active_views + 1, initial.capacity);
    record(&mut list, None);
    assert!(view_pool::stats().chunks > initial.chunks);
    occupy(remaining - 1);
    put(&heap, 2, views::srv_entry(Some(&targets[1]), None).unwrap());
    rejected(q, &list, "Fragment");
    assert_eq!(read::<1>(&rb), [GUARD]);
    let other = colors_resource(q, [33., 44.]);
    let (srv, _pressure) = late_mip_across_pool_growth(&source);
    let later = color_slot(&other);
    put(&heap, 2, later);
    rejected(q, &list, "created after recording began");
    assert_eq!(read::<1>(&rb), [GUARD]);
    put(&heap, 2, srv);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    // Two-pixel mip, normalized u=.25. Sample reads red 11, SampleBias
    // with offset (+1,-1) reads red 22 and contributes one eighth.
    let got = read::<4>(&rb).map(f32::from_bits);
    assert_eq!(got, [13.75, 0.25, 0.5, 1.]);
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    let args = buffer(&[3, 1, 0, 0]);
    record(&mut list, Some((&layout, &args)));
    put(&heap, 2, later);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(read::<4>(&rb).map(f32::from_bits), [38.5, 0.25, 0.5, 1.]);
    record(&mut list, Some((&layout, &args)));
    put(&heap, 2, NULL);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(read::<4>(&rb).map(f32::from_bits), [0., 0.25, 0.5, 1.]);

    // The pixel multiplier uses the same logical register as the vertex
    // scale. Only the patched pixel word resets before the following draw.
    let layout =
        IndirectLayout::new(20, &[(arg::CONSTANT, [2, 0, 1]), (arg::DRAW, [0; 3])]).unwrap();
    let args = buffer(&[2f32.to_bits(), 3, 1, 0, 0]);
    record(&mut list, Some((&layout, &args)));
    put(&heap, 2, srv);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(read::<4>(&rb).map(f32::from_bits), [27.5, 0.25, 0.5, 1.]);
    assert_eq!(read::<4>(&after).map(f32::from_bits), [0., 0.25, 0.5, 1.]);
}

// On M3 Ultra the implicit ID of a late mip view could read zero after
// thousands of classic views were created. Allocate those first. Fill a
// reserved slot with the new mip, then force a second pool into existence.
// Both views stay alive while we exercise rejection, repair and re-recording.
fn late_mip_across_pool_growth(source: &Resource) -> (Entry, Resource) {
    use d3d12_metal::metal::view_pool;
    use objc2_metal::MTLPixelFormat;
    let before = view_pool::stats();
    assert!(
        before.capacity > 0,
        "native recording must reserve texture IDs"
    );
    let backing = buffer(&vec![0; before.capacity * 64]);
    let offsets = (0..before.capacity as u64).map(|i| i * 256);
    let fmt = MTLPixelFormat::R32Uint;
    for off in offsets.clone() {
        backing.buffer_texture_view(fmt, off, 1, false).unwrap();
    }
    let slot = color_slot(source);
    for off in offsets {
        backing.buffer_texture_view_id(fmt, off, 1, false).unwrap();
    }
    assert!(view_pool::stats().chunks > before.chunks);
    (slot, backing)
}
