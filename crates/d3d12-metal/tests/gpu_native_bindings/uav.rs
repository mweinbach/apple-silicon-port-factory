//! Late admission and lifetime of counter-backed descriptors in compiled
//! and cache-only command lists.
use super::*;

fn slot(data: &Resource, counter: &Resource, offset: u32, count: u32, stride: u32) -> Entry {
    views::uav_entry_with_counter(
        Some(data),
        Some((counter, 0)),
        Some(&desc(&[0, 1, 5, 0, count, stride, offset, 0])),
    )
    .unwrap()
}

pub(super) fn run(q: &Queue) {
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: dxil_metal::root_signature::flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
        parameters: vec![],
        static_samplers: vec![],
    });
    let shader = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/direct_counter.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "native append").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 3, true, "append heaps").unwrap();
    let a = buffer(&[GUARD; 40]);
    let b = buffer(&[GUARD; 40]);
    let mut words = [GUARD; 1026];
    words[1024] = 0;
    let counters = buffer(&words);
    write(&b, &[GUARD, GUARD, GUARD, 0]);
    let first = slot(&a, &counters, 4096, 32, 4);
    // Embedded, disjoint word with a nonzero texture-element bias.
    let second = slot(&b, &b, 12, 32, 4);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(rs).unwrap();
    list.dispatch(1, 1, 1).unwrap();
    list.barrier();
    list.dispatch(1, 1, 1).unwrap();
    list.close().unwrap();

    put(&heap, 0, [0xff; 24]); // outside the proven range
    put(&heap, 1, first);
    let missing = "no matching live atomic UAV counter view";
    put(&heap, 2, NULL);
    rejected(q, &list, missing);
    let plain = views::uav_entry(Some(&b), Some(&desc(&[0, 1, 5, 0, 32, 4]))).unwrap();
    put(&heap, 2, plain);
    rejected(q, &list, missing);
    for byte in [8, 20] {
        let mut bad = second;
        bad[byte] ^= 1;
        put(&heap, 2, bad);
        rejected(q, &list, missing);
    }
    {
        let dead = buffer(&[0; 40]);
        put(&heap, 2, slot(&b, &dead, 0, 32, 4));
    }
    rejected(q, &list, missing);
    {
        let dead = buffer(&[0; 40]);
        put(&heap, 2, slot(&dead, &b, 12, 32, 4));
    }
    rejected(q, &list, missing);
    put(&heap, 2, slot(&b, &b, 12, 12, 8));
    rejected(q, &list, "structure stride");
    let other = buffer(&[0; 40]);
    put(&heap, 2, slot(&other, &b, 12, 99, 4));
    rejected(q, &list, "truncated");
    put(&heap, 2, slot(&b, &counters, 4096, 32, 4));
    rejected(q, &list, "share a counter");
    put(&heap, 2, slot(&b, &a, 20, 32, 4));
    rejected(q, &list, "overlaps shader-visible data");
    assert_eq!(read::<1026>(&counters), words);
    assert_eq!(read::<40>(&a), [GUARD; 40]);

    // Retry the original recording after replacing its volatile slot.
    put(&heap, 2, second);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    words[1024] = 32;
    assert_eq!(read::<1026>(&counters), words);
    for (parity, data) in [&a, &b].into_iter().enumerate() {
        let mut result = read::<40>(data);
        assert_eq!(result[3], if parity == 0 { GUARD } else { 32 });
        assert_eq!(&result[..3], &[GUARD; 3]);
        assert_eq!(result[4], GUARD);
        assert_eq!(&result[37..], &[GUARD; 3]);
        for batch in result[5..37].chunks_exact_mut(16) {
            batch.sort_unstable();
            assert!(batch
                .iter()
                .copied()
                .eq((0..16).map(|i| 2 * i + parity as u32)));
        }
    }
}
