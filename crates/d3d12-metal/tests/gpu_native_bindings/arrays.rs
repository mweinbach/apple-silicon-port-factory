//! Exercise the actual SM 6.5 and 6.6 indexed wrappers. A malformed last
//! candidate must reject the whole batch, even when earlier entries are valid.
use super::*;
use dxil_metal::root_signature::flags;

pub(super) fn raw(r: &Resource, writable: bool) -> Entry {
    let words = (r.desc.Width / 4) as u32;
    if writable {
        views::uav_entry(Some(r), Some(&desc(&[39, 1, 0, 0, words, 0, 0, 0, 1]))).unwrap()
    } else {
        views::srv_entry(Some(r), Some(&desc(&[39, 1, 0x1688, 0, 0, 0, words, 0, 1]))).unwrap()
    }
}

pub(super) fn tables(q: &Queue) {
    // The shader proves an index in 0..7 even though the final D3D range
    // is unbounded. Indices in the remaining heap tail must never be read.
    let rs = signature(
        vec![
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 1,
            },
            Param::DescriptorTable(vec![
                range(Class::Srv, 6, 1, 5, 2),
                range(Class::Uav, 3, 1, 3, u32::MAX),
                range(Class::Cbv, 5, 4, 2, u32::MAX),
                range(Class::Srv, 5, 2, u32::MAX, 12),
            ]),
        ],
        vec![],
    );
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 22, true, "ranges").unwrap();
    let inputs = [0, 10, 20, 30].map(|x| buffer(&[x, x + 1, x + 2, x + 3]));
    let extra: [Resource; 7] = std::array::from_fn(|i| buffer(&[i as u32, 64, i as u32, 128]));
    let salts = [buffer(&[9]), buffer(&[10])];
    let outputs = [(); 3].map(|_| buffer(&[GUARD; 128]));
    for (i, input) in inputs.iter().enumerate() {
        put(&heap, 3 + i, raw(input, false));
    }
    for (i, output) in outputs.iter().enumerate() {
        put(&heap, 7 + i, raw(output, true));
    }
    for (i, salt) in salts.iter().enumerate() {
        put(&heap, 10 + i, views::cbv_entry(salt.gpu_va, 4));
    }
    let entries = extra
        .each_ref()
        .map(|r| views::srv_entry(Some(r), Some(&desc(&[0, 1, 0x1688, 0, 0, 0, 2, 8]))).unwrap());
    for (i, slot) in entries.iter().enumerate() {
        put(&heap, 14 + i, *slot);
    }
    put(&heap, 21, [0xff; 24]);
    for shader in [
        include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/tables65.dxil").as_slice(),
        include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/tables66.dxil").as_slice(),
    ] {
        let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "native arrays").unwrap());
        assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
        for out in &outputs {
            write(out, &[GUARD; 128]);
        }
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p);
        list.set_descriptor_heaps(heap.gpu_base, 0);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        list.compute_root.set_table(1, heap.gpu_base).unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.close().unwrap();
        put(&heap, 20, raw(&inputs[0], false));
        rejected(q, &list, "slot 20");
        put(&heap, 20, entries[6]);
        q.try_submit(&[&list.cb]).unwrap();
        q.wait_idle();
        for (n, out) in outputs.iter().enumerate() {
            for (i, words) in read::<128>(out).chunks_exact(4).enumerate() {
                let id = i as u32;
                let a = (id ^ (id >> 2)) & 3;
                let b = (id * 5 + 1) % 7;
                let expected = if i % 3 == n {
                    [
                        a * 10 + (id & 3),
                        20 ^ 9,
                        b ^ (64 << (id & 1)),
                        (2 << 16) | 16,
                    ]
                } else {
                    [GUARD; 4]
                };
                assert_eq!(words, expected, "array {n}, lane {i}");
            }
        }
    }
}

pub(super) fn direct(q: &Queue) {
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | flags::SAMPLER_HEAP_DIRECTLY_INDEXED,
        parameters: vec![],
        static_samplers: vec![],
    });
    let shader = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/direct66.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "direct heaps").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let resources =
        DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 9, true, "direct resources").unwrap();
    let samplers = DescriptorHeap::new(heap_kind::SAMPLER, 4, true, "direct samplers").unwrap();
    let (_tex, srv) = colors(q);
    let salt = buffer(&[123]);
    let outputs = [(); 2].map(|_| buffer(&[GUARD; 128]));
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(resources.gpu_base, samplers.gpu_base);
    list.compute_root.set_root_signature(rs).unwrap();
    let sampler = |u| {
        views::sampler_entry(&views::SamplerDesc {
            address: [u, 1, 1],
            max_lod: f32::MAX,
            ..Default::default()
        })
        .unwrap()
    };
    // Create the Metal states now. Both heap slots are still filled after Close.
    let (wrap, clamp) = (sampler(1), sampler(3));
    list.dispatch(1, 1, 1).unwrap();
    list.close().unwrap();
    put(&resources, 1, views::cbv_entry(salt.gpu_va, 4));
    put(&resources, 3, srv);
    put(&resources, 4, NULL);
    put(&resources, 5, srv);
    put(&resources, 6, [0xff; 24]);
    for (i, out) in outputs.iter().enumerate() {
        put(&resources, 7 + i, raw(out, true));
    }
    put(&samplers, 2, wrap);
    rejected(q, &list, "slot 3");
    put(&samplers, 3, clamp);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    for (n, out) in outputs.iter().enumerate() {
        for (i, words) in read::<128>(out).chunks_exact(4).enumerate() {
            let expected = if i % 2 != n {
                [GUARD; 4]
            } else if (i >> 1) % 3 == 1 {
                [123; 4]
            } else {
                [if n == 0 { 11. } else { 22. }, 0., 0., 1.].map(|f: f32| f.to_bits() ^ 123)
            };
            assert_eq!(words, expected, "direct heap output {n}, lane {i}");
        }
    }
}
