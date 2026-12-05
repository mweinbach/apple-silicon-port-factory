//! D32 comparison filtering and ordinary red fetches through the same SRV.
use super::*;
use d3d12_metal::metal::cmdlist::TargetView;

pub(super) fn comparison(min_lod: f32, address_u: u32) -> Entry {
    views::sampler_entry(&views::SamplerDesc {
        filter: 0x94,  // comparison, linear spatial filtering, nearest mip
        comparison: 2, // LESS
        address: [address_u, 4, 4],
        min_lod,
        max_lod: 1.,
        ..Default::default()
    })
    .unwrap()
}

pub(super) fn run(q: &Queue) {
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 2, 0)]),
            Param::DescriptorTable(vec![range(Class::Sampler, 0, 0, 2, 0)]),
            root(RootDescriptorKind::Uav, 0),
        ],
        vec![],
    );
    let shader = include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/lines_depth.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "native 1D depth").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let line = image(39, 8, 1, 3, resource_flags::ALLOW_DEPTH_STENCIL);
    let layers = image(39, 4, 4, 2, resource_flags::ALLOW_DEPTH_STENCIL);
    transfer(
        q,
        &line,
        &pixels(&line, |_, m, x| {
            match m {
                1 if x < 2 => 0.25f32,
                1 => 0.75,
                2 => 0.875,
                _ => 0.,
            }
            .to_bits()
        }),
        true,
    );
    commands(q, |list| {
        for slice in 0..4 {
            for mip in 0..2 {
                let dsv = TargetView::dsv(&layers, Some(&[40, 2, 0, mip, slice, 1])).unwrap();
                let depth = (if mip == 0 { slice } else { 4 - slice }) as f32 * 0.25;
                // The resource remains live through submission and completion.
                unsafe { list.clear_dsv(&dsv, true, depth, false, 0, &[]).unwrap() };
            }
        }
    });
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "depth lines").unwrap();
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 2, true, "depth samplers").unwrap();
    let ordinary = views::sampler_entry(&views::SamplerDesc {
        address: [3; 3],
        max_lod: 1.,
        ..Default::default()
    })
    .unwrap();
    put(&samplers, 1, ordinary);
    let single = views::srv_entry(Some(&line), Some(&desc(&[41, 2, MAP, 0, 1, 2]))).unwrap();
    let array = views::srv_entry(Some(&layers), Some(&desc(&[41, 3, MAP, 0, 0, 2, 1, 3]))).unwrap();
    let color = image(41, 4, 1, 2, 0);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let out = buffer(&[GUARD; 17]);
    for (bound, min_lod) in [(true, 0.), (true, 1.), (false, 0.)] {
        write(&out, &[GUARD; 17]);
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(heap.gpu_base, samplers.gpu_base);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(0, heap.gpu_base).unwrap();
        list.compute_root.set_table(1, samplers.gpu_base).unwrap();
        list.compute_root.set_descriptor(2, out.gpu_va).unwrap();
        let selected = comparison(min_lod, 3);
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        put(&heap, 0, if bound { single } else { NULL });
        put(&heap, 1, if bound { array } else { NULL });
        if bound && min_lod == 0. {
            put(&samplers, 0, ordinary);
            rejected(q, &list, "sampler comparison");
            put(&samplers, 0, selected);
            put(&heap, 0, views::srv_entry(Some(&color), None).unwrap());
            rejected(q, &list, "requires a D32 or D16 depth view");
            put(&heap, 0, single);
        }
        put(&samplers, 0, selected);
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        let actual = read::<17>(&out);
        for i in 0..4 {
            // At the depth step the two neighboring comparison results
            // average to 0.5. Clamping to mip 1 changes both comparisons.
            let expected = if bound {
                let a = if min_lod == 0. {
                    [0., 0.5, 1., 1.][i]
                } else {
                    1.
                };
                let b = u32::from((i >= 2) == (min_lod == 0.)) as f32;
                [a, b, 0.875, [0.25, 0.5, 0.75, 0.][i]]
            } else {
                [0.; 4]
            };
            assert_eq!(
                &actual[4 * i..4 * i + 4],
                &expected.map(f32::to_bits),
                "bound={bound} min_lod={min_lod} lane {i}"
            );
        }
        assert_eq!(actual[16], GUARD);
    }
}
