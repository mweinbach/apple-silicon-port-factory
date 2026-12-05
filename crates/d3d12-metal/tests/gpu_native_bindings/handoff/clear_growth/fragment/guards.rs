use super::super::{
    guards::reject,
    lifetime::{at, named},
};
use super::*;

// An ordinary raw heap may read a still-live view. It has no managed
// descriptor write with which to justify changing owners.
fn raw(q: &Queue) {
    let mut f = Draws::new(q, false);
    let raw = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 1, true, "untracked copy").unwrap();
    let src = std::mem::replace(&mut f.h, raw);
    put(&f.h, 0, unsafe {
        (src.cpu_base as *const Entry).read_unaligned()
    });
    reject(q, f.pair(), MISSING);
    let mut l = begin(&f.a);
    f.draw(&mut l, false, false);
    l.aliasing_barrier(Some(&f.old), Some(&f.new));
    clear(&mut l, &f.new, COLOR);
    let visible = snapshot(&mut l, &f.output, 4);
    execute(q, l);
    assert!(visible.read() == input(&f.old));
}

// Every retry uses the final write, even if an earlier attempt got as
// far as a provisional switch. A disjoint read needs no exception.
fn final_slot(q: &Queue) {
    let f = Draws::new(q, false);
    let mut l = f.pair();
    let visible = snapshot(&mut l, &f.output, 4);
    let written = snapshot(&mut l, &f.new, 4);
    l.close().unwrap();
    f.bind(0, &f.output);
    decline(q, &l, "incompatible overlapping texture");
    let twin = placed(f.new.desc, Some(&f.new));
    f.bind(0, &twin);
    decline(q, &l, MISSING);
    twin.retire_native_access();
    decline(q, &l, "released before submission");
    let other = placed(f.old.desc, None);
    let mut init = begin(&f.a);
    clear(&mut init, &other, [1.; 4]);
    init.barrier_list(&[transition(&other, 4, 0x80)]);
    execute(q, init);
    f.bind(0, &other);
    let before = WARNINGS.lock().unwrap().len();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(WARNINGS.lock().unwrap().len(), before);
    assert!(visible.read() == fill(&other, ClearValue::Float([1.; 4])));
    assert!(written.read() == fill(&f.new, ClearValue::Float(COLOR)));
}

fn requests(q: &Queue) {
    let f = Draws::new(q, false);
    let full = Rect {
        left: 0,
        top: 0,
        right: NEW[0] as i32,
        bottom: NEW[1] as i32,
    };
    let pred = buffer_with_flags(&[1, 0], 0);
    for (rect, bits, conditional, exact) in [
        (Some(Rect { top: 1, ..full }), COLOR, false, true),
        (Some(full), COLOR, false, true),
        (None, COLOR, true, true),
        (None, COLOR, false, false),
        (None, [f32::from_bits(1); 4], false, true),
        (None, [f32::NAN; 4], false, true),
    ] {
        let mut l = begin(&f.a);
        f.draw(&mut l, false, false);
        if conditional {
            l.set_predication_buffer(IndirectBuffer::new(&pred, 0).unwrap(), 0)
                .unwrap();
        }
        let mut v = TargetView::rtv(&f.new, None).unwrap();
        if !exact {
            v.invalidate_clear_proof();
        }
        unsafe {
            l.clear_rtv(&v, bits, rect.as_slice()).unwrap();
        }
        reject(q, l, MISSING);
    }

    // A predicated draw takes the indirect path, even when its predicate
    // would pass. No earlier eligible read may survive it.
    let mut l = begin(&f.a);
    f.draw(&mut l, false, false);
    l.set_predication_buffer(IndirectBuffer::new(&pred, 0).unwrap(), 0)
        .unwrap();
    f.draw(&mut l, false, false);
    l.set_predication(None);
    clear(&mut l, &f.new, COLOR);
    reject(q, l, MISSING);
}

// t0 and t1 both name the same placement. Retarget only t1 and retry the
// same recording to distinguish duplicate use from a multi-texture shader.
fn siblings(q: &Queue) {
    let mut f = Draws::new(q, false);
    f.p = pipeline(true);
    let other = placed(f.old.desc, None);
    let mut init = begin(&f.a);
    clear(&mut init, &other, [2.; 4]);
    init.barrier_list(&[transition(&other, 4, 0x80)]);
    execute(q, init);
    let mut l = f.pair();
    let visible = snapshot(&mut l, &f.output, 4);
    let written = snapshot(&mut l, &f.new, 4);
    l.close().unwrap();
    decline(q, &l, MISSING);
    f.bind(1, &other);
    let before = WARNINGS.lock().unwrap().len();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    // pairs returns t0.ra followed by t1.ra. Packed RGB samples have A=1.
    assert!(visible.read() == fill(&f.output, ClearValue::Float([4., 1., 2., 1.])));
    assert!(written.read() == fill(&f.new, ClearValue::Float(COLOR)));
    let warnings = WARNINGS.lock().unwrap();
    assert_eq!(warnings.len(), before + 1);
    assert!(warnings[before].contains("possible fragment SRV read t0 space 0"));
}

