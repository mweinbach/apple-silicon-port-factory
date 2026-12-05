//! Admission, order and lifetime controls.
use super::*;
use objc2_metal::{MTL4CommandBuffer, MTL4CommandEncoder};

fn reject(q: &Queue, mut l: CommandList) {
    l.close().unwrap();
    decline(q, &l, MISSING);
}

fn cut(q: &Queue, src: Size, dst: Size) {
    let f = Images::sized(q, src, dst);
    f.writer(q, 7);
    let fx = temporal::Temporal::new();

    // No split, or an opaque in-place upscale, offers no insertion point.
    for opaque in [false, true] {
        let mut l = begin(&f.a);
        f.reader(&mut l);
        let _scaled = opaque.then(|| fx.encode(&mut l, false));
        f.draw(&mut l, &f.new, 9);
        reject(q, l);
    }

    let mut l = f.start();
    let _first = fx.encode(&mut l, true);
    let second = temporal::Temporal::new();
    let _scaled = second.encode(&mut l, true);
    f.draw(&mut l, &f.new, 9);
    reject(q, l);

    // Moving the possible read into the continuation would put the clear
    // before it. Even another earlier read cannot authorize this order.
    let mut l = f.start();
    let _scaled = fx.encode(&mut l, true);
    f.reader(&mut l);
    f.draw(&mut l, &f.new, 9);
    reject(q, l);

    let mut l = f.start();
    let _scaled = fx.encode(&mut l, true);
    let _later_old = snapshot(&mut l, &f.old, 0x40);
    f.draw(&mut l, &f.new, 9);
    reject(q, l);

    // The returning contact must itself be a qualifying, unpredicated
    // direct draw. A possible write or an ordinary old Load cannot substitute.
    let mut l = f.start();
    let _scaled = fx.encode(&mut l, true);
    let pred = buffer_with_flags(&[1, 0], 0);
    l.set_predication_buffer(IndirectBuffer::new(&pred, 0).unwrap(), 0)
        .unwrap();
    f.draw(&mut l, &f.new, 9);
    reject(q, l);
    let mut l = f.start();
    let _scaled = fx.encode(&mut l, true);
    let _prior = snapshot(&mut l, &f.new, 4);
    f.draw(&mut l, &f.new, 9);
    reject(q, l);

    // The rejected attempts cannot consume stamps or grant either owner.
    let r = f.returning(&fx, 9);
    reject_batch(
        q,
        &r.l,
        &named(&f.a, &f.old),
        "after every earlier placement use",
    );
    reject_batch(q, &named(&f.a, &f.new), &r.l, MISSING);
    let sibling = placed(image(54, [11, 7, 1], RT), Some(&f.new));
    reject_batch(q, &r.l, &named(&f.a, &sibling), "another placement");
    after_feedback(|| q.try_submit(&[&r.l.cb]));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    temporal::Temporal::check(r.scaled);
    assert!(r.mirror.read() == stripes(src, 7, 0x3c00, true));
    assert!(r.output.read() == stripes(dst, 9, 0, false));
}

