//! The two dynamically selected SRVs and the effective framebuffer all
//! participate in placement checks. Use owned Metal objects throughout.
use super::*;
use d3d12_metal::{
    metal::{cmdlist::Barrier, heap::Heap, resource::allocation_info},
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
                SizeInBytes: 3 * stride,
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
    let ordinary = ResourceDesc { Flags: 0, ..d };
    let shared = Arc::new(
        Heap::new(
            &HeapDesc {
                Flags: SHARED,
                ..parent.desc
            },
            "shared texture aliases",
        )
        .unwrap(),
    );
    texture_handoff(q, &shared, ordinary);
    texture_handoff(q, &parent, ordinary);
    ordered_lists(q, &at);
    let (a, b, target, other_target) = (at(0), at(0), at(1), at(1));
    let srv = |r| views::srv_entry(Some(r), None).unwrap();
    let rtv = |r| TargetView::rtv(r, None).unwrap();
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 4, true, "volatile").unwrap();
    let reports = [buffer(&[GUARD; 128]), buffer(&[GUARD; 128])];
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    let bind = |list: &mut CommandList| {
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
    };
    // This second recording must reject the retired target even while the
    // first one keeps the exact allocation alive behind a GPU fence.
    let mut stale = CommandList::new(ListType::Direct).unwrap();
    stale.begin(&alloc).unwrap();
    bind(&mut stale);
    stale.set_render_targets(vec![rtv(&target)], None);
    stale.gfx_root.set_table(0, heap.gpu_base).unwrap();
    stale.draw(3, 1, 0, 0).unwrap();
    stale.close().unwrap();
    list.begin(&alloc).unwrap();
    bind(&mut list);
    let upload = buffer(&[3, 1, 0, 0]);
    let args =
        Resource::new_placed_default(&parent, 2 * stride, &upload.desc, "indirect arguments")
            .unwrap();
    list.copy_buffer(&args, 0, &upload, 0, 16).unwrap();
    list.barrier_list(&[transition(&args, 0x400, 0x200)]);
    let layout = IndirectLayout::new(16, &[(arg::DRAW, [0; 3])]).unwrap();
    for (i, (image, value)) in [(&a, 17.), (&b, 29.)].into_iter().enumerate() {
        // The second RTV is outside this PSO's output mask. It aliases the
        // sampled image. Only slot zero is attached to the render pass.
        list.set_render_targets(vec![rtv(&target), rtv(&a)], None);
        if i == 0 {
            list.aliasing_barrier(None, Some(image));
        } else {
            list.aliasing_barrier(Some(&a), Some(image));
            list.barrier_list(&[transition(&target, COPY_SRC, RT)]);
        }
        unsafe {
            list.clear_rtv(&rtv(image), [value; 4], &[]).unwrap();
            list.clear_rtv(&rtv(&target), [-1.; 4], &[]).unwrap();
        }
        list.barrier_list(&[transition(image, RT, PIXEL_SRV)]);
        let table = heap.gpu_base + 2 * i as u64 * u64::from(heap.descriptor_size());
        list.gfx_root.set_table(0, table).unwrap();
        if i == 0 {
            list.draw(3, 1, 0, 0).unwrap();
        } else {
            list.execute_indirect(&layout, 1, args.gpu_va, None, None)
                .unwrap();
        }
        list.barrier_list(&[transition(&target, RT, COPY_SRC)]);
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
    // A valid view in both slots, but the second full clear switched to B.
    // The renderer-inserted dependency before the draw cannot switch back.
    put(&heap, 2, srv(&a));
    missing_barrier(q.try_submit(&[&list.cb]).unwrap_err());
    put(&heap, 2, srv(&b));
    // D3D considers the entire 64 KiB buffer allocation. This small
    // texture can even have disjoint Metal payload bytes and still alias
    // the fixed argument buffer. It was created only after preparation.
    let tiny = ResourceDesc {
        Alignment: 4096,
        Flags: 0,
        ..d
    };
    let small_size = allocation_info(&tiny).unwrap().0;
    assert!(small_size < stride);
    let dormant = Resource::new_placed_default(
        &parent,
        3 * stride - small_size,
        &tiny,
        "inside argument allocation",
    )
    .unwrap();
    put(&heap, 3, srv(&dormant));
    rejected(q, &list, "overlapping placed allocations in one operation");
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
    let alive = Arc::downgrade(&parent);
    drop(target);
    let retired = q.try_submit(&[&stale.cb]);
    drop((stale, list, heap, a, b, other_target, parent, args, dormant));
    let pinned = alive.upgrade().is_some();
    gate.signal_cpu(1);
    submitted.unwrap();
    q.wait_idle();
    assert!(pinned);
    assert!(
        alive.upgrade().is_none(),
        "heap outlived the completed batch"
    );
    let error = retired.unwrap_err();
    assert!(
        error.contains("attachment 0: recorded resource is no longer live"),
        "{error}"
    );
    for (rb, value) in reports.iter().zip([17f32, 29.]) {
        pixels(rb, value);
    }
    eprintln!("placed direct and indirect fragment gathers passed with late edits and retirement");
}

