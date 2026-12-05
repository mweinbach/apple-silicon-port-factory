//! Distinguish a possible guarded selection from a required operand.
use super::*;
use d3d12_metal::{metal::heap::Heap, types::HeapDesc};

fn heap() -> Arc<Heap> {
    Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 8 << 20,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "overlapping volume placements",
        )
        .unwrap(),
    )
}

fn placed(heap: &Arc<Heap>, offset: u64, side: u32) -> Arc<Resource> {
    let d = ResourceDesc {
        Width: side.into(),
        Height: side,
        DepthOrArraySize: side as u16,
        ..volume_desc(10)
    };
    Resource::new_placed_default(heap, offset, &d, "placed volume")
        .unwrap()
        .into()
}

const PEER: &str = "overlap with another candidate placed allocation";
const OPERAND: &str = "overlap with an ordinary placed operand";
const EARLIER: &str = "placed read without a matching aliasing barrier";

fn peers_and_operands(q: &Queue) {
    let heap = heap();
    let (a, b, c) = (
        placed(&heap, 0, 4),
        placed(&heap, 0, 64),
        placed(&heap, 4 << 20, 4),
    );
    fill(q, &a);
    fill(q, &c);
    let f = Fixture::new(q, UNIFORM);
    for (x, y) in [(2, 63), (63, 2)] {
        f.fixed();
        let l = f.record();
        f.srv(x, Some(&a), mip(0x1688));
        f.srv(y, Some(&b), mip(0x1688));
        f.srv(4, Some(&a), mip(0x1681));
        f.srv(5, Some(&c), mip(0x1681));
        // Neither the first view nor the larger allocation wins.
        f.check(q, l, only(5), expected([SWAPPED; 4]), None);
        f.check(q, f.record(), OFF, expected([[0.; 4]; 4]), None);
        f.check(q, f.record(), only(32), expected([[0.; 4]; 4]), None);
        for i in [x, y, 4] {
            f.denied(q, i, PEER);
        }

        // An ordinary write to A mip zero makes B impossible and leaves
        // both reads of A mip one legal. Recheck after Close.
        let l = f.record();
        f.uav(TABLE, &a, 0);
        f.check(q, l, only(x), expected([CENTER; 4]), None);
        f.check(q, f.record(), only(4), expected([SWAPPED; 4]), None);
        f.denied(q, y, OPERAND);
    }
}

fn ordered(q: &Queue) {
    let heap = heap();
    let (a, b) = (placed(&heap, 0, 4), placed(&heap, 0, 4));
    let f = Fixture::new(q, UNIFORM);
    f.srv(2, Some(&a), mip(0x1688));
    f.srv(3, Some(&b), mip(0x1688));
    f.srv(4, Some(&a), mip(0x1681));
    for barrier in [false, true] {
        // All four dispatches use the same heap, sampler and ordinary
        // texture mask. First neither placement can be admitted. A real
        // copy then establishes A and supplies the contents read twice.
        // An intervening grant can make both independently eligible again.
        let mut l = f.begin();
        let inputs = [32, 2, 4, if barrier { 2 } else { 3 }].map(|i| {
            let mut words = [0; 64];
            words[..16].copy_from_slice(only(i).as_flattened());
            buffer(&words)
        });
        let outputs = inputs.each_ref().map(|_| buffer(&EMPTY));
        for n in 0..4 {
            if n == 1 {
                l.copy_texture_region(
                    CopyLoc::Subresource(&a, 1),
                    [0; 3],
                    CopyLoc::Subresource(&f.a, 1),
                    None,
                )
                .unwrap();
                l.barrier_list(&[Barrier::Transition(Arc::as_ptr(&a) as usize, 0x400, 0x40)]);
            }
            if n == 3 && barrier {
                l.aliasing_barrier(Some(&a), Some(&b));
            }
            let base = 12 + n as u32 * 3;
            f.buffers(base, &inputs[n], &outputs[n]);
            f.uav(base, &f.target, 0);
            l.compute_root
                .set_table(0, f.heap.gpu_base + base as u64 * STEP as u64)
                .unwrap();
            l.dispatch(1, 1, 1).unwrap();
            l.barrier_list(&[Barrier::Uav(Arc::as_ptr(&f.target) as usize)]);
        }
        l.close().unwrap();
        let error = submit(q, l, || {}).unwrap();
        let (i, reason) = if barrier { (2, PEER) } else { (3, EARLIER) };
        assert!(
            error.contains(&format!("heap slot {i} ({N} entries): {reason}")),
            "{error}"
        );
        for (r, want) in outputs.iter().zip([
            expected([[0.; 4]; 4]),
            expected([CENTER; 4]),
            expected([SWAPPED; 4]),
            EMPTY,
        ]) {
            assert_eq!(read::<24>(r), want);
        }
    }
}

