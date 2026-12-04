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
    let (_source, srv) = colors(q);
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
    record(&mut list, None);
    put(&heap, 2, views::srv_entry(Some(&targets[1]), None).unwrap());
    rejected(q, &list, "Fragment");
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