const RT: u32 = 0x4;
const PIXEL_SRV: u32 = 0x80;
const COPY_SRC: u32 = 0x800;

fn transition(r: &Resource, before: u32, after: u32) -> Barrier {
    Barrier::Transition(r as *const Resource as usize, before, after)
}

fn pixels(rb: &Resource, value: f32) {
    for row in read::<128>(rb).chunks_exact(64) {
        assert_eq!(row[..16], [value.to_bits(); 16]);
        assert_eq!(row[16..], [GUARD; 48]);
    }
}

fn missing_barrier(error: String) {
    assert!(
        error.contains("without a matching aliasing barrier"),
        "{error}"
    );
}

const SHARED: u32 = 1; // D3D12_HEAP_FLAG_SHARED

// The descriptions, offsets and optimized clear values match and both
// textures are in COMMON at the handoff. For this opaque layout D3D
// guarantees inheritance with the shared flag. Test only local aliasing.
fn texture_handoff(q: &Queue, heap: &Arc<Heap>, d: ResourceDesc) {
    let a = Resource::new_placed_default(heap, 0, &d, "written").unwrap();
    let b = Resource::new_placed_default(heap, 0, &d, "inherited").unwrap();
    let mut expected = [GUARD; 128];
    for (i, row) in expected.chunks_exact_mut(64).enumerate() {
        for (j, one) in row[..16].iter_mut().enumerate() {
            *one = (1. + (16 * i + j) as f32).to_bits();
        }
    }
    let mut upload = expected;
    for row in upload.chunks_exact_mut(64) {
        row[16..].fill(!GUARD);
    }
    let src = buffer(&upload);
    let dst = buffer(&[GUARD; 128]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |ordered: bool| {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.barrier_list(&[transition(&a, 0, 0x400)]);
        list.copy_texture_region(
            CopyLoc::Subresource(&a, 0),
            [0; 3],
            CopyLoc::Footprint(&src, footprint(4, 2)),
            None,
        )
        .unwrap();
        list.barrier_list(&[transition(&a, 0x400, 0)]);
        if ordered {
            list.aliasing_barrier(Some(&a), Some(&b));
        }
        list.barrier_list(&[transition(&b, 0, COPY_SRC)]);
        list.copy_texture_region(
            CopyLoc::Footprint(&dst, footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(&b, 0),
            None,
        )
        .unwrap();
        list.close().unwrap();
        list
    };
    let unordered = record(false);
    missing_barrier(q.try_submit(&[&unordered.cb]).unwrap_err());
    assert_eq!(read::<128>(&dst), [GUARD; 128]);
    let ordered = record(true);
    q.try_submit(&[&ordered.cb]).unwrap();
    q.wait_idle();
    let got = read::<128>(&dst);
    for row in got.chunks_exact(64) {
        assert_eq!(row[16..], [GUARD; 48]);
    }
    if heap.desc.Flags & SHARED != 0 {
        assert_eq!(got, expected);
    } else {
        eprintln!(
            "ordinary heap opaque texture retained both rows (unspecified): {}",
            got == expected
        );
    }
}

// Producer and consumer lists contain only deferred clears and blits. The
// array order in each Execute call determines which aliases they may use.
fn ordered_lists(q: &Queue, at: &impl Fn(u64) -> Resource) {
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = |r: &Resource, value: f32, again: bool| {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        let out = buffer(&[GUARD; 128]);
        if again {
            list.barrier_list(&[transition(r, COPY_SRC, RT)]);
        }
        // Full reinitialization. No pixel claim depends on inherited data.
        unsafe {
            list.clear_rtv(&TargetView::rtv(r, None).unwrap(), [value; 4], &[])
                .unwrap();
        }
        list.barrier_list(&[transition(r, RT, COPY_SRC)]);
        list.copy_texture_region(
            CopyLoc::Footprint(&out, footprint(4, 2)),
            [0; 3],
            CopyLoc::Subresource(r, 0),
            None,
        )
        .unwrap();
        list.close().unwrap();
        (list, out)
    };
    let a = at(0);
    let (mut first, x) = record(&a, 3., false);
    // The second object did not exist when the first list closed.
    let b = at(0);
    let other = at(1);
    let committed = texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET);
    let (mut last, y) = record(&b, 7., false);
    let barrier = |before: Option<&Resource>, after: Option<&Resource>| {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.aliasing_barrier(before, after);
        list.close().unwrap();
        list
    };
    missing_barrier(q.try_submit(&[&first.cb, &last.cb]).unwrap_err());
    for wrong in [
        barrier(Some(&b), Some(&a)),
        barrier(Some(&other), None),
        barrier(None, Some(&other)),
        barrier(Some(&a), Some(&committed)),
        barrier(Some(&committed), Some(&b)),
    ] {
        missing_barrier(q.try_submit(&[&first.cb, &wrong.cb, &last.cb]).unwrap_err());
    }
    let mut uav = CommandList::new(ListType::Direct).unwrap();
    uav.begin(&alloc).unwrap();
    uav.barrier_list(&[Barrier::Uav(0)]);
    uav.close().unwrap();
    missing_barrier(q.try_submit(&[&first.cb, &uav.cb, &last.cb]).unwrap_err());

    // A recording-time weak identity cannot be recycled as an endpoint.
    let gone = at(0);
    let retired = barrier(Some(&a), Some(&gone));
    drop(gone);
    let replacement = at(0);
    let error = q
        .try_submit(&[&first.cb, &retired.cb, &last.cb])
        .unwrap_err();
    assert!(
        error.contains("recorded resource is no longer live"),
        "{error}"
    );
    drop(replacement);
    q.wait_idle();
    for rb in [&x, &y] {
        assert_eq!(read::<128>(rb), [GUARD; 128]);
    }
    let mut handoff = barrier(Some(&a), Some(&b));
    let batch = q
        .try_execute_command_lists(&mut [&mut first, &mut handoff, &mut last])
        .unwrap();
    assert_eq!(batch.submitted_cbs, 3, "barrier-only list was elided");

    // No CPU drain between Execute calls. Both uses still have to be
    // ordered when commits coalesce. Exercise independently null endpoints.
    let mut results = vec![(x, 3.), (y, 7.)];
    for (i, mut middle) in [
        barrier(Some(&a), None),
        barrier(None, Some(&b)),
        barrier(None, None),
    ]
    .into_iter()
    .enumerate()
    {
        let v = 11. + i as f32;
        let (mut left, l) = record(&a, v, true);
        let (mut right, r) = record(&b, v + 10., true);
        q.try_execute_command_lists(&mut [&mut left, &mut middle, &mut right])
            .unwrap();
        results.extend([(l, v), (r, v + 10.)]);
    }
    // Cross-queue ordering is supplied by a D3D fence.
    let other_queue = Queue::new(ListType::Direct, "placed fence consumer").unwrap();
    let ready = Fence::new(0).unwrap();
    q.signal(&ready, 1);
    other_queue.wait(&ready, 1);
    let (mut final_list, output) = record(&a, 47., true);
    other_queue
        .try_execute_command_lists(&mut [&mut final_list])
        .unwrap();
    other_queue.wait_idle();
    q.wait_idle();
    results.push((output, 47.));
    for (rb, value) in results {
        pixels(&rb, value);
    }
    eprintln!("placed ordered lists passed with named, null, rejected, separate Execute and fenced cross-queue cases");
}
