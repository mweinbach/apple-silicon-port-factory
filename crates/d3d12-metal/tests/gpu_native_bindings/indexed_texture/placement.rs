//! A denied read can never touch its owner. Every admitted candidate must
//! participate in placement ordering, even when the GPU selects another.
use super::*;
use d3d12_metal::{metal::heap::Heap, types::HeapDesc};

fn subresources(q: &Queue, f: &Fixture) {
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&f.alloc).unwrap();
    l.copy_texture_region(
        CopyLoc::Subresource(&f.image, 1),
        [0; 3],
        CopyLoc::Subresource(&f.a, 1),
        None,
    )
    .unwrap();
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    // Read mip one while writing mip zero. Extending the same view to
    // include the writable level must deny that particular selection.
    f.srv(31, Some(&f.image), mip(1));
    f.positive(q, true);
    f.srv(5, Some(&f.image), desc(&[2, 4, 0x1688, 0, 0, 2]));
    f.fault(q, [5, 1, 0, 0], "overlapping texture access");
}

pub(super) fn run(q: &Queue) {
    let first = Fixture::new(q, true, false);
    subresources(q, &first);
    let next = Fixture::new(q, true, false);
    next.positive(q, true);
    let expected = read::<40>(&next.output);
    for f in [&first, &next] {
        write(&f.output, &EMPTY);
        write(&f.upload, JOBS.as_flattened());
    }

    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 1 << 20,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "indexed texture placement",
        )
        .unwrap(),
    );
    let make = || Resource::new_placed_default(&heap, 0, &first.a.desc, "aliased tile").unwrap();
    let (a, b) = (make(), make());
    let indirect = first.record(true);
    first.srv(8, Some(&a), mip(1));
    first.srv(9, Some(&b), mip(1));
    rejected(q, &indirect, "overlapping placed allocations");

    // The owners now occur in separate lists of one submission. Its first
    // directory is populated, but validation of the second must still fail.
    first.srv(9, None, null());
    first.srv(64, Some(&first.a), mip(1));
    next.srv(9, Some(&b), mip(1));
    let missing = next.record(false);
    let e = q.try_submit(&[&indirect.cb, &missing.cb]).unwrap_err();
    assert!(e.contains("without a matching aliasing barrier"), "{e}");
    assert_eq!(read::<40>(&first.output), EMPTY);
    assert_eq!(read::<40>(&next.output), EMPTY);

    // Retry the very same indirect recording after a late replacement.
    // A stale directory would still return A for the last register.
    first.srv(64, Some(&first.b), mip(1));
    let mut ordered = next.begin();
    ordered.aliasing_barrier(Some(&a), Some(&b));
    ordered.dispatch(1, 1, 1).unwrap();
    ordered.close().unwrap();
    q.try_submit(&[&indirect.cb, &ordered.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(read::<40>(&first.output), expected);
    assert_eq!(read::<40>(&next.output), expected);
    eprintln!("disjoint mip, placed overlap, barrier and rebuilt indirect retry matched");
    consume_grant(q, &a, &b);
    later_operand(q, &heap, &b);
}

fn consume_grant(q: &Queue, a: &Resource, b: &Resource) {
    let f = Fixture::with_shader(q, true, indirect::SHADER);
    // Both slots reach A. The two actual requests use initialized committed
    // data. Neither the rejected nor the ordered case reads aliased texels.
    f.srv(8, Some(a), mip(1));
    f.srv(9, Some(a), mip(1));
    write(&f.upload, &[0, 0, 0, 0, 31, 2, 0, 0]);
    let mut first = f.begin();
    first.compute_root.set_constants(3, 0, &[0, 41]).unwrap();
    first.dispatch(1, 1, 1).unwrap();
    first.aliasing_barrier(Some(a), Some(b));
    first.close().unwrap();

    // The repeated directory must consume the grant even though its mask
    // is unchanged. A subsequent copy into B requires another handoff.
    let second = |renew| {
        let mut l = f.begin();
        l.compute_root.set_constants(3, 0, &[1, 42]).unwrap();
        l.dispatch(1, 1, 1).unwrap();
        if renew {
            l.aliasing_barrier(Some(a), Some(b));
        }
        l.copy_texture_region(
            CopyLoc::Subresource(b, 1),
            [0; 3],
            CopyLoc::Subresource(&f.a, 1),
            None,
        )
        .unwrap();
        l.close().unwrap();
        l
    };
    let missing = second(false);
    let e = q.try_submit(&[&first.cb, &missing.cb]).unwrap_err();
    assert!(
        e.contains(
            "command buffer 1, overlapping placed allocations without a matching aliasing barrier"
        ),
        "{e}"
    );
    assert_eq!(read::<40>(&f.output), EMPTY);

    let ordered = second(true);
    q.try_submit(&[&first.cb, &ordered.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    let mut expected = EMPTY;
    expected[4..8].copy_from_slice(&[22f32.to_bits(), 1f32.to_bits(), 17, 41]);
    expected[8..12].copy_from_slice(&[22f32.to_bits(), 1f32.to_bits(), 19, 42]);
    assert_eq!(read::<40>(&f.output), expected);
    eprintln!("repeated indexed placement consumed the earlier handoff across command lists");
}

fn later_operand(q: &Queue, heap: &Arc<Heap>, tile: &Resource) {
    let f = Fixture::with_shader(q, true, indirect::SHADER);
    let words = Resource::new_placed_default(heap, 0, &f.extra.desc, "aliased words").unwrap();
    unsafe {
        tracked::write_srv(
            f.heap.cpu_base + (EXTRA + 8) * STEP,
            Some(&words),
            Some(&raw(0, 1)),
        )
        .unwrap();
    }
    let mut l = f.begin();
    l.compute_root.set_constants(3, 0, &[0, 41]).unwrap();
    l.dispatch(1, 1, 1).unwrap();
    // Repeat the raw directory without a barrier. Only the shifted texture
    // interval reaches the overlapping placement. It must conflict within
    // the second dispatch, with the diagnostic at its exact last slot.
    l.compute_root
        .set_table(1, f.heap.gpu_base + 4 * STEP as u64)
        .unwrap();
    l.compute_root.set_constants(3, 0, &[1, 42]).unwrap();
    l.dispatch(1, 1, 1).unwrap();
    l.close().unwrap();
    f.srv(COUNT, Some(tile), mip(1));
    rejected(
        q,
        &l,
        "slot 68: overlapping placed allocations in one operation",
    );
    assert_eq!(read::<40>(&f.output), EMPTY);

    // Repair only that slot and retry. Both requests read committed data.
    f.srv(COUNT, None, null());
    let mut jobs = [[0; 4]; 8];
    jobs[1][1] = 2;
    assert_eq!(f.submit(q, l, jobs), None);
    let mut expected = EMPTY;
    expected[4..8].copy_from_slice(&[22f32.to_bits(), 1f32.to_bits(), 17, 41]);
    expected[8..12].copy_from_slice(&[22f32.to_bits(), 1f32.to_bits(), 19, 42]);
    assert_eq!(read::<40>(&f.output), expected);
    eprintln!("reused raw placement conflicted with a later texture operand at its exact slot");
}
