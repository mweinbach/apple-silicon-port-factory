//! Grow, then return to the same smaller allocation. The second producer
//! transposes a corner of the large image into an independently seeded
//! intermediate. No result can be supplied by stale small-image bytes.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Explicit,
    Return,
    Deny,
}

pub(super) fn run() {
    for mode in [Mode::Explicit, Mode::Return, Mode::Deny] {
        round_trip(mode);
    }
}

fn round_trip(mode: Mode) {
    let q = &Queue::new(ListType::Direct, "return to smaller volume").unwrap();
    let p = Pair::new(q);
    let f = &p.f;
    let (small, large) = (&*f.old, &*f.dst);
    let mut l = p.pair();
    let grown = snapshot(&mut l, large, 8);
    execute(q, l);
    same(&grown, &p.expected);

    // The larger write invalidated the smaller view. This observation is
    // only a baseline for checking physical noninterference on denial.
    let mut l = begin(&f.a);
    let baseline = Transfer::download(&mut l, small);
    let mid = placed(small.desc, None);
    let mut expected = 0x740e01c0u32
        .to_le_bytes()
        .repeat(SMALL.iter().product::<u32>() as usize);
    let _upload = Transfer::upload(&mut l, &mid, &expected);
    l.barrier_list(&[transition(&mid, 0x400, 8), transition(large, 8, 0x840)]);
    execute(q, l);
    let first = Dispatch::new(PERMUTED, &[large], &[&mid], None);
    let last = Dispatch::new(SHIFT, &[&mid], &[small], Some(&f.cb));
    let pair = |last: &Dispatch, grid| {
        let mut l = begin(&f.a);
        first.run(&mut l, [20, 17, 17]);
        if mode == Mode::Explicit {
            l.aliasing_barrier(Some(large), Some(small));
        }
        l.barrier_list(&[transition(&mid, 8, 0x40), transition(small, 0x840, 8)]);
        last.run(&mut l, grid);
        l
    };
    let full = [20, 17, 32];
    if mode == Mode::Return {
        let conditional = Dispatch::new(CONDITIONAL, &[&mid], &[small], None);
        let mut partial = pair(&conditional, full);
        partial.close().unwrap();
        decline(q, &partial, MISSING);
        let mut short = pair(&last, [20, 17, 31]);
        short.close().unwrap();
        decline(q, &short, "does not cover");
    }
    let mut l = pair(&last, full);
    let src = snapshot(&mut l, &mid, 0x40);
    let dst = snapshot(&mut l, small, 8);
    let old = (mode == Mode::Deny).then(|| {
        l.aliasing_barrier(Some(small), Some(large));
        Transfer::download(&mut l, large)
    });
    l.close().unwrap();

    let n = WARNINGS.lock().unwrap().len();
    let tail = p.tail();
    let suffix = (mode == Mode::Return).then(|| {
        // A pending third use of just the suffix still matters, even
        // on this queue and after its public handle has retired.
        let gate = Gate::hold(q);
        let previous = p.tail();
        let touch = contact(&f.a, &previous);
        q.try_submit(&[&touch.cb]).unwrap();
        drop((touch, previous));
        decline(q, &l, "pending placement use");
        drop(gate);
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);

        // Only the old owner can grant the still occupied suffix. A bad
        // later list must leave the pair retryable and publish no warning.
        let mut wrong = begin(&f.a);
        wrong.aliasing_barrier(Some(small), Some(&tail));
        let _bad = Transfer::download(&mut wrong, &tail);
        wrong.close().unwrap();
        assert!(q
            .try_submit(&[&l.cb, &wrong.cb])
            .unwrap_err()
            .contains(MISSING));
        assert_eq!(WARNINGS.lock().unwrap().len(), n);
        let mut grant = begin(&f.a);
        grant.aliasing_barrier(Some(large), Some(&tail));
        let upload = Transfer::upload(&mut grant, &tail, &texels([4; 3], false));
        grant.barrier_list(&[transition(&tail, 0x400, 0x800)]);
        let got = Transfer::download(&mut grant, &tail);
        grant.close().unwrap();
        (grant, upload, got)
    });
    write(&f.cb, &[0, 0, 0, 0, u32::from(mode == Mode::Return)]);
    let other = Queue::new(ListType::Direct, "return suffix contact").unwrap();
    let gate = Gate::hold(q);
    if let Some((grant, _, _)) = &suffix {
        // No extension is acquired on a return. A prior use of the exact
        // smaller owner can still be pending if already enqueued here.
        let previous = contact(&f.a, small);
        q.try_submit(&[&previous.cb]).unwrap();
        q.try_submit(&[&l.cb, &grant.cb]).unwrap();
    } else {
        q.try_submit(&[&l.cb]).unwrap();
    }
    if mode != Mode::Explicit {
        // The denial variant never names the tail in the protected batch.
        // A distinct late suffix owner must still be excluded.
        let late = p.tail();
        decline(&other, &contact(&f.a, &late), "unordered submission");
    }
    write(&f.cb, &[0, 0, 0, 0, u32::from(mode == Mode::Deny)]);
    drop(gate);
    q.wait_idle();
    assert_eq!(
        WARNINGS.lock().unwrap()[n..]
            .iter()
            .any(|s| s.contains("No prior invalidation inferred")),
        mode != Mode::Explicit
    );
    let [w, h, _] = SMALL.map(|v| v as usize);
    let [width, height, _] = LARGE.map(|v| v as usize);
    for z in 0..h {
        for y in 0..h {
            let start = (y * height + z) * width * 4;
            let out = (z * h + y) * w * 4;
            expected[out..out + w * 4].copy_from_slice(&p.expected[start..start + w * 4]);
        }
    }
    same(&src, &expected);
    if let Some(old) = old {
        let e = q.take_submission_error().unwrap();
        assert!(
            e.contains("observed [0, 0, 1]") && e.contains("dispatched [0, 0, 0]"),
            "{e}"
        );
        same(&old, &p.expected);
        same(&dst, &baseline.read());
        decline(&other, &contact(&f.a, &tail), "failed protected placement");
    } else {
        assert_eq!(q.take_submission_error(), None);
        same(&dst, &expected);
        if let Some((_, _, got)) = suffix {
            same(&got, &texels([4; 3], false));
        }
    }
}