fn retry_preserves_load(q: &Queue, src: Size, dst: Size) {
    let f = Images::sized(q, src, dst);
    f.writer(q, 7);
    let fx = temporal::Temporal::new();
    let r = f.returning(&fx, 9);
    let warnings = WARNINGS.lock().unwrap().len();

    // The overlap can be staged, then refused by a later list. Check both
    // old storage and the mirror to catch an accidentally submitted prefix.
    reject_batch(
        q,
        &r.l,
        &named(&f.a, &f.old),
        "after every earlier placement use",
    );
    let mut l = begin(&f.a);
    let old = snapshot(&mut l, &f.old, 0x40);
    let mirror = snapshot(&mut l, &f.mirror, 8);
    execute(q, l);
    assert!(old.read() == stripes(src, 7, 0x3c00, false));
    assert!(mirror.read() == fill(&f.mirror, ClearValue::Float([2.; 4])));

    // No re-recording. The actual final SRV is now disjoint. The original
    // Load must preserve every uncovered pixel of the new, defined image.
    let source = placed(f.old.desc, None);
    let mut l = begin(&f.a);
    clear(&mut l, &source, 1.);
    l.barrier_list(&[transition(&source, 4, 0x40)]);
    l.aliasing_barrier(Some(&f.old), Some(&f.new));
    clear(&mut l, &f.new, 4.);
    execute(q, l);
    f.read.srv(0, &source);
    q.try_submit(&[&r.l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    temporal::Temporal::check(r.scaled);
    assert!(r.mirror.read() == stripes(src, 0, 0x3c00, true));
    assert!(r.output.read() == stripes(dst, 9, 0x4400, false));
    assert_eq!(WARNINGS.lock().unwrap().len(), warnings);
}

fn identities(q: &Queue) {
    let fx = temporal::Temporal::new();
    let f = Images::new(q);
    f.writer(q, 7);
    let r = f.returning(&fx, 9);
    // An identical raw slot cannot reconstitute managed view provenance.
    let src = heap::new(1, false, "staging").unwrap();
    let dst = f.read.h.cpu_base;
    unsafe {
        heap::write_srv(src.cpu_base, Some(&f.old), None).unwrap();
        heap::failed_view(dst, false);
        std::ptr::copy_nonoverlapping(src.cpu_base as *const Entry, dst as *mut Entry, 1);
    }
    decline(q, &r.l, "descriptor creation failed");
    unsafe { heap::copy(dst, src.cpu_base, 1) };

    let equivalent = placed(f.new.desc, Some(&f.new));
    decline(q, &r.l, "equivalent placement");
    drop(equivalent);
    decline(q, &r.l, "retired placement");
    drop(f.new);
    decline(q, &r.l, "recorded resource is no longer live");

    let f = Images::new(q);
    f.writer(q, 7);
    let r = f.returning(&fx, 9);
    drop(f.old);
    decline(
        q,
        &r.l,
        "no matching live view for the final descriptor bytes",
    );
}

fn shapes(q: &Queue) {
    for (src, dst) in [
        (OLD, [30, 20, 1]),
        (OLD, [31, 18, 1]),
        (OLD, [30, 19, 1]),
        (OLD, [32, 19, 1]),
        (OLD, OLD),
        (OLD, [40, 18, 1]),
        (OLD, [31, 20, 1]),
    ] {
        let f = Images::sized(q, src, dst);
        f.writer(q, 7);
        f.refused(q, MISSING);
    }
    // Both directions still require the witness when the rounded spans tie.
    let near = [32, 20, 1];
    for (src, dst) in [(OLD, near), (near, OLD)] {
        let f = Images::sized(q, src, dst);
        assert_eq!(
            allocation_info(&f.old.desc).unwrap().0,
            allocation_info(&f.new.desc).unwrap().0
        );
        f.refused(q, NO_WRITE);
        f.writer(q, 7);
        let fx = temporal::Temporal::new();
        let r = f.returning(&fx, 9);
        after_feedback(|| q.try_submit(&[&r.l.cb]));
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        temporal::Temporal::check(r.scaled);
        assert!(r.mirror.read() == stripes(src, 7, 0x3c00, true));
        assert!(r.output.read() == stripes(dst, 9, 0, false));
    }
}

fn same_owner(q: &Queue) {
    let f = Images::new(q);
    f.writer(q, 7);
    let warnings = WARNINGS.lock().unwrap().len();
    let mut l = f.start();
    let fx = temporal::Temporal::new();
    let scaled = fx.encode(&mut l, true);
    l.barrier_list(&[transition(&f.old, 0x40, 4)]);
    f.draw(&mut l, &f.old, 1);
    let output = snapshot(&mut l, &f.old, 4);
    let mirror = snapshot(&mut l, &f.mirror, 8);
    execute(q, l);
    temporal::Temporal::check(scaled);
    assert!(mirror.read() == stripes(OLD, 7, 0x3c00, true));
    assert!(output.read() == stripes(OLD, 7, 0x3c00, false));
    assert_eq!(WARNINGS.lock().unwrap().len(), warnings);
}

fn alternate(q: &Queue) {
    let mut f = Images::new(q);
    f.writer(q, 11);
    // Reuse the exact same two registrations, including across shrink.
    for (i, (src, dst)) in [(OLD, NEW), (NEW, OLD), (OLD, NEW)].into_iter().enumerate() {
        if i != 0 {
            std::mem::swap(&mut f.old, &mut f.new);
            f.mirror = placed(image(10, src, RT | UAV), None);
            f.read.srv(0, &f.old);
            f.read.uav(1, &f.mirror);
            write(&f.args, &src);
            let mut l = begin(&f.a);
            clear(&mut l, &f.mirror, 2.);
            l.barrier_list(&[transition(&f.mirror, 4, 8), transition(&f.old, 4, 0x40)]);
            execute(q, l);
            // The last draw wrote real red, but that same Execute also
            // contacted the other owner. Only a subsequent write qualifies.
            f.refused(q, NO_WRITE);
            let mut l = begin(&f.a);
            l.barrier_list(&[transition(&f.old, 0x40, 4)]);
            f.draw(&mut l, &f.old, 11);
            l.barrier_list(&[transition(&f.old, 4, 0x40)]);
            execute(q, l);
        }
        let mut l = f.start();
        l.barrier_list(&[transition(&f.old, 0x40, 4)]);
        let fx = temporal::Temporal::new();
        let scaled = fx.encode(&mut l, true);
        f.draw(&mut l, &f.new, 9);
        let output = snapshot(&mut l, &f.new, 4);
        let mirror = snapshot(&mut l, &f.mirror, 8);
        l.close().unwrap();
        after_feedback(|| q.try_submit(&[&l.cb]));
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        temporal::Temporal::check(scaled);
        let right = if i == 0 { 0x3c00 } else { 0 };
        assert!(mirror.read() == stripes(src, 11, right, true));
        assert!(output.read() == stripes(dst, 9, 0, false));
    }
}

// A shifted placement wholly inside the larger owner's exclusive suffix.
fn tail(f: &Images) -> Box<Resource> {
    let bytes = |r: &Resource| allocation_info(&r.desc).unwrap().0;
    let (small, large) = if bytes(&f.new) < bytes(&f.old) {
        (&f.new, &f.old)
    } else {
        (&f.old, &f.new)
    };
    assert!(2 * bytes(small) <= bytes(large));
    Box::new(
        Resource::new_placed_default(
            large.placed_in.as_ref().unwrap(),
            bytes(small),
            &small.desc,
            "protected suffix",
        )
        .unwrap(),
    )
}

fn occupied_tail(q: &Queue) {
    let f = Images::sized(q, NEW, OLD);
    f.writer(q, 7);
    let fx = temporal::Temporal::new();
    let r = f.returning(&fx, 9);
    let tail = tail(&f);
    // Even if no command mentions this shifted live placement, the
    // publication check must walk beyond the smaller allocation.
    decline(q, &r.l, "protected render range");
    reject_batch(q, &r.l, &named(&f.a, &tail), "another placement");
    // Ordinary interval tracking must independently refuse an actual
    // conflicting access after the provisional switch.
    let mut touch = begin(&f.a);
    clear(&mut touch, &tail, 1.);
    touch.close().unwrap();
    reject_batch(q, &r.l, &touch, MISSING);
}

fn queues(q: &Queue, other: &Queue, src: Size, dst: Size) {
    let fx = temporal::Temporal::new();
    let f = Images::sized(q, src, dst);
    f.writer(q, 7);
    let r = f.returning(&fx, 9);
    decline(other, &r.l, "ordered contacts on this queue");
    other.try_submit(&[&named(&f.a, &f.old).cb]).unwrap();
    other.wait_idle();
    assert_eq!(other.take_submission_error(), None);
    decline(q, &r.l, "ordered contacts on this queue");

    let f = Images::sized(q, src, dst);
    f.writer(q, 7);
    let r = f.returning(&fx, 9);
    let idle = placed(image(54, [11, 7, 1], RT), Some(&f.new));
    let gate = Gate::hold(q);
    q.try_submit(&[&named(&f.a, &idle).cb]).unwrap();
    decline(q, &r.l, "pending placement use");
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);

    let gate = Gate::hold(q);
    after_feedback(|| q.try_submit(&[&r.l.cb]));
    let late = tail(&f);
    decline(other, &named(&f.a, &late), "unordered submission");
    // Drop the recording, registrations, allocator and idle sibling while
    // blocked. The private clear and its resources must live through use.
    drop((r.l, f, idle));
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    temporal::Temporal::check(r.scaled);
    assert!(r.mirror.read() == stripes(src, 7, 0x3c00, true));
    assert!(r.output.read() == stripes(dst, 9, 0, false));
}

fn quarantine(other: &Queue, src: Size, dst: Size) {
    // A later list fails a real ordered GPU report after successful physical
    // execution. No queue may then reuse any of the protected interval.
    let q = Queue::new(ListType::Direct, "failed ordered Load report").unwrap();
    let f = Images::sized(&q, src, dst);
    f.writer(&q, 7);
    let fx = temporal::Temporal::new();
    let r = f.returning(&fx, 9);
    crate::mip::reject_with(&q, |fault| {
        after_feedback(|| q.try_submit(&[&r.l.cb, &fault.cb]))
    });
    temporal::Temporal::check(r.scaled);
    assert!(r.mirror.read() == stripes(src, 7, 0x3c00, true));
    assert!(r.output.read() == stripes(dst, 9, 0, false));
    let suffix = tail(&f);
    for resource in [&f.old, &f.new, &suffix] {
        decline(&q, &named(&f.a, resource), "failed protected placement");
        decline(other, &named(&f.a, resource), "failed protected placement");
    }
}

fn gap(q: &Queue) {
    let f = Images::new(q);
    f.writer(q, 7);
    let fx = temporal::Temporal::new();
    let r = f.returning(&fx, 9);
    // Real work with no attached placement record. Completion and a new
    // writer cannot reconstruct a missing interval in an existing history.
    let d = &d3d12_metal::metal::device().unwrap().dev;
    let allocator = d.newCommandAllocator().unwrap();
    let cb = d.newCommandBuffer().unwrap();
    cb.beginCommandBufferWithAllocator(&allocator);
    cb.computeCommandEncoder().unwrap().endEncoding();
    cb.endCommandBuffer();
    q.try_submit(&[&cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    decline(q, &r.l, "ordered contacts on this queue");
    let mut l = begin(&f.a);
    l.barrier_list(&[transition(&f.old, 0x40, 4)]);
    f.draw(&mut l, &f.old, 1);
    l.barrier_list(&[transition(&f.old, 4, 0x40)]);
    execute(q, l);
    decline(q, &r.l, "ordered contacts on this queue");
}

#[test]
fn ordered_render_load_admission() {
    if !supported() {
        return;
    }
    cached_images(
        "handoff::clear_growth::render_load::order::ordered_render_load_admission",
        |q| {
            let other = Queue::new(ListType::Direct, "foreign render queue").unwrap();
            for (src, dst) in RESIZES {
                cut(q, src, dst);
                retry_preserves_load(q, src, dst);
                queues(q, &other, src, dst);
                quarantine(&other, src, dst);
            }
            occupied_tail(q);
            alternate(q);
            identities(q);
            shapes(q);
            same_owner(q);
            gap(q);
        },
    );
}
