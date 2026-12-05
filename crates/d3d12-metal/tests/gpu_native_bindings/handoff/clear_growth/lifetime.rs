use super::*;

pub(super) fn named(a: &CommandAllocator, r: &Resource) -> CommandList {
    let mut l = begin(a);
    l.aliasing_barrier(None, Some(r));
    l.close().unwrap();
    l
}

pub(super) fn at(parent: &Resource, offset: u64, d: ResourceDesc) -> Box<Resource> {
    Box::new(
        Resource::new_placed_default(parent.placed_in.as_ref().unwrap(), offset, &d, "alias")
            .unwrap(),
    )
}

fn shapes(q: &Queue) {
    // Neither crossing dimensions nor a different format are a resize.
    let f = Case::sized(q, 26, [121, 35, 1], [110, 67, 1]);
    let mut l = f.pair();
    l.close().unwrap();
    decline(q, &l, "two retained private native images");
    let new = placed(image(10, NEW, RT | UAV), None);
    let old = placed(image(26, OLD, RT | UAV), Some(&new));
    let f = Case::on(q, old, new);
    publish(&f.gpu, &f.new);
    let mut l = f.pair();
    l.close().unwrap();
    decline(q, &l, "two retained private native images");

    // A shifted prefix inside the new interval still overlaps, but has
    // no authority. At the same nonzero base, equal rounded sizes work.
    let large = placed(image(10, NEW, RT | UAV), None);
    let old = at(&large, 65536, image(10, OLD, RT | UAV));
    let f = Case::on(q, old, large);
    publish(&f.gpu, &f.new);
    let mut l = f.pair();
    l.close().unwrap();
    decline(q, &l, MISSING);

    let small = f.old.desc;
    let taller = ResourceDesc {
        Height: small.Height + 1,
        ..small
    };
    assert_eq!(
        allocation_info(&small).unwrap(),
        allocation_info(&taller).unwrap()
    );
    let old = at(&f.new, 65536, small);
    let new = at(&f.new, 65536, taller);
    let g = Case::on(q, old, new);
    publish(&g.gpu, &g.new);
    let mut l = g.pair();
    let read = snapshot(&mut l, &g.new, 8);
    execute(q, l);
    assert!(read.read() == fill(&g.new, UINT));
}

fn growth(q: &Queue, other: &Queue) {
    let f = Case::new(q, 10);
    publish(&f.gpu, &f.new);
    let mut l = f.pair();
    let read = snapshot(&mut l, &f.new, 8);
    l.close().unwrap();
    let alias = || placed(f.new.desc, Some(&f.new));
    let shifted = at(&f.new, allocation_info(&f.old.desc).unwrap().0, f.old.desc);
    decline(q, &l, "growing image extension");
    drop(shifted);
    let unknown = placed(
        ResourceDesc {
            Format: 16,
            ..f.new.desc
        },
        Some(&f.new),
    );
    decline(q, &l, "idle history");
    drop(unknown);
    let foreign = alias();
    other.try_submit(&[&named(&f.a, &foreign).cb]).unwrap();
    other.wait_idle();
    assert_eq!(other.take_submission_error(), None);
    decline(q, &l, "idle history");
    drop(foreign);

    // Pending incoming and third owners on this queue still conflict.
    // A retired registration cannot hide bytes in use by the GPU.
    let third = alias();
    let unused = alias();
    let prior = alias();
    reject_batch(q, &l, &named(&f.a, &prior), "another placement");
    let gate = Gate::hold(q);
    q.try_submit(&[&named(&f.a, &third).cb]).unwrap();
    decline(q, &l, "pending placement use");
    drop(third);
    decline(q, &l, "pending placement use");
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    let gate = Gate::hold(q);
    q.try_submit(&[&named(&f.a, &f.new).cb]).unwrap();
    decline(q, &l, "pending placement use");
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);

    // Both an untouched sibling and an ordered, idle sibling can stay
    // live. A prior use of the actual reader on this queue is ordered.
    q.try_submit(&[&named(&f.a, &prior).cb]).unwrap();
    q.wait_idle();
    let gate = Gate::hold(q);
    q.try_submit(&[&named(&f.a, &f.old).cb]).unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    drop((l, f, prior));
    let late = placed(unused.desc, Some(&unused));
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    decline(other, &named(&a, &late), "unordered submission");
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert!(read.read() == fill(&unused, UINT));
}

fn suffix(q: &Queue, other: &Queue) {
    let f = Case::sized(q, 26, NEW, OLD);
    let mut l = CommandList::new_for_queue(ListType::Direct).unwrap();
    l.begin(&f.a).unwrap();
    f.reader(&mut l);
    f.clear(&mut l);
    // The write belongs to the prefix. Its own successful completion,
    // even followed by a good companion and continuation, is insufficient.
    let fx = temporal::supported().then(temporal::Temporal::new);
    let scaled = fx.as_ref().map(|t| t.encode(&mut l, true));
    let read = snapshot(&mut l, &f.new, 4);
    l.close().unwrap();
    let tail = at(&f.old, allocation_info(&f.new.desc).unwrap().0, f.new.desc);
    reject_batch(q, &l, &named(&f.a, &tail), "another placement");
    let mut touch = begin(&f.a);
    let v = TargetView::rtv(&tail, None).unwrap();
    unsafe { touch.clear_rtv(&v, COLOR, &[]).unwrap() };
    touch.close().unwrap();
    reject_batch(q, &l, &touch, MISSING);

    let gate = Gate::hold(q);
    q.try_submit(&[&named(&f.a, &tail).cb]).unwrap();
    decline(q, &l, "pending placement use");
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);

    // Real Metal work succeeds, but the following list fails its ordered
    // GPU report. No queue may reuse even the portion outside the clear.
    crate::mip::reject_after(q, &l);
    assert!(read.read() == fill(&f.new, ClearValue::Float(COLOR)));
    if let Some(t) = scaled {
        temporal::Temporal::check(t);
    }
    let late = placed(f.new.desc, Some(&f.old));
    for r in [&late, &tail] {
        decline(other, &named(&f.a, r), "failed protected placement");
    }
}

fn retired(q: &Queue) {
    for drop_target in [true, false] {
        let f = Case::new(q, 10);
        publish(&f.gpu, &f.new);
        let mut l = f.pair();
        l.close().unwrap();
        if drop_target {
            drop(f.new);
            decline(q, &l, "recorded resource is no longer live");
        } else {
            drop(f.gpu);
            decline(q, &l, "matching final handles");
        }
    }
}

fn foreign(q: &Queue, other: &Queue) {
    let f = Case::new(q, 10);
    publish(&f.gpu, &f.new);
    other.try_submit(&[&named(&f.a, &f.new).cb]).unwrap();
    other.wait_idle();
    assert_eq!(other.take_submission_error(), None);
    let mut l = f.pair();
    l.close().unwrap();
    decline(q, &l, "ordered contacts on this queue");
    // A real named barrier still works after the foreign queue is idle.
    let mut l = begin(&f.a);
    f.reader(&mut l);
    l.aliasing_barrier(Some(&f.old), Some(&f.new));
    f.clear(&mut l);
    let read = snapshot(&mut l, &f.new, 8);
    execute(q, l);
    assert!(read.read() == fill(&f.new, UINT));
}

pub(super) fn run(q: &Queue) {
    shapes(q);
    retired(q);
    let other = Queue::new(ListType::Direct, "foreign placement").unwrap();
    foreign(q, &other);
    growth(q, &other);
    let fault = Queue::new(ListType::Direct, "failed clear report").unwrap();
    suffix(&fault, &other);
}
