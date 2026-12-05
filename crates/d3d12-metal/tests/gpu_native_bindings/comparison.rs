//! The same D32 SRVs serve comparison sampling, ordinary sampling,
//! gradients, a load and a dimension query in the original DXIL.
use super::*;
use d3d12_metal::metal::cmdlist::TargetView;

const COMPARE: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/compare.dxil");

pub(super) fn run(q: &Queue, immutable: bool) {
    for (filter, limit) in [(0x80, 1), (0xd5, 8)] {
        compare(q, immutable, filter, limit);
    }
}

fn compare(q: &Queue, immutable: bool, filter: u32, limit: u32) {
    let mut params = vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 0, 2, 0)]),
        root(RootDescriptorKind::Uav, 0),
    ];
    let statics = if immutable {
        [0, 1]
            .map(|reg| StaticSampler {
                shader_register: reg,
                filter: if reg == 0 { filter } else { 0 },
                max_anisotropy: limit,
                comparison_func: 2, // LESS
                address_u: 3,
                address_v: 3,
                address_w: 3,
                ..Default::default()
            })
            .to_vec()
    } else {
        params.push(Param::DescriptorTable(vec![range(
            Class::Sampler,
            0,
            0,
            2,
            0,
        )]));
        vec![]
    };
    let rs = signature(params, statics);
    let p = Arc::new(ComputePipeline::new(rs.clone(), COMPARE, "native comparison").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let single = texture(39, 1, 1, resource_flags::ALLOW_DEPTH_STENCIL);
    let array = texture(39, 2, 1, resource_flags::ALLOW_DEPTH_STENCIL);
    let color = texture(41, 1, 1, 0);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "depth").unwrap();
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 2, true, "comparison").unwrap();
    let sampler = |filter, bias| {
        views::sampler_entry(&views::SamplerDesc {
            filter,
            address: [3; 3],
            comparison: 2,
            max_anisotropy: limit,
            mip_lod_bias: bias,
            max_lod: f32::MAX,
            ..Default::default()
        })
        .unwrap()
    };
    let entries = (!immutable).then(|| (sampler(0, 0.), sampler(filter, 0.), sampler(0, 16.)));
    let out = buffer(&[GUARD; 65]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    for r in [&single, &array] {
        let dsv = TargetView::dsv(r, None).unwrap();
        unsafe { list.clear_dsv(&dsv, true, 0.5, false, 0, &[]).unwrap() };
    }
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, if immutable { 0 } else { samplers.gpu_base });
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root.set_table(0, heap.gpu_base).unwrap();
    list.compute_root.set_descriptor(1, out.gpu_va).unwrap();
    if !immutable {
        list.compute_root.set_table(2, samplers.gpu_base).unwrap();
    }
    list.dispatch(1, 1, 1).unwrap();
    list.close().unwrap();
    let srv =
        |r: &Resource| views::srv_entry(Some(r), Some(&desc(&[41, 4, 0x1688, 0, 0, 1]))).unwrap();
    put(&heap, 0, srv(&single));
    put(
        &heap,
        1,
        views::srv_entry(Some(&array), Some(&desc(&[41, 5, 0x1688, 0, 0, 1, 0, 2]))).unwrap(),
    );
    if let Some((ordinary, comparison, biased)) = entries {
        put(&samplers, 0, ordinary);
        put(&samplers, 1, ordinary);
        rejected(q, &list, "sampler comparison");
        put(&samplers, 0, comparison);
        put(&samplers, 1, biased);
        rejected(q, &list, "MipLODBias");
        put(&samplers, 1, sampler(0, -0.25));
    }
    put(&heap, 0, srv(&color));
    rejected(q, &list, "D32");
    put(&heap, 0, srv(&single));
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    let words = read::<65>(&out);
    for (i, row) in words.chunks_exact(8).enumerate() {
        let cmp = if i < 4 { 1.0 } else { 0.0 };
        assert_eq!(
            row,
            [cmp, cmp, cmp, 33., 0.5, 0.5, 0.5, 0.].map(f32::to_bits),
            "lane {i}"
        );
    }
    assert_eq!(words[64], GUARD);
}
