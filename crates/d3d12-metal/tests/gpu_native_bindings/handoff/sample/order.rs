//! Exercise the opposite order. The incoming placement was cleared last,
//! so the possible reader's contents have no defined oracle. Keep that
//! indirect dispatch empty and verify every intermediate and final texel.
use super::*;
use d3d12_metal::metal::cmdlist::TargetView;

#[path = "growth.rs"]
mod growth;
#[path = "sibling.rs"]
mod sibling;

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
    cleared(q, OLD, NEW)
}

fn cleared(q: &Queue, old_size: [u32; 3], new_size: [u32; 3]) -> Case {
    let f = Case::sized(q, old_size, new_size);
    let (old, a) = clear(&f, &f.old, 8, 0x40);
    let (new, b) = clear(&f, &f.new, 0x400, 0x400);
    q.try_submit(&[&old.cb]).unwrap();
    q.wait_idle();
    q.try_submit(&[&new.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    half(&a, old_size);
    half(&b, new_size);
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
    f.store(&mut l, &f.copy, grid(f.new_size));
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

// This placement starts in the suffix of the larger of the two images.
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

// A real placed access between two wildcard barriers remains visible
// to other queues. The backing heap decides whether it overlaps.
fn copy_between_barriers(
    a: &CommandAllocator,
    dst: &Resource,
) -> (CommandList, Transfer, Transfer) {
    let mut l = CommandList::new(ListType::Copy).unwrap();
    l.begin(a).unwrap();
    l.aliasing_barrier(None, None);
    let src = Transfer::upload(&mut l, dst, &pixels([37, 21, 1], |_, _| 6));
    l.barrier_list(&[transition(dst, 0x400, 0x800)]);
    let out = Transfer::download(&mut l, dst);
    l.aliasing_barrier(None, None);
    l.close().unwrap();
    (l, src, out)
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
    let unrelated = placed(image(10, [37, 21, 1], RT | UAV), None);
    let (independent, _src, out) = copy_between_barriers(&allocator, &unrelated);
    copy.try_submit(&[&independent.cb]).unwrap();
    let gate = Gate::hold(q);
    after_feedback(|| q.try_submit(&[&l.cb]));
    let late = suffix(&f);
    if !explicit {
        let (overlap, _src, _out) = copy_between_barriers(&allocator, &late);
        decline(&copy, &overlap, RESERVED);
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
    check(&out, [37, 21, 1], |_, _| 6);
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

fn failed(old_size: [u32; 3], new_size: [u32; 3]) {
    let q = Queue::new(ListType::Direct, "failed sampled overwrite").unwrap();
    let f = cleared(&q, old_size, new_size);
    let (l, mid, dst) = pair(&f, false);
    // The bytes reached the GPU, but another report in the same Execute
    // failed. Consuming the diagnostic cannot make that execution valid.
    crate::mip::reject_with(&q, |fault| {
        after_feedback(|| q.try_submit(&[&l.cb, &fault.cb]));
    });
    check(&mid, INPUT, |_, _| 3);
    check(&dst, new_size, |_, _| 3);
    let late = suffix(&f);
    let mut touch = barrier(&f, Some(&late));
    touch.close().unwrap();
    decline(&q, &touch, "native queue lost");
    let other = Queue::new(ListType::Direct, "failed interval check").unwrap();
    decline(&other, &touch, "overlap with a failed");
    // A disjoint allocation still works on the independent queue.
    execute(&other, barrier(&f, Some(&f.seed)));
}

// Race a real, overlapping third allocation against the whole handoff.
// Both queues wait until both admissions have returned. Even if the clear
// wins, no partial admission or stale argument may reach the device.
fn concurrent(q: &Queue) {
    let other = Queue::new(ListType::Direct, "competing suffix clear").unwrap();
    let f = setup(q);
    let (l, mid, dst) = pair(&f, false);
    let tail = suffix(&f);
    let mut clear = begin(&f.a);
    unsafe {
        clear
            .clear_rtv(&TargetView::rtv(&tail, None).unwrap(), [0.5; 4], &[])
            .unwrap();
    }
    let actual = snapshot(&mut clear, &tail, 4);
    clear.close().unwrap();
    let a = Gate::hold(q);
    let b = Gate::hold(&other);
    fn submit(
        q: &Queue,
        l: CommandList,
        start: &std::sync::Barrier,
        retry_feedback: bool,
    ) -> Result<u64, String> {
        start.wait();
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match q.try_submit(&[&l.cb]) {
                Err(e) if retry_feedback && e.contains(NO_WRITE) && Instant::now() < end => {
                    std::thread::yield_now()
                }
                result => return result,
            }
        }
    }
    let start = std::sync::Barrier::new(2);
    let (transfer, rival) = std::thread::scope(|scope| {
        let transfer = scope.spawn(|| submit(q, l, &start, true));
        let rival = scope.spawn(|| submit(&other, clear, &start, false));
        (transfer.join().unwrap(), rival.join().unwrap())
    });
    drop((a, b));
    q.wait_idle();
    other.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(other.take_submission_error(), None);
    match (transfer, rival) {
        (Ok(_), Err(e)) => {
            assert!(e.contains(RESERVED), "{e}");
            check(&mid, INPUT, |_, _| 3);
            check(&dst, NEW, |_, _| 3);
        }
        (Err(e), Ok(_)) => {
            assert!(e.contains(RESERVED), "{e}");
            half(&actual, [37, 21, 1]);
        }
        result => panic!("expected exactly one admission, got {result:?}"),
    }
}

fn expiration(q: &Queue) {
    let f = setup(q);
    super::refusal(q, &f, false);
    let (l, _mid, _dst) = pair(&f, false);

    // An empty, unrecorded list prevents proving the complete Execute.
    let mut blank = begin(&f.a);
    blank.close().unwrap();
    let err = q.try_submit(&[&l.cb, &blank.cb]).unwrap_err();
    assert!(err.contains("fully tracked"), "{err}");

    // This named endpoint is outside the new prefix, but still breaks
    // the reader's intact interval. Naming the new owner before either
    // dispatch also loses the first-contact property.
    let tail = suffix(&f);
    let mut split = begin(&f.a);
    f.read(&mut split, false);
    split.aliasing_barrier(Some(&tail), None);
    f.store(&mut split, &f.copy, grid(NEW));
    split.close().unwrap();
    decline(q, &split, MISSING);
    let mut seen = barrier(&f, Some(&f.new));
    f.read(&mut seen, false);
    f.store(&mut seen, &f.copy, grid(NEW));
    seen.close().unwrap();
    decline(q, &seen, "first use");

    // A named contact on the reader expires its earlier receipt in this
    // order. An even newer incoming contact cannot resurrect it.
    execute(q, barrier(&f, Some(&f.old)));
    execute(q, barrier(&f, Some(&f.new)));
    decline(q, &l, NO_WRITE);

    let f = setup(q);
    let (l, _mid, _dst) = pair(&f, false);
    let other = Queue::new(ListType::Direct, "foreign prior contact").unwrap();
    execute(&other, barrier(&f, Some(&f.new)));
    execute(q, barrier(&f, Some(&f.new)));
    decline(q, &l, NO_WRITE);

    let f = setup(q);
    let (l, _mid, _dst) = pair(&f, false);
    f.old.retire_native_access();
    let replacement = placed(f.old.desc, Some(&f.new));
    f.reader.srv(0, &replacement);
    // A fresh same-size alias cannot borrow the released generation's write.
    decline(q, &l, NO_WRITE);
}

fn unconfirmed(q: &Queue, f: &Case, failed_report: bool, reason: &str) {
    let (old, a) = clear(f, &f.old, 8, 0x40);
    if failed_report {
        crate::mip::reject_after(q, &old);
    } else {
        let mut blank = begin(&f.a);
        blank.close().unwrap();
        q.try_submit(&[&old.cb, &blank.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
    }
    half(&a, f.old_size);
    let (new, b) = clear(f, &f.new, 0x400, 0x400);
    q.try_submit(&[&new.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    half(&b, f.new_size);
    let (l, _mid, _dst) = pair(f, false);
    decline(q, &l, reason);
}

pub(super) fn run(q: &Queue) {
    eprintln!("last incoming contact after reader write, possible indirect read, full overwrite");
    reservation(q, true);
    reservation(q, false);
    pending(q);
    expiration(q);
    concurrent(q);
    for failed_report in [false, true] {
        unconfirmed(q, &Case::new(q), failed_report, NO_WRITE);
    }
    failed(OLD, NEW);
    growth::run(q);
    sibling::run(q);
}
