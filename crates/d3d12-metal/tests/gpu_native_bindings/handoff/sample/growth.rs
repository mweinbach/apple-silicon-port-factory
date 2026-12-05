//! Reverse the two sizes. In one case the heap interval grows too.
//! Use the same original pipeline, whole-image oracle and explicit controls.
use super::*;
use d3d12_metal::metal::resource::allocation_info;

const SMALL: [u32; 3] = NEW;
const LARGE: [u32; 3] = OLD;
const TINY: [u32; 3] = [56, 20, 1];

fn reverse(q: &Queue, old: [u32; 3], new: [u32; 3], explicit: bool) {
    let f = cleared(q, old, new);
    let (l, mid, dst) = pair(&f, explicit);
    let start = WARNINGS.lock().unwrap().len();
    after_feedback(|| q.try_submit(&[&l.cb]));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    check(&mid, INPUT, |_, _| 3);
    check(&dst, new, |_, _| 3);
    let warnings = WARNINGS.lock().unwrap();
    let added = &warnings[start..];
    assert_eq!(added.len(), if explicit { 0 } else { 2 });
    if !explicit {
        assert!(added
            .iter()
            .any(|s| s.contains("before the last incoming contact")));
    }
}

fn extension(q: &Queue) {
    let f = cleared(q, SMALL, LARGE);
    super::super::refusal(q, &f, false);
    let (l, mid, dst) = pair(&f, false);

    // A live allocation starting inside the new suffix fails even when
    // this particular Execute never names it.
    let occupied = suffix(&f);
    decline(q, &l, "growing image extension");
    drop(occupied);

    // A same-base object must be idle. A named endpoint elsewhere in
    // the Execute or a pending earlier submission both disqualify it.
    let idle = placed(f.new.desc, Some(&f.new));
    let mut named = barrier(&f, Some(&idle));
    named.close().unwrap();
    let err = q.try_submit(&[&named.cb, &l.cb]).unwrap_err();
    assert!(err.contains("already contacted the growing image"), "{err}");
    let gate = Gate::hold(q);
    q.try_submit(&[&named.cb]).unwrap();
    decline(q, &l, "pending placement use conflicts with growing image");
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);

    // After retirement the registration is still live but idle. Hold
    // the accepted replacement and try a new alias in its extension.
    let gate = Gate::hold(q);
    after_feedback(|| q.try_submit(&[&l.cb]));
    let late = suffix(&f);
    let copy = Queue::new(ListType::Copy, "extension copy").unwrap();
    let a = CommandAllocator::new(ListType::Copy).unwrap();
    let (overlap, _src, _out) = copy_between_barriers(&a, &late);
    decline(&copy, &overlap, RESERVED);
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    check(&mid, INPUT, |_, _| 3);
    check(&dst, LARGE, |_, _| 3);
    drop(idle);
}

fn exclusions(q: &Queue) {
    let f = cleared(q, SMALL, LARGE);
    let other = Queue::new(ListType::Direct, "unordered same-base contact").unwrap();
    let third = placed(f.new.desc, Some(&f.new));
    execute(&other, barrier(&f, Some(&third)));
    decline(q, &pair(&f, false).0, "idle history");

    // Neither unconfirmed data nor a fresh incoming allocation can
    // supply the required two ordered histories.
    let mut f = Case::sized(q, SMALL, LARGE);
    decline(q, &f.pair(), NO_WRITE);
    f.seed(q);
    f.new = placed(f.new.desc, Some(&f.old));
    f.copy.uav(1, &f.new);
    decline(q, &f.pair(), NO_WRITE);

    let f = cleared(q, [96, 24, 1], SMALL);
    decline(q, &f.pair(), "compatible resized owner");
}

fn history(q: &Queue) {
    unconfirmed(q, &Case::sized(q, SMALL, LARGE), true, NO_WRITE);

    let f = Case::sized(q, SMALL, LARGE);
    let gap = "growth requires ordered contacts";
    unconfirmed(q, &f, false, gap);
    // Even a subsequent whole clear in a fully tracked Execute cannot
    // repair the gap in the old allocation's history.
    let (old, got) = clear(&f, &f.old, 0x40, 0x40);
    q.try_submit(&[&old.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    half(&got, SMALL);
    decline(q, &f.pair(), gap);
}

pub(super) fn run(q: &Queue) {
    let bytes = |size| allocation_info(&image(10, size, RT | UAV)).unwrap().0;
    assert!(bytes(SMALL) < bytes(LARGE));
    assert_eq!(bytes(TINY), bytes(SMALL));
    for (old, new) in [(SMALL, LARGE), (TINY, SMALL)] {
        for explicit in [true, false] {
            readback(q, old, new, true, explicit);
            readback(q, old, new, false, explicit);
            reverse(q, old, new, explicit);
        }
    }
    extension(q);
    exclusions(q);
    history(q);
    failed(SMALL, LARGE);
}
