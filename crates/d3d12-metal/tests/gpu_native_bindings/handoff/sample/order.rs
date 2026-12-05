//! Exercise the opposite order. The incoming placement was cleared last,
//! so the possible reader's contents have no defined oracle. Keep that
//! indirect dispatch empty and verify every intermediate and final texel.
use super::*;
use d3d12_metal::metal::cmdlist::TargetView;

const RESERVED: &str = "reserved by a failed or unordered submission";

fn clear(f: &Case, r: &Resource, before: u32, after: u32) -> (CommandList, Transfer) {
    let mut l = begin(&f.a);
    l.barrier_list(&[transition(r, before, 4)]);
    let view = TargetView::rtv(r, None).unwrap();
    unsafe { l.clear_rtv(&view, [0.5; 4], &[]).unwrap() };
    let got = snapshot(&mut l, r, 4);
    l.barrier_list(&[transition(r, 4, after)]);
    l.close().unwrap();
    (l, got)
}

fn half(t: &Transfer, [w, h, _]: [u32; 3]) {
    assert_eq!(
        t.read(),
        0x3800u16.to_le_bytes().repeat(4 * (w * h) as usize)
    );
}

fn setup(q: &Queue) -> Case {
    let f = Case::new(q);
    let (old, a) = clear(&f, &f.old, 8, 0x40);
    let (new, b) = clear(&f, &f.new, 0x400, 0x400);
    q.try_submit(&[&old.cb]).unwrap();
    q.wait_idle();
    q.try_submit(&[&new.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    half(&a, OLD);
    half(&b, NEW);
    f
}

fn pair(f: &Case, explicit: bool) -> (CommandList, Transfer, Transfer) {
    let mut l = begin(&f.a);
    f.read(&mut l, false);
    if explicit {
        l.aliasing_barrier(Some(&f.old), Some(&f.new));
        // This path also has a real whole initialization after activation.
        l.barrier_list(&[transition(&f.new, 0x400, 4)]);
        unsafe {
            l.clear_rtv(&TargetView::rtv(&f.new, None).unwrap(), [0.75; 4], &[])
                .unwrap();
        }
        l.barrier_list(&[transition(&f.new, 4, 0x400)]);
    }
    f.store(&mut l, &f.copy, grid(NEW));
    let mid = snapshot(&mut l, &f.mid, 0x40);
    let dst = snapshot(&mut l, &f.new, 8);
    l.close().unwrap();
    (l, mid, dst)
}

fn barrier(f: &Case, r: Option<&Resource>) -> CommandList {
    let mut l = begin(&f.a);
    l.aliasing_barrier(r, None);
    l
}

// This placement starts outside the incoming image, in the old suffix.
fn suffix(f: &Case) -> Resource {
    Resource::new_placed_default(
        f.old.placed_in.as_ref().unwrap(),
        65536,
        &image(10, [37, 21, 1], RT | UAV),
        "suffix",
    )
    .unwrap()
}

fn wildcard(a: &CommandAllocator) -> CommandList {
    let mut l = CommandList::new(ListType::Copy).unwrap();
    l.begin(a).unwrap();
    l.aliasing_barrier(None, None);
    l.close().unwrap();
    l
}

fn reservation(q: &Queue, explicit: bool) {
    let f = setup(q);
    let (l, mid, dst) = pair(&f, explicit);
    let before = WARNINGS.lock().unwrap().len();
    let other = Queue::new(ListType::Direct, "competing admission").unwrap();
    if !explicit {
        // A rejection at a later step must roll back the entire attempt.
        let mut tail = begin(&f.a);
        let _cross = snapshot(&mut tail, &f.old, 0x40);
        tail.close().unwrap();
        let e = q.try_submit(&[&l.cb, &tail.cb]).unwrap_err();
        assert!(e.contains(MISSING), "{e}");
        assert_eq!(WARNINGS.lock().unwrap().len(), before);

        // An earlier ordinary use on another queue may execute later.
        let earlier = suffix(&f);
        let gate = Gate::hold(&other);
        let mut touch = barrier(&f, Some(&earlier));
        touch.aliasing_barrier(None, None);
        touch.close().unwrap();
        other.try_submit(&[&touch.cb]).unwrap();
        decline(q, &l, RESERVED);
        drop(gate);
        other.wait_idle();
        assert_eq!(other.take_submission_error(), None);
    }
    // A different queue can order its own accesses with a wildcard
    // before or after this admission. Neither order accesses our heap.
    let copy = Queue::new(ListType::Copy, "independent wildcard").unwrap();
    let allocator = CommandAllocator::new(ListType::Copy).unwrap();
    let copy_gate = Gate::hold(&copy);
    let first = wildcard(&allocator);
    copy.try_submit(&[&first.cb]).unwrap();
    let gate = Gate::hold(q);
    after_feedback(|| q.try_submit(&[&l.cb]));
    let late = suffix(&f);
    if !explicit {
        for r in [&*f.old, &*f.new, &*f.mid, &late] {
            let mut touch = barrier(&f, Some(r));
            touch.aliasing_barrier(None, None);
            touch.close().unwrap();
            decline(&other, &touch, RESERVED);
        }
    }
    let last = wildcard(&allocator);
    copy.try_submit(&[&last.cb]).unwrap();
    // An unrecorded list in the same Execute is still unknown work.
    if !explicit {
        let ordered = wildcard(&allocator);
        let mut blank = CommandList::new(ListType::Copy).unwrap();
        blank.begin(&allocator).unwrap();
        blank.close().unwrap();
        let e = copy.try_submit(&[&ordered.cb, &blank.cb]).unwrap_err();
        assert!(e.contains(RESERVED), "{e}");
    }
    drop(copy_gate);
    copy.wait_idle();
    assert_eq!(copy.take_submission_error(), None);
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    check(&mid, INPUT, |_, _| 3);
    check(&dst, NEW, |_, _| 3);
    let warnings = WARNINGS.lock().unwrap();
    let added = &warnings[before..];
    assert_eq!(added.len(), if explicit { 0 } else { 2 });
    if !explicit {
        assert!(added.iter().any(|s| s.contains("Possible indirect read")
            && s.contains("no promised value")
            && s.contains("No contents inherited")));
        assert!(added
            .iter()
            .any(|s| s.contains("Confirmed encoded whole RTV clear")
                && s.contains("before the last incoming contact")));
    }
    drop(warnings);
    execute(&other, barrier(&f, Some(&late)));
}

fn pending(q: &Queue) {
    let f = Case::new(q);
    let (l, mid, dst) = pair(&f, false);
    let (old, a) = clear(&f, &f.old, 8, 0x40);
    let (new, b) = clear(&f, &f.new, 0x400, 0x400);
    let gate = Gate::hold(q);
    q.try_submit(&[&old.cb]).unwrap();
    q.try_submit(&[&new.cb]).unwrap();
    decline(q, &l, NO_WRITE);
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    half(&a, OLD);
    half(&b, NEW);
    after_feedback(|| q.try_submit(&[&l.cb]));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    check(&mid, INPUT, |_, _| 3);
    check(&dst, NEW, |_, _| 3);
}

fn failed() {
    let q = Queue::new(ListType::Direct, "failed sampled overwrite").unwrap();
    let f = setup(&q);
    let (l, mid, dst) = pair(&f, false);
    // The bytes reached the GPU, but another report in the same Execute
    // failed. Consuming the diagnostic cannot make that execution valid.
    crate::mip::reject_after(&q, &l);
    check(&mid, INPUT, |_, _| 3);
    check(&dst, NEW, |_, _| 3);
    let late = suffix(&f);
    let mut touch = barrier(&f, Some(&late));
    touch.close().unwrap();
    decline(&q, &touch, "native queue lost");
    let other = Queue::new(ListType::Direct, "failed interval check").unwrap();
    decline(&other, &touch, "overlap with a failed");
    // A disjoint allocation still works on the independent queue.
    execute(&other, barrier(&f, Some(&f.seed)));
}

pub(super) fn run(q: &Queue) {
    eprintln!("last incoming contact after reader write, possible indirect read, full overwrite");
    reservation(q, true);
    reservation(q, false);
    pending(q);
    failed();
}
