//! A tracked structured UAV names one real allocation even when another
//! live placed buffer has the very same GPU address and descriptor bytes.
use super::*;
use d3d12_metal::metal::cmdlist::Barrier;

pub(super) fn run(q: &Queue, p: &Arc<ComputePipeline>, rs: &Arc<RootSignature>, input: &Resource) {
    const STRIDE: u64 = 65536;
    let parent = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 2 * STRIDE,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "structured UAV aliases",
        )
        .unwrap(),
    );
    let make = |offset, width| {
        Resource::new_placed_default(
            &parent,
            offset,
            &ResourceDesc {
                Width: width,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..input.desc
            },
            "structured output",
        )
        .unwrap()
    };
    let a = make(STRIDE, 80);
    let b = make(STRIDE, 80);
    let enclosing = make(0, STRIDE + 80);
    let visible = tracked::new(4, true, "volatile target").unwrap();
    let stage = tracked::new(4, false, "staged aliases").unwrap();
    let init = buffer(&[GUARD; 20]);
    let reports = [buffer(&[!GUARD; 20]), buffer(&[!GUARD; 20])];
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let transition = |r: &Resource, from, to| Barrier::Transition(r as *const _ as usize, from, to);
    let mut seed = CommandList::new(ListType::Direct).unwrap();
    seed.begin(&alloc).unwrap();
    seed.copy_buffer(&a, 0, &init, 0, 80).unwrap();
    seed.barrier_list(&[transition(&a, 0x400, 8)]);
    seed.close().unwrap();
    q.try_submit(&[&seed.cb]).unwrap();
    q.wait_idle();

    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(p.clone());
    list.set_descriptor_heaps(visible.gpu_base, 0);
    list.compute_root.set_root_signature(rs.clone()).unwrap();
    for (i, r) in [&a, &b].into_iter().enumerate() {
        if i == 1 {
            list.aliasing_barrier(Some(&a), Some(&b));
            list.barrier_list(&[transition(&b, 0, 8)]);
        }
        list.compute_root
            .set_table(0, visible.gpu_base + (2 * i * STEP) as u64)
            .unwrap();
        list.dispatch(1, 1, 1).unwrap();
        list.barrier_list(&[transition(r, 8, 0x800)]);
        list.copy_buffer(&reports[i], 0, r, 0, 80).unwrap();
    }
    list.close().unwrap();
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut list, 0);

    let srv = desc(&[0, 1, 0x1688, 0, 0, 0, 8, 4]);
    let good = desc(&[0, 1, 2, 0, 16, 4]);
    let second = buffer(&[0, 0, 0, 5, 0, 0, 0, 0]);
    let dst = visible.cpu_base;
    let src = stage.cpu_base;
    unsafe {
        tracked::write_srv(dst, Some(input), Some(&srv)).unwrap();
        tracked::write_srv(dst + 2 * STEP, Some(&second), Some(&srv)).unwrap();
        tracked::write_uav(src, Some(&a), None, Some(&good)).unwrap();
        tracked::write_uav(src + STEP, Some(&b), None, Some(&good)).unwrap();
        tracked::write_uav(
            src + 2 * STEP,
            Some(&a),
            None,
            Some(&desc(&[0, 1, 1, 0, 8, 8])),
        )
        .unwrap();
        tracked::copy(dst + 3 * STEP, src + STEP, 1);
        tracked::copy(dst + STEP, src + 2 * STEP, 1);
    }
    let equal = bytes(src) == bytes(src + STEP);
    assert_eq!(equal, a.gpu_va == b.gpu_va);
    rejected(q, &list, "incompatible live view Structured(8)");
    // The next blit names A. Even a byte-identical B write cannot stand
    // in for it without a handoff. Check this before any list can execute.
    unsafe { tracked::copy(dst + STEP, src + STEP, 1) };
    let error = q.try_submit(&[&list.cb]).unwrap_err();
    assert!(
        error.contains("without a matching aliasing barrier"),
        "{error}"
    );
    unsafe {
        tracked::copy(dst + STEP, src, 1);
        tracked::write_srv(dst, Some(&enclosing), Some(&srv)).unwrap();
    }
    rejected(q, &list, "overlapping placed allocations in one operation");
    unsafe { tracked::write_srv(dst, Some(input), Some(&srv)).unwrap() };
    descriptor::bump_desc_heap_range(dst + STEP, STEP);
    rejected(q, &list, "ambiguous descriptor encoding");
    for report in &reports {
        assert_eq!(read::<20>(report), [!GUARD; 20]);
    }
    unsafe { tracked::copy(dst + STEP, src, 1) };
    q.try_submit_prepared(batch).unwrap();
    q.wait_idle();
    assert_eq!(
        read::<20>(&reports[0]),
        [
            GUARD, GUARD, 1, GUARD, 1, 25, 0, GUARD, 1, 49, 0, GUARD, 1, 0, 0, GUARD, 0, GUARD,
            GUARD, GUARD,
        ]
    );
    // The second dispatch sets a different activity mask, writes zero in
    // place of 49 and inherits the 25 from an inactive lane.
    assert_eq!(
        read::<20>(&reports[1]),
        [
            GUARD, GUARD, 0, GUARD, 0, 25, 0, GUARD, 1, 0, 0, GUARD, 0, 0, 0, GUARD, 0, GUARD,
            GUARD, GUARD,
        ]
    );
    eprintln!(
        "placed tracked structured UAV alias handoff passed, identical descriptor bytes={equal}"
    );
}