fn omitted_and_retained(q: &Queue) {
    let heap = heap();
    let (a, b) = (placed(&heap, 0, 4), placed(&heap, 0, 4));
    let first = Fixture::new(q, UNIFORM);
    let next = Fixture::new(q, UNIFORM);
    first.srv(2, Some(&a), mip(0x1688));
    next.uav(TABLE, &b, 0);
    write(&first.upload, only(64).as_flattened());
    write(&next.upload, only(31).as_flattened());

    // Copy A then grant B. Even an untaken *admissible* read of A must
    // consume that grant. The later mandatory B still rejects the batch.
    let mut l = first.begin();
    l.copy_texture_region(
        CopyLoc::Subresource(&a, 1),
        [0; 3],
        CopyLoc::Subresource(&first.a, 1),
        None,
    )
    .unwrap();
    l.aliasing_barrier(Some(&a), Some(&b));
    l.dispatch(1, 1, 1).unwrap();
    l.close().unwrap();
    let later = next.record();
    let e = q.try_submit(&[&l.cb, &later.cb]).unwrap_err();
    assert!(e.contains("without a matching aliasing barrier"), "{e}");
    assert_eq!(read::<24>(&first.output), EMPTY);
    assert_eq!(read::<24>(&next.output), EMPTY);

    // Retry the same recordings. Both peers are now excluded, so neither
    // may consume the grant or prevent the later mandatory B. The first
    // directory must also observe the late replacement of its live slot.
    first.srv(3, Some(&b), mip(0x1688));
    first.srv(64, Some(&first.a), mip(0x1681));
    q.try_submit(&[&l.cb, &later.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(read::<24>(&first.output), expected([SWAPPED; 4]));
    assert_eq!(read::<24>(&next.output), expected([CENTER; 4]));
}

fn indirect_peer(q: &Queue) {
    let heap = heap();
    let (a, b) = (placed(&heap, 0, 4), placed(&heap, 0, 4));
    let f = Fixture::new(q, UNIFORM);
    let args = buffer(&[0; 6]);
    let count = buffer(&[0]);
    let layout = IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap();
    for n in [1, 2] {
        let mut l = f.begin();
        l.execute_indirect(&layout, 2, args.gpu_va, None, Some(count.gpu_va))
            .unwrap();
        l.close().unwrap();
        f.srv(2, Some(&a), mip(0x1688));
        f.srv(3, Some(&b), mip(0x1688));
        let result = submit(q, l, || {
            write(&args, &[0, 1, 1, 1, 1, 1]);
            write(&count, &[n]);
            write(&f.upload, only(3).as_flattened());
        });
        if n == 1 {
            assert_eq!(result, None);
        } else {
            let e = result.unwrap();
            assert!(
                e.contains("indirect command 1") && e.contains("heap slot 3 ") && e.contains(PEER),
                "{e}"
            );
        }
        assert_eq!(read::<24>(&f.output), EMPTY);
    }
}

pub(super) fn run(q: &Queue) {
    peers_and_operands(q);
    ordered(q);
    omitted_and_retained(q);
    indirect_peer(q);
}
