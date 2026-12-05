//! The two dynamically selected SRVs and the effective framebuffer all
//! participate in placement checks. Use owned Metal objects throughout.
use super::*;
use d3d12_metal::{
    metal::{heap::Heap, resource::allocation_info},
    types::HeapDesc,
};

pub(super) fn draw(q: &Queue, p: &Arc<GraphicsPipeline>, rs: &Arc<RootSignature>) {
    let d = ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 4,
        Height: 2,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Format: 2,
        Flags: resource_flags::ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let stride = allocation_info(&d).unwrap().0;
    let parent = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 2 * stride,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "placed draw",
        )
        .unwrap(),
    );
    let at = |i| Resource::new_placed_default(&parent, stride * i, &d, "placed").unwrap();
    let (a, b, target, other_target) = (at(0), at(0), at(1), at(1));
    let srv = |r| views::srv_entry(Some(r), None).unwrap();
    let rtv = |r| TargetView::rtv(r, None).unwrap();
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 4, true, "volatile").unwrap();
    let reports = [buffer(&[GUARD; 128]), buffer(&[GUARD; 128])];
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_graphics_pipeline(p.clone());
    list.gfx.topology = 4;
    list.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
    list.set_scissors(vec![Rect {
        left: 0,
        top: 0,
        right: 4,
        bottom: 2,
    }]);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.gfx_root.set_root_signature(rs.clone()).unwrap();
    let args = buffer(&[3, 1, 0, 0]);
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    for (i, (image, value)) in [(&a, 17.), (&b, 29.)].into_iter().enumerate() {
        // The second RTV is outside this PSO's output mask. It aliases the
        // sampled image. Only slot zero is attached to the render pass.
        list.set_render_targets(vec![rtv(&target), rtv(&a)], None);
        list.barrier();
        unsafe {
            list.clear_rtv(&rtv(image), [value; 4], &[]).unwrap();
            list.clear_rtv(&rtv(&target), [-1.; 4], &[]).unwrap();
        }
        list.barrier();
        let table = heap.gpu_base + 2 * i as u64 * u64::from(heap.descriptor_size());
        list.gfx_root.set_table(0, table).unwrap();
        if i == 0 {
            list.draw(3, 1, 0, 0).unwrap();
        } else {
            list.execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap();
        }
        list.barrier();
        list.copy_texture_region(
            CopyLoc::Footprint(&reports[i], footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(&target, 0),
            None,
        )
        .unwrap();
    }
    list.close().unwrap();
    let mut prepared = q.begin_prepare(0);
    q.prepare_list(&mut prepared, &mut list, 0);
    // Fill the volatile tables *after* preparation. Even two SRV reads
    // through distinct textures sharing bytes must fail in the same draw.
    put(&heap, 0, srv(&a));
    put(&heap, 1, srv(&a));
    put(&heap, 2, srv(&b));
    put(&heap, 3, srv(&a));
    rejected(q, &list, "overlapping placed allocations");
    put(&heap, 3, srv(&other_target));
    rejected(q, &list, "overlapping placed allocations");
    put(&heap, 3, srv(&target));
    rejected(q, &list, "incompatible overlapping texture");
    for rb in &reports {
        assert_eq!(read::<128>(rb), [GUARD; 128]);
    }
    put(&heap, 3, srv(&b));
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let submitted = q.try_submit_prepared(prepared);
    // Release both D3D owners and heaps while the accepted GPU work waits.
    // There must be no need to preserve the recording to retain the views.
    drop((list, heap, a, b, target, other_target, parent, args));
    gate.signal_cpu(1);
    submitted.unwrap();
    q.wait_idle();
    for (rb, value) in reports.iter().zip([17f32, 29.]) {
        let words = read::<128>(rb);
        for row in words.chunks_exact(64) {
            assert_eq!(row[..16], [value.to_bits(); 16]);
            assert_eq!(row[16..], [GUARD; 48]);
        }
    }
    eprintln!("placed direct and indirect fragment gathers passed with late edits and retirement");
}
