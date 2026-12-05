use super::*;
use d3d12_metal::metal::cmdlist::TargetView;

const UPDATE: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/image_stores_update.cs.dxil");
const GRID: [u32; 3] = [2, 2, 1];
const OLD: [u32; 3] = [8, 6, 1];
const NEW: [u32; 3] = [7, 5, 1];

fn color(x: u32, y: u32) -> [u8; 8] {
    let words = [0x3500 + x as u16, 0x3800 + y as u16, 0x3c00, 0xbc00];
    std::array::from_fn(|i| words[i / 2].to_le_bytes()[i % 2])
}
fn covered(x: u32, y: u32) -> bool {
    (x + 2 * y) % 3 != 0
}
fn pixels<const N: usize>([w, h, _]: [u32; 3], value: impl Fn(u32, u32) -> [u8; N]) -> Vec<u8> {
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            out.extend(value(x, y));
        }
    }
    out
}
struct Pair {
    a: CommandAllocator,
    old: [Box<Resource>; 2],
    mid: [Box<Resource>; 2],
    dst: [Box<Resource>; 2],
    first: Dispatch,
    last: Dispatch,
}
impl Pair {
    fn new(q: &Queue) -> Self {
        Self::sized(q, OLD)
    }
    fn sized(q: &Queue, size: [u32; 3]) -> Self {
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let old = [10, 54].map(|fmt| placed(image(fmt, size, RT | UAV), None));
        let mid = [10, 54].map(|fmt| placed(image(fmt, NEW, RT | UAV), None));
        let dst = std::array::from_fn(|i| placed(mid[i].desc, Some(&old[i])));
        let first = Dispatch::new(UPDATE, &[&old[0], &old[1]], &[&mid[0], &mid[1]], None);
        let last = Dispatch::new(UPDATE, &[&mid[0], &mid[1]], &[&dst[0], &dst[1]], None);
        let mut init = begin(&a);
        let _uploads = [
            Transfer::upload(&mut init, &old[0], &pixels(size, color)),
            Transfer::upload(
                &mut init,
                &old[1],
                &pixels(size, |x, y| if covered(x, y) { [0, 0x3c] } else { [0, 0] }),
            ),
            Transfer::upload(&mut init, &mid[0], &pixels(NEW, |_, _| [0x36; 8])),
            Transfer::upload(&mut init, &mid[1], &pixels(NEW, |_, _| [0x35; 2])),
        ];
        init.barrier_list(&[
            transition(&old[0], 0x400, 0x40),
            transition(&old[1], 0x400, 0x40),
            transition(&mid[0], 0x400, 8),
            transition(&mid[1], 0x400, 8),
        ]);
        execute(q, init);
        Self {
            a,
            old,
            mid,
            dst,
            first,
            last,
        }
    }
    fn prior(&self, l: &mut CommandList) {
        self.first.run(l, GRID);
        l.barrier_list(&self.mid.each_ref().map(|r| transition(r, 8, 0x40)));
    }
    fn pair(&self) -> CommandList {
        let mut l = begin(&self.a);
        self.prior(&mut l);
        l.barrier_list(&self.dst.each_ref().map(|r| transition(r, 4, 8)));
        self.last.run(&mut l, GRID);
        l
    }
}

fn check(c: &Transfer, w: &Transfer, fill: u8) {
    assert_eq!(
        c.read(),
        pixels(NEW, |x, y| if covered(x, y) {
            color(x, y)
        } else {
            [fill; 8]
        })
    );
    assert_eq!(
        w.read(),
        pixels(NEW, |x, y| if covered(x, y) {
            [0, 0x3c]
        } else {
            [0, 0xbc]
        })
    );
}

// Same original dispatch in each case. The explicit paths initialize
// complete new owners to two distinct sentinels and to the chosen discard.
// The mixed case has an independent, previously defined color target.
fn readbacks(q: &Queue) {
    for (explicit, mixed, fill) in [
        (false, false, 0),
        (true, false, 0),
        (true, false, 0x34),
        (true, false, 0x39),
        (false, true, 0x37),
    ] {
        let f = Pair::new(q);
        let other = placed(f.dst[0].desc, None);
        let c = if mixed { &*other } else { &*f.dst[0] };
        let w = &*f.dst[1];
        let mut l = begin(&f.a);
        f.prior(&mut l);
        let mut uploads = Vec::new();
        for (n, target) in [c, w].into_iter().enumerate() {
            if explicit {
                l.aliasing_barrier(Some(&f.old[n]), Some(target));
            }
            let before = if explicit || (mixed && n == 0) {
                l.barrier_list(&[transition(target, 4, 0x400)]);
                let bytes = if n == 0 {
                    pixels(NEW, |_, _| [fill; 8])
                } else {
                    pixels(NEW, |_, _| [0x39; 2])
                };
                uploads.push(Transfer::upload(&mut l, target, &bytes));
                0x400
            } else {
                4
            };
            l.barrier_list(&[transition(target, before, 8)]);
        }
        f.last.run(&mut l, GRID);
        l.barrier_list(&[transition(c, 8, 0x800), transition(w, 8, 0x800)]);
        let got = Transfer::download(&mut l, c);
        let weights = Transfer::download(&mut l, w);
        l.close().unwrap();
        if mixed {
            // First reject the complete batch after its two discard records
            // have been filled. The retry must reset the now unrelated color
            // record even though the weight handoff is still needed.
            let mut tail = begin(&f.a);
            let _forbidden = Transfer::download(&mut tail, &f.old[0]);
            tail.close().unwrap();
            assert!(q
                .try_submit(&[&l.cb, &tail.cb])
                .unwrap_err()
                .contains(MISSING));
            f.last.uav(2, c);
        }
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        check(&got, &weights, fill);
        drop(uploads);
    }
}

