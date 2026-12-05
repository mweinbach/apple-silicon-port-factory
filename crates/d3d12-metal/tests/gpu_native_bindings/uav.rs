//! Late admission and lifetime of UAVs in compiled and cache-only command lists.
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
    shared_arguments(q);
    // A bounded table still has a second, writable texture allocation per
    // counter slot. Declaration-only buffer hazards would miss that write.
    use d3d12_metal::metal::pipeline::{READS_BUF, READS_TEX};
    let shader = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/counters65.dxil");
    let rs = signature(
        vec![Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 5, 0)])],
        vec![],
    );
    let p = ComputePipeline::new(rs, shader, "native table counters").unwrap();
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    assert!(p.access.uav_slots.is_none() && p.access.touches_textures);
    assert_eq!(p.access.uav_classes, READS_BUF | READS_TEX);

    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: dxil_metal::root_signature::flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
        parameters: vec![],
        static_samplers: vec![],
    });
    direct_coherent(q, rs.clone());
    publication(q);
    texture_ticket(q);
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
    let denied = buffer_with_flags(&[0; 40], 0);
    put(&heap, 2, slot(&b, &denied, 0, 32, 4));
    rejected(q, &list, "ALLOW_UNORDERED_ACCESS");
    put(&heap, 2, slot(&denied, &b, 12, 32, 4));
    rejected(q, &list, "ALLOW_UNORDERED_ACCESS");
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

// With only a store on the direct heap there is no interlocked operation
// from which submission could otherwise infer the atomic word access path.
fn direct_coherent(q: &Queue, rs: Arc<RootSignature>) {
    let shader = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/coherent66.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "native coherent store").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "coherent heap").unwrap();
    let data = buffer(&[GUARD; 3]);
    put(&heap, 1, raw(&data, 1, 1));
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(rs).unwrap();
    list.dispatch(1, 1, 1).unwrap();
    list.close().unwrap();
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(read::<3>(&data), [GUARD, 42, GUARD]);
}

fn raw(data: &Resource, start: u32, count: u32) -> Entry {
    views::uav_entry(
        Some(data),
        Some(&desc(&[39, 1, start, 0, count, 0, 0, 0, 1])),
    )
    .unwrap()
}

// An indirect argument is inside both UAV ranges. Neither access writes.
// Late replacement of the third view can turn the same dispatch into a writer.
fn shared_arguments(q: &Queue) {
    use d3d12_metal::metal::cmdlist::DescriptorBindings;
    use descriptor::resource_heap;

    let shader = include_bytes!("../fixtures/shared_arguments.cs.dxil");
    let rs = signature(
        vec![Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 3, 0)])],
        vec![],
    );
    let p = ComputePipeline::new(rs.clone(), shader, "shared arguments").unwrap();
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let mut words = [GUARD; 32];
    words[..2].copy_from_slice(&[11, 37]);
    words[20..23].copy_from_slice(&[2, 1, 1]);
    words[31] = 5;
    let args = buffer(&words);
    let out = buffer(&[GUARD; 4]);
    // The raw and structured views have identical slot bytes. Preserve the
    // actual view type on each write, as the guest descriptor heap does.
    let heap = resource_heap::new(3, true, "shared arguments").unwrap();
    let set = |i: usize, r: &Resource, fields: &[u32]| {
        let dst = heap.cpu_base + i * size_of::<Entry>();
        // SAFETY: the live heap contains all three slots and has no concurrent users.
        unsafe { resource_heap::write_uav(dst, Some(r), None, Some(&desc(fields))).unwrap() }
    };
    set(0, &args, &[39, 1, 0, 0, 32, 0, 0, 0, 1]);
    set(1, &args, &[0, 1, 0, 0, 32, 4]);
    set(2, &out, &[39, 1, 1, 0, 2, 0, 0, 0, 1]);

    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(Arc::new(p));
    list.set_bound_descriptor_heaps(DescriptorBindings::capture(heap.gpu_base, 0));
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root.set_table(0, heap.gpu_base).unwrap();
    let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
    list.execute_indirect(&layout, 1, args.gpu_va + 80, None, None)
        .unwrap();
    list.close().unwrap();

    set(2, &args, &[39, 1, 20, 0, 2, 0, 0, 0, 1]);
    rejected(q, &list, "incompatible overlapping buffer");
    assert_eq!(read::<32>(&args), words);
    assert_eq!(read::<4>(&out), [GUARD; 4]);
    set(2, &out, &[39, 1, 1, 0, 2, 0, 0, 0, 1]);
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    assert_eq!(read::<32>(&args), words);
    assert_eq!(read::<4>(&out), [GUARD, 18, 44, GUARD]);
}

