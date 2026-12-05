//! Exercise implicit derivatives and SM 6.6 heap annotations on a real draw.
use super::*;
use d3d12_metal::{
    metal::{
        cmdlist::TargetView,
        pipeline::{GraphicsDesc, GraphicsPipeline},
    },
    state::{BlendDesc, DepthStencilState, RasterState},
    types::Rect,
};
use dxil_metal::{native_dxil::Binding, root_signature::flags};
use objc2_metal::MTLCullMode;

pub(super) fn draw(q: &Queue) {
    // The same integral line LODs must survive an anisotropic sampler.
    for anisotropic in [false, true] {
        draw_with_sampler(q, anisotropic);
    }
}

fn draw_with_sampler(q: &Queue, use_anisotropy: bool) {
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
        vs: include_bytes!("../../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil"),
        ps: Some(include_bytes!(
            "../../../../dxil-metal/src/native_dxil/fixtures/lines_ps.dxil"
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
        rtv_formats: vec![2, 2],
        dsv_format: 0,
        sample_count: 1,
    };
    let p = Arc::new(GraphicsPipeline::new(rs.clone(), &d, "native 1D heap draw").unwrap());
    let ps = p.ps.as_ref().unwrap();
    assert_eq!(ps.producer, ShaderProducer::NativeDxil);
    let Some(NativeBindings::Dxil(access)) = &ps.native_bindings else {
        panic!("missing PS bindings")
    };
    for (index, count, kind, comparison) in [
        (0, 2, Kind::Texture1d { component: 9 }, false),
        (2, 1, Kind::Texture1dArray { component: 9 }, false),
        (3, 1, Kind::Texture1d { component: 9 }, true),
        (4, 1, Kind::Texture1dArray { component: 9 }, true),
    ] {
        assert!(access.iter().any(|a| a.binding == Binding::Heap { index }
            && a.count == Some(count)
            && a.root_index.is_some() == (index == 0)
            && a.kind == kind
            && a.comparison == comparison
            && a.sampled));
    }
    let tex = image(41, 8, 1, 4, 0);
    transfer(
        q,
        &tex,
        &pixels(&tex, |l, m, x| color(l, m, x).to_bits()),
        true,
    );
    let depth = image(39, 8, 1, 2, resource_flags::ALLOW_DEPTH_STENCIL);
    transfer(
        q,
        &depth,
        &pixels(&depth, |_, m, x| {
            if m == 1 && x % 2 != 0 {
                0.75f32
            } else {
                0.25f32
            }
            .to_bits()
        }),
        true,
    );
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 5, true, "line heap").unwrap();
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 2, true, "line sampler").unwrap();
    let ordinary = views::sampler_entry(&views::SamplerDesc {
        filter: 0x14,
        address: [1, 4, 4],
        border: [1.; 4],
        max_lod: 2.,
        ..Default::default()
    })
    .unwrap();
    let anisotropic = views::sampler_entry(&views::SamplerDesc {
        filter: 0x55,
        max_anisotropy: 8,
        address: [1, 4, 4],
        border: [1.; 4],
        max_lod: 2.,
        ..Default::default()
    })
    .unwrap();
    put(&samplers, 0, ordinary);
    put(&samplers, 1, depth::comparison(0., 1));
    let targets = [(); 2].map(|_| texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET));
    let rb = [(); 2].map(|_| buffer(&[GUARD; 128]));
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_graphics_pipeline(p);
    list.gfx.topology = 4;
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
    list.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
    list.gfx_root.set_root_signature(rs).unwrap();
    list.gfx_root.set_constants(0, 0, &[1]).unwrap();
    list.draw(3, 1, 0, 0).unwrap();
    list.barrier();
    for (target, result) in targets.iter().zip(&rb) {
        list.copy_texture_region(
            CopyLoc::Footprint(result, footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(target, 0),
            None,
        )
        .unwrap();
    }
    list.close().unwrap();

    // Create the first array views only after recording. Earlier tests in
    // the ordinary harness could otherwise leave usable pool slots behind.
    let one = views::srv_entry(Some(&tex), None).unwrap();
    // A singleton array view of the same allocation maps red to green.
    let array = views::srv_entry(
        Some(&tex),
        Some(&desc(&[41, 3, MAP & !8, 0, 0, u32::MAX, 0, u32::MAX])),
    )
    .unwrap();
    put(&heap, 0, array);
    put(&heap, 1, array);
    put(&heap, 2, array);
    put(
        &heap,
        3,
        views::srv_entry(Some(&depth), Some(&desc(&[41, 2, MAP, 0, 0, 2]))).unwrap(),
    );
    put(
        &heap,
        4,
        views::srv_entry(Some(&depth), Some(&desc(&[41, 3, MAP, 0, 0, 2, 0, 1]))).unwrap(),
    );
    // The recorded root word proves slot 1, which must pass live checks.
    // Leave the incompatible array in slot 0 through successful submission.
    rejected(q, &list, "incompatible live view");
    put(&heap, 1, one);
    put(&heap, 2, one);
    rejected(q, &list, "incompatible live view");
    put(&heap, 2, array);
    if use_anisotropy {
        put(&samplers, 0, anisotropic);
    }
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    for row in read::<128>(&rb[0]).chunks_exact(64) {
        for x in 0..4 {
            // Levels 1, 2 and 0 respectively. The signed offset wraps at
            // level 2. The out-of-bounds load retains the missing alpha.
            let expected = [
                color(0, 1, x as u32),
                color(0, 2, 0) + if x < 2 { 3. } else { 1. },
                color(0, 0, 2 * x as u32) + 2.,
                1.,
            ];
            assert_eq!(
                &row[4 * x..4 * x + 4],
                &expected.map(f32::to_bits),
                "pixel {x}"
            );
        }
        assert!(row[16..].iter().all(|&v| v == GUARD));
    }
    for row in read::<128>(&rb[1]).chunks_exact(64) {
        for x in 0..4 {
            let hit = (x % 2) as f32;
            let expected = [1. - hit, hit, 0.25 + 0.5 * hit, 0.25];
            assert_eq!(
                &row[4 * x..4 * x + 4],
                &expected.map(f32::to_bits),
                "depth pixel {x}"
            );
        }
        assert!(row[16..].iter().all(|&v| v == GUARD));
    }
}