fn refuse_conditional_only(q: &Queue) {
    let f = Pair::new(q);
    let mut l = begin(&f.a);
    f.prior(&mut l);
    l.aliasing_barrier(None, Some(&f.dst[1]));
    f.last.run(&mut l, GRID);
    l.close().unwrap();
    decline(q, &l, "no unconditional store");
}

// A prior accepted use consumes lifetime freshness, even when a different
// queue has already retired the list and all its descriptors. Earlier uses
// in the same list also count, even across an explicit reverse activation.
fn earlier_use(q: &Queue) {
    let other = Queue::new(ListType::Direct, "prior placed use").unwrap();
    for use_kind in ["clear", "copy", "discard", "named"] {
        let f = Pair::new(q);
        let mut prior = begin(&f.a);
        let mut upload = None;
        match use_kind {
            "clear" => unsafe {
                prior
                    .clear_rtv(&TargetView::rtv(&f.dst[0], None).unwrap(), [0.5; 4], &[])
                    .unwrap()
            },
            "copy" => {
                prior.barrier_list(&[transition(&f.dst[0], 4, 0x400)]);
                upload = Some(Transfer::upload(
                    &mut prior,
                    &f.dst[0],
                    &pixels(NEW, |_, _| [0x38; 8]),
                ))
            }
            "discard" => prior.discard_resource(&f.dst[0], None),
            "named" => prior.aliasing_barrier(None, Some(&f.dst[0])),
            _ => unreachable!(),
        }
        execute(&other, prior);
        drop(upload);
        let mut l = f.pair();
        l.close().unwrap();
        decline(q, &l, "prior accepted use");
    }
    let f = Pair::new(q);
    let mut l = begin(&f.a);
    l.discard_resource(&f.dst[0], None);
    l.aliasing_barrier(Some(&f.dst[0]), Some(&f.old[0]));
    f.prior(&mut l);
    f.last.run(&mut l, GRID);
    l.close().unwrap();
    decline(q, &l, "first use");

    let mut earlier = begin(&f.a);
    earlier.discard_resource(&f.dst[0], None);
    earlier.aliasing_barrier(Some(&f.dst[0]), Some(&f.old[0]));
    earlier.close().unwrap();
    let mut pair = f.pair();
    pair.close().unwrap();
    let e = q.try_submit(&[&earlier.cb, &pair.cb]).unwrap_err();
    assert!(e.contains("first use"), "{e}");
}

fn reservation(q: &Queue) {
    let other = Queue::new(ListType::Direct, "unordered placement admission").unwrap();
    let f = Pair::new(q);
    let mut l = f.pair();
    l.close().unwrap();
    let mut read = begin(&f.a);
    let c = Transfer::download(&mut read, &f.dst[0]);
    let w = Transfer::download(&mut read, &f.dst[1]);
    read.close().unwrap();
    let mut foreign = begin(&f.a);
    let c2 = Transfer::download(&mut foreign, &f.dst[0]);
    foreign.close().unwrap();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let a = q.try_submit(&[&l.cb]);
    let b = q.try_submit(&[&read.cb]);
    let blocked = other.try_submit(&[&foreign.cb]);
    drop(l);
    gate.signal_cpu(1);
    a.unwrap();
    b.unwrap();
    assert!(blocked
        .unwrap_err()
        .contains("reserved by an unordered submission"));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    check(&c, &w, 0);
    other.try_submit(&[&foreign.cb]).unwrap();
    other.wait_idle();
    assert_eq!(other.take_submission_error(), None);
    assert_eq!(c2.read(), c.read());
    let mut again = f.pair();
    again.close().unwrap();
    decline(q, &again, "prior accepted use");
}

