//! Keep both possible owners protected when the earlier placement extends
//! past the destination. All operations use the ordinary public queue.
use super::guards::{named, tail};
use super::*;

fn intact_reader(q: &Queue) {
    let p = Pair::with_sizes(q, WIDE, NEW, true);
    let f = &p.f;
    let end = tail(f);
    p.set([0; 3], &[], [0; 3]);
    for grant in [false, true] {
        let mut l = begin(&f.a);
        f.reader(&mut l);
        // Damage only the far tail. Even naming it against a disjoint
        // endpoint ends the whole tag. The prefix alone cannot support
        // either the optional pair or independent empty admission.
        l.aliasing_barrier(Some(if grant { &f.old } else { &f.peer }), Some(&end));
        p.after_reader(&mut l, None);
        p.dispatch(&mut l, &p.reader, &p.next);
        l.close().unwrap();
        decline(q, &l, MISSING);
    }
}

fn no_grant_or_write(q: &Queue) {
    let p = Pair::with_sizes(q, WIDE, NEW, true);
    let f = &p.f;
    p.set([1; 3], &[0], [1; 3]);
    let mut bad = p.record(None);
    let _read = snapshot(&mut bad, &f.new, 0x40);
    bad.close().unwrap();
    decline(q, &bad, MISSING);

    // Register a distinct same-base sibling after recording. Establish
    // its most recent contact *after* the predecessor's real clear.
    let mut good = p.record(None);
    good.close().unwrap();
    let smaller = placed(image(10, [9, 7, 1], RT | UAV), Some(&f.old));
    let contact = named(f, &smaller);
    q.try_submit(&[&contact.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    let n = warnings();
    q.try_submit(&[&good.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(warnings(), n + 1);
    assert!(WARNINGS.lock().unwrap()[n].contains("Ordered GPU grids [1, 1, 1] (status 1"));

    // Even a successful pair supplies no ordinary invalidator for a
    // mandatory tiled transfer to that sibling in the next Execute.
    f.read.srv(0, &f.new);
    f.paint.uav(1, &smaller);
    let mut l = begin(&f.a);
    l.barrier_list(&[
        transition(&f.mirror, 0x40, 8),
        transition(&f.args, 0x200, 0x400),
        transition(&f.list, 0x40, 0x400),
        transition(&smaller, 0, 8),
    ]);
    f.reader(&mut l);
    f.writer(&mut l);
    l.close().unwrap();
    decline(q, &l, NO_WRITE);
}

fn growth_keeps_priority(q: &Queue) {
    let first = Pair::with_sizes(q, WIDE, NEW, true);
    let second = Pair::new(q, LARGER, true);
    first.set([3, 0, 1], &[0], [2, 1, 0]);
    second.set([1; 3], &[0], [1; 3]);
    let mut a = first.record(None);
    let mut b = second.record(None);
    a.close().unwrap();
    b.close().unwrap();
    let n = warnings();
    q.try_submit(&[&a.cb, &b.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    let messages = WARNINGS.lock().unwrap()[n..].to_vec();
    assert_eq!(messages.len(), 3);
    assert!(messages[0].contains("GPU grid [3, 0, 1]"));
    assert!(messages[1].contains("GPU grid [2, 1, 0]"));
    assert!(messages[2].contains("Ordered GPU grids [1, 1, 1] (status 1"));
    check_equal(&first.read(q, false)[0], &pixel(CLEAR).repeat(count(WIDE)));
    check_equal(
        &second.read(q, true)[1][..8],
        &pixel(ClearValue::Float([0.75; 4])),
    );
}

fn failed_tail() {
    let q = Queue::new(ListType::Direct, "failed returning gather").unwrap();
    let other = Queue::new(ListType::Direct, "new tail registration").unwrap();
    let p = Pair::with_sizes(&q, WIDE, NEW, true);
    let f = &p.f;
    // The executed word hits the predecessor alone. The next word is
    // valid for the incoming image but lies outside the executed prefix.
    p.set([1; 3], &[PEER_ONLY, 0], [1; 3]);
    let mut l = p.record(None);
    let peer = snapshot(&mut l, &f.peer, 8);
    let mirror = snapshot(&mut l, &f.mirror, 0x40);
    l.close().unwrap();
    let gate = Gate::hold(&q);
    let n = warnings();
    q.try_submit(&[&l.cb]).unwrap();
    let end = tail(f);
    decline(&other, &named(f, &end), "unordered submission");
    drop(gate);
    q.wait_idle();
    let error = q.take_submission_error().unwrap();
    for part in [
        "mode 2, status 3",
        "then [1, 1, 1] (status 2",
        "launch [0, 0, 0]",
    ] {
        assert!(error.contains(part), "{error}");
    }
    assert_eq!(warnings(), n);
    check_equal(&peer.read(), &peer_bytes());
    check_equal(&mirror.read(), &pixel(CLEAR).repeat(count(WIDE)));
    decline(&other, &named(f, &end), "failed protected placement");

    // Release both original owners and the probe. An entirely new
    // registration over that final page must still be quarantined.
    let heap = end.placed_in.as_ref().unwrap().clone();
    let d = end.desc;
    let offset = allocation_info(&f.old.desc).unwrap().0 - allocation_info(&d).unwrap().0;
    drop((end, l, p));
    let late = Resource::new_placed_default(&heap, offset, &d, "after failure").unwrap();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let mut touch = begin(&a);
    touch.aliasing_barrier(None, Some(&late));
    touch.close().unwrap();
    decline(&other, &touch, "failed protected placement");
}

pub(super) fn run(q: &Queue) {
    intact_reader(q);
    no_grant_or_write(q);
    growth_keeps_priority(q);
    failed_tail();
}