// Exercise the combined coherent + atomic contract through recording,
// late descriptor replacement and both fresh cache-only players.
fn texture_ticket(q: &Queue) {
    let shader =
        include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/coherent_ticket.dxil");
    let rs = signature(
        vec![
            Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 2, 0)]),
            root(RootDescriptorKind::Uav, 2),
            Param::Constants {
                shader_register: 0,
                register_space: 0,
                num_32bit_values: 3,
            },
        ],
        vec![],
    );
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "coherent texture ticket").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 2, true, "tickets").unwrap();
    let flags = resource_flags::ALLOW_UNORDERED_ACCESS;
    let tickets = texture(42, 1, 1, flags);
    let image = texture(42, 1, 1, flags);
    let wrong = texture(43, 1, 1, flags);
    let first = u32::MAX - 1;
    let mut initial = [GUARD; 128];
    initial[0] = first;
    let src = buffer(&initial);
    let reset = buffer(&[GUARD; 128]);
    let output = buffer(&[GUARD; 11]);
    let fp = PlacedFootprint {
        format: 42,
        ..footprint(4, 2)
    };
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    for tex in [&tickets, &image] {
        list.copy_texture_region(
            CopyLoc::Subresource(tex, 0),
            [0; 3],
            CopyLoc::Footprint(&src, fp),
            None,
        )
        .unwrap();
    }
    list.barrier();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root.set_table(0, heap.gpu_base).unwrap();
    list.compute_root
        .set_descriptor(1, output.gpu_va + 4)
        .unwrap();
    list.compute_root
        .set_constants(2, 0, &[4, first, 7])
        .unwrap();
    list.dispatch(4, 1, 1).unwrap();
    list.barrier();
    list.copy_texture_region(
        CopyLoc::Footprint(&reset, fp),
        [0; 3],
        CopyLoc::Subresource(&tickets, 0),
        None,
    )
    .unwrap();
    list.close().unwrap();

    let slot = |r| views::uav_entry(Some(r), None).unwrap();
    put(&heap, 0, slot(&wrong));
    put(&heap, 1, slot(&image));
    rejected(q, &list, "R32 view");
    put(&heap, 0, slot(&image));
    rejected(q, &list, "overlapping texture");
    assert_eq!(read::<11>(&output), [GUARD; 11]);
    put(&heap, 0, slot(&tickets));
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    initial[0] = 0;
    let actual = read::<128>(&reset);
    for row in [0, 64] {
        // The transfer defines only the four texels in each pitched row.
        assert_eq!(&actual[row..row + 4], &initial[row..row + 4]);
    }
    let words = read::<11>(&output);
    assert_eq!([words[0], words[10]], [GUARD; 2]);
    let mut order = [u32::MAX; 4];
    for (group, &ticket) in words[2..6].iter().enumerate() {
        order[ticket.wrapping_sub(first) as usize] = group as u32;
        assert_eq!(words[6 + group], group as u32 * 31 ^ 7);
    }
    assert!(!order.contains(&u32::MAX));
    assert_eq!(words[1], order[3]);
}

fn publication(q: &Queue) {
    let rs = signature(
        vec![
            root(RootDescriptorKind::Uav, 0),
            Param::DescriptorTable(vec![range(Class::Uav, 1, 0, 3, 0)]),
        ],
        vec![],
    );
    let shader = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/publish66.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "native publication").unwrap());
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 3, true, "publication").unwrap();
    let data = buffer(&[GUARD; 258]);
    let progress = buffer(&[GUARD, 0, GUARD]);
    let output = buffer(&[GUARD; 258]);
    let flags = resource_flags::ALLOW_UNORDERED_ACCESS;
    let wrong = texture(42, 1, 1, flags);
    let array = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 64,
            Height: 1,
            DepthOrArraySize: 2,
            MipLevels: 1,
            SampleCount: 1,
            Format: 42,
            Flags: flags,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "coherent layers",
    )
    .unwrap();

    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root
        .set_descriptor(0, data.gpu_va + 4)
        .unwrap();
    list.compute_root.set_table(1, heap.gpu_base).unwrap();
    list.dispatch(128, 1, 1).unwrap();
    list.close().unwrap();

    put(&heap, 0, views::uav_entry(Some(&wrong), None).unwrap());
    put(&heap, 1, raw(&progress, 1, 1));
    put(&heap, 2, raw(&output, 1, 256));
    rejected(q, &list, "incompatible live view");
    put(
        &heap,
        0,
        views::uav_entry(Some(&array), Some(&desc(&[42, 5, 0, 0, 2, 0]))).unwrap(),
    );
    put(&heap, 2, raw(&data, 1, 256));
    rejected(q, &list, "incompatible overlapping buffer");
    assert_eq!(read::<3>(&progress), [GUARD, 0, GUARD]);
    put(&heap, 2, raw(&output, 1, 256));
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();

    assert_eq!(read::<3>(&progress), [GUARD, 128, GUARD]);
    let words = read::<258>(&output);
    assert_eq!([words[0], words[257]], [GUARD; 2]);
    for i in 0..128 {
        assert_eq!(
            &words[2 * i + 1..2 * i + 3],
            &[i as u32 ^ 0x9876, 5 * i as u32 + 9]
        );
    }
}