// Competing with a normal clear must give exactly one winner. Neither
// submission can reach retirement while the other is publishing.
fn concurrent(q: &Queue) {
    use std::sync::Barrier as Start;
    fn attempt(q: &Queue, l: CommandList, start: &Start) -> Result<(), String> {
        start.wait();
        q.try_submit(&[&l.cb]).map(|_| ())
    }
    let other = Queue::new(ListType::Direct, "concurrent placement admission").unwrap();
    let f = Pair::new(q);
    let mut pair = f.pair();
    pair.close().unwrap();
    let mut clear = begin(&f.a);
    unsafe {
        clear
            .clear_rtv(&TargetView::rtv(&f.dst[0], None).unwrap(), [0.25; 4], &[])
            .unwrap();
    }
    clear.close().unwrap();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    other.wait(&gate, 1);
    let start = Start::new(2);
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| attempt(q, pair, &start));
        let b = s.spawn(|| attempt(&other, clear, &start));
        let result = (a.join(), b.join());
        gate.signal_cpu(1);
        result
    });
    q.wait_idle();
    other.wait_idle();
    match (a.unwrap(), b.unwrap()) {
        (Ok(()), Err(e)) => assert!(e.contains("reserved by an unordered submission"), "{e}"),
        (Err(e), Ok(())) => assert!(e.contains("prior accepted use"), "{e}"),
        other => panic!("expected exactly one accepted submission, got {other:?}"),
    }
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(other.take_submission_error(), None);
}

fn growing_extent(q: &Queue) {
    // Same rounded allocation size, fewer rows, but an increase in width.
    let f = Pair::sized(q, [NEW[0] - 1, NEW[1] + 1, 1]);
    let mut l = f.pair();
    l.close().unwrap();
    decline(q, &l, "smaller compatible owner");
}

fn contained_prefix(q: &Queue) {
    use d3d12_metal::metal::resource::allocation_info;
    let f = Pair::sized(q, [257, 161, 1]);
    for (old, new) in f.old.iter().zip(&f.dst) {
        assert!(allocation_info(&old.desc).unwrap().0 > allocation_info(&new.desc).unwrap().0);
    }
    let mut denied = f.pair();
    let _crosses = Transfer::download(&mut denied, &f.old[1]);
    denied.close().unwrap();
    decline(q, &denied, MISSING);
    let mut l = f.pair();
    l.barrier_list(&f.dst.each_ref().map(|r| transition(r, 8, 0x800)));
    let [c, w] = f.dst.each_ref().map(|r| Transfer::download(&mut l, r));
    execute(q, l);
    check(&c, &w, 0);
}

// A submitted clear of the incoming owner rules out the fresh case.
// A later verified full store to the non-equivalent old image invalidates
// that clear. Its Metal feedback can arrive after the queue timeline.
fn prior_store(q: &Queue) {
    let f = Pair::new(q);
    let seed = Pair::new(q);
    let mut init = begin(&f.a);
    unsafe {
        init.clear_rtv(&TargetView::rtv(&f.dst[1], None).unwrap(), [0.25; 4], &[])
            .unwrap();
    }
    execute(q, init);
    let mut pending = f.pair();
    pending.close().unwrap();
    decline(q, &pending, "prior accepted use");

    let write = Dispatch::new(
        UPDATE,
        &[&seed.old[0], &seed.old[1]],
        &[&seed.mid[0], &f.old[1]],
        None,
    );
    let mut old = begin(&f.a);
    seed.first.run(&mut old, GRID);
    old.aliasing_barrier(None, Some(&f.old[1]));
    old.barrier_list(&[
        transition(&f.old[1], 0x40, 4),
        transition(&seed.mid[0], 8, 0x40),
    ]);
    old.discard_resource(&f.old[1], None);
    old.barrier_list(&[
        transition(&f.old[1], 4, 8),
        transition(&seed.mid[0], 0x40, 8),
    ]);
    write.run(&mut old, GRID);
    old.barrier_list(&[transition(&f.old[1], 8, 0x40)]);
    old.close().unwrap();
    // Recording and closing do not make a write real.
    decline(q, &pending, "prior accepted use");
    q.try_submit(&[&old.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);

    let mut l = f.pair();
    l.barrier_list(&f.dst.each_ref().map(|r| transition(r, 8, 0x800)));
    let [c, w] = f.dst.each_ref().map(|r| Transfer::download(&mut l, r));
    l.close().unwrap();
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while let Err(e) = q.try_submit(&[&l.cb]) {
        assert!(
            e.contains("no confirmed ordered invalidation") && std::time::Instant::now() < limit,
            "{e}"
        );
        std::thread::yield_now();
    }
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    check(&c, &w, 0);
}

pub(super) fn run(q: &Queue) {
    eprintln!("color readbacks");
    readbacks(q);
    refuse_conditional_only(q);
    earlier_use(q);
    reservation(q);
    concurrent(q);
    growing_extent(q);
    contained_prefix(q);
    prior_store(q);
}
