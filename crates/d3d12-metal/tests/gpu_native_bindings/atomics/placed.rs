//! The same two heap regions are reused by successive dispatches. Each
//! dispatch initializes all the texels it will read before its first use.
use super::*;

pub(super) fn dispatches(q: &Queue) {
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 16,
        Height: 2,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Format: 42,
        Flags: UAV,
        ..Default::default()
    };
    let stride = allocation_info(&d).unwrap().0;
    let parent = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: stride * 2,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "two reusable placements",
        )
        .unwrap(),
    );
    let at = |i, format| {
        Resource::new_placed_default(
            &parent,
            stride * i,
            &ResourceDesc {
                Format: format,
                ..d
            },
            "placed atomic",
        )
        .unwrap()
    };
    let (a, b, c, d) = (at(0, 42), at(1, 43), at(1, 42), at(0, 43));
    let slot = |r: &Resource| uav(r, &[r.desc.Format, 4, 0, 0]);
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 2, 0)]),
            root(RootDescriptorKind::Uav, 2),
        ],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), TEXTURE, "placement switches").unwrap());
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 4, true, "placement tables").unwrap();
    for (i, r) in [&a, &b, &c, &d].into_iter().enumerate() {
        put(&heap, i, slot(r));
    }
    let reports = [buffer(&[GUARD; 257]), buffer(&[GUARD; 257])];
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(p.clone());
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(rs.clone()).unwrap();
    for (i, report) in reports.iter().enumerate() {
        // The full barrier also represents D3D aliasing barriers.
        list.barrier();
        let base = heap.gpu_base + 2 * i as u64 * u64::from(heap.descriptor_size());
        list.compute_root.set_table(0, base).unwrap();
        list.compute_root.set_descriptor(1, report.gpu_va).unwrap();
        list.dispatch(1, 1, 1).unwrap();
    }
    list.close().unwrap();

    // B is already pinned by the first group. It would collide with C in
    // the second. Reject the entire list before even the first output changes.
    put(&heap, 3, slot(&b));
    rejected(q, &list, "overlapping placed allocations in one operation");
    for report in &reports {
        assert_eq!(read::<257>(report), [GUARD; 257]);
    }
    put(&heap, 3, slot(&d));
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    for report in &reports {
        let got = read::<257>(report);
        tickets(got[..256].chunks_exact(4).map(|v| v[0]), 0xffffffe0);
        assert!(got[..256].chunks_exact(4).all(|v| v[3] == 32));
        assert_eq!(got[256], GUARD);
    }

    // The argument buffer now participates in the same check. Distinct
    // overlapping placements are still invalid for an indirect dispatch.
    let args = buffer(&[1, 1, 1]);
    let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut indirect = CommandList::new(ListType::Direct).unwrap();
    indirect.begin(&alloc).unwrap();
    indirect.set_compute_pipeline(p);
    indirect.set_descriptor_heaps(heap.gpu_base, 0);
    indirect.compute_root.set_root_signature(rs).unwrap();
    indirect.compute_root.set_table(0, heap.gpu_base).unwrap();
    indirect
        .compute_root
        .set_descriptor(1, reports[0].gpu_va)
        .unwrap();
    indirect
        .execute_indirect(&layout, 1, args.gpu_va, None, None)
        .unwrap();
    indirect.close().unwrap();
    put(&heap, 1, slot(&d));
    rejected(q, &indirect, "overlapping placed allocations in one operation");
    put(&heap, 1, slot(&b));
    write(&reports[0], &[GUARD; 257]);
    q.try_submit(&[&indirect.cb]).unwrap();
    q.wait_idle();
    let got = read::<257>(&reports[0]);
    tickets(got[..256].chunks_exact(4).map(|v| v[0]), 0xffffffe0);
    assert_eq!(got[256], GUARD);
}