fn placement(q: &Queue) {
    let f = Draws::new(q, true);
    for (offset, format, size) in [(65536, 26, OLD), (0, 26, [51, NEW[1] + 1, 1]), (0, 10, OLD)] {
        let target = at(&f.old, offset, image(format, size, RT | UAV));
        let mut l = begin(&f.a);
        f.draw(&mut l, false, false);
        clear(&mut l, &target, COLOR);
        reject(q, l, MISSING);
    }
}

fn order(q: &Queue) {
    let f = Draws::new(q, false);
    let disjoint = Draws::new(q, false);
    let unrelated = placed(f.new.desc, None);
    // Each list independently records a candidate at the same ordinal
    // and an ordered clear. Only the first list can see the old placement.
    let mut a = begin(&f.a);
    f.draw(&mut a, false, false);
    clear(&mut a, &unrelated, COLOR);
    a.close().unwrap();
    let mut b = begin(&disjoint.a);
    disjoint.draw(&mut b, false, false);
    clear(&mut b, &f.new, COLOR);
    b.close().unwrap();
    reject_batch(q, &a, &b, MISSING);

    let mut l = begin(&f.a);
    f.draw(&mut l, false, false);
    l.aliasing_barrier(Some(&f.old), Some(&f.output));
    clear(&mut l, &f.new, COLOR);
    reject(q, l, MISSING);

    let mut l = begin(&f.a);
    f.draw(&mut l, false, false);
    let _later = snapshot(&mut l, &f.old, 0x80);
    clear(&mut l, &f.new, COLOR);
    reject(q, l, MISSING);

    // A named grant legitimately activates old, but new is no longer
    // making its first contact at the second clear.
    let mut l = begin(&f.a);
    clear(&mut l, &f.new, COLOR);
    l.aliasing_barrier(Some(&f.new), Some(&f.old));
    f.draw(&mut l, false, false);
    clear(&mut l, &f.new, COLOR);
    reject(q, l, MISSING);

    let mut l = f.pair();
    f.draw(&mut l, false, false);
    reject(q, l, MISSING);

    if temporal::supported() {
        // A scaler without the ordered classic split ends the window.
        let fx = temporal::Temporal::new();
        let mut l = begin(&f.a);
        f.draw(&mut l, false, false);
        let _unused = fx.encode(&mut l, false);
        clear(&mut l, &f.new, COLOR);
        reject(q, l, MISSING);
    }
}

// The whole physical interval stays protected through queue diagnosis.
// An untouched suffix cannot become available on a failed report.
fn lifetime(q: &Queue) {
    let other = Queue::new(ListType::Direct, "other fragment queue").unwrap();
    let f = Draws::new(q, false);
    let mut l = f.pair();
    l.close().unwrap();
    let extension = at(&f.new, allocation_info(&f.old.desc).unwrap().0, f.old.desc);
    decline(q, &l, "growing image extension");
    drop(extension);
    let idle = placed(f.new.desc, Some(&f.new));
    reject_batch(q, &l, &named(&f.a, &idle), "another placement");
    let gate = Gate::hold(q);
    q.try_submit(&[&named(&f.a, &idle).cb]).unwrap();
    decline(q, &l, "pending placement use");
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);

    let gate = Gate::hold(q);
    q.try_submit(&[&l.cb]).unwrap();
    let late = placed(f.old.desc, Some(&f.new));
    decline(&other, &named(&f.a, &late), "unordered submission");
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);

    let f = Draws::new(q, false);
    let mut l = f.pair();
    l.close().unwrap();
    other.try_submit(&[&named(&f.a, &f.new).cb]).unwrap();
    other.wait_idle();
    assert_eq!(other.take_submission_error(), None);
    decline(q, &l, "ordered contacts on this queue");
    drop(f.new);
    decline(q, &l, "recorded resource is no longer live");

    let f = Draws::new(q, true);
    let mut l = f.pair();
    let written = snapshot(&mut l, &f.new, 4);
    l.close().unwrap();
    let tail = at(&f.old, allocation_info(&f.new.desc).unwrap().0, f.new.desc);
    let mut touch = begin(&f.a);
    clear(&mut touch, &tail, COLOR);
    touch.close().unwrap();
    reject_batch(q, &l, &touch, MISSING);
    reject_batch(q, &l, &named(&f.a, &tail), "another placement");
    crate::mip::reject_after(q, &l);
    assert!(written.read() == fill(&f.new, ClearValue::Float(COLOR)));
    for r in [&f.new, &tail] {
        decline(&other, &named(&f.a, r), "failed protected placement");
    }
}

pub(super) fn run(q: &Queue) {
    raw(q);
    final_slot(q);
    requests(q);
    siblings(q);
    placement(q);
    order(q);
    lifetime(q);
}
