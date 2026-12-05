use super::*;
use d3d12_metal::metal::resource::allocation_info;

#[path = "returns.rs"]
mod returns;

const SMALL: [u32; 3] = [60, 34, 64];
const LARGE: [u32; 3] = [66, 37, 64];
const FULL: [u32; 3] = [22, 19, 32];

// Seed the larger intermediate separately. The first pass covers exactly
// the small region. A correct second pass must also copy the distinct
// border in every plane, including the last row of the last plane.
struct Pair {
    f: Volumes,
    expected: Vec<u8>,
}

impl Pair {
    fn new(q: &Queue) -> Self {
        Self::seed(q, false)
    }

    fn seed(q: &Queue, reuse: bool) -> Self {
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let dst = placed(image(26, LARGE, UAV), None);
        let old = placed(image(26, SMALL, UAV), Some(&dst));
        let mid = placed(dst.desc, None);
        let bytes = |r: &Resource| allocation_info(&r.desc).unwrap().0;
        assert!(bytes(&old) < bytes(&dst));
        let cb = shared(256, heap_type::UPLOAD);
        write(&cb, &[0; 64]);
        let first = Dispatch::new(FIXED, &[&old], &[&mid], None);
        let last = Dispatch::new(SHIFT, &[&mid], &[&dst], Some(&cb));
        if reuse {
            let mut l = begin(&a);
            let _dst = Transfer::upload(&mut l, &dst, &texels(LARGE, true));
            l.barrier_list(&[transition(&dst, 0x400, 0)]);
            execute(q, l);
        }
        let mut l = begin(&a);
        let seed = texels(SMALL, false);
        let mut expected = 0x740e01c0u32
            .to_le_bytes()
            .repeat(LARGE.iter().product::<u32>() as usize);
        let _old = Transfer::upload(&mut l, &old, &seed);
        let _mid = Transfer::upload(&mut l, &mid, &expected);
        l.barrier_list(&[transition(&old, 0x400, 0x840), transition(&mid, 0x400, 8)]);
        execute(q, l);
        for z in 0..SMALL[2] {
            for y in 0..SMALL[1] {
                let row = |size: [u32; 3]| ((z * size[1] + y) * size[0] * 4) as usize;
                let n = SMALL[0] as usize * 4;
                expected[row(LARGE)..][..n].copy_from_slice(&seed[row(SMALL)..][..n]);
            }
        }
        Self {
            f: Volumes {
                a,
                old,
                mid,
                dst,
                first,
                last,
                cb,
            },
            expected,
        }
    }

    fn prior(&self) -> CommandList {
        let f = &self.f;
        let mut l = begin(&f.a);
        f.first.run(&mut l, [20, 17, 32]);
        l.barrier_list(&[transition(&f.mid, 8, 0x840), transition(&f.dst, 0, 8)]);
        l
    }

    fn pair(&self) -> CommandList {
        let mut l = self.prior();
        self.f.last.run(&mut l, FULL);
        l
    }

    fn tail(&self) -> Box<Resource> {
        let f = &self.f;
        let offset = allocation_info(&f.old.desc).unwrap().0;
        Box::new(
            Resource::new_placed_default(
                f.dst.placed_in.as_ref().unwrap(),
                offset,
                &image(26, [4, 4, 4], UAV),
                "extension",
            )
            .unwrap(),
        )
    }
}

fn same(actual: &Transfer, expected: &[u8]) {
    let actual = actual.read();
    assert_eq!(actual.len(), expected.len());
    assert_eq!(
        actual.iter().zip(expected).position(|(a, b)| a != b),
        None,
        "first differing volume byte"
    );
}

fn contact(a: &CommandAllocator, r: &Resource) -> CommandList {
    let mut l = begin(a);
    l.aliasing_barrier(None, Some(r));
    l.close().unwrap();
    l
}

fn late_origin(reuse: bool, deny: bool) {
    // A diagnosed failure quarantines this queue and the protected ranges.
    let q = &Queue::new(ListType::Direct, "growth origin").unwrap();
    let p = Pair::seed(q, reuse);
    let f = &p.f;
    let before = reuse.then(|| {
        // A contact *after* the old upload, with no later invalidating
        // write. The old upload leaves this view unspecified in D3D.
        // Compare the actual physical bytes only to check noninterference.
        let mut l = begin(&f.a);
        let data = snapshot(&mut l, &f.dst, 0);
        execute(q, l);
        data.read()
    });
    write(&f.cb, &[0, 0, 0, 0, u32::from(!deny)]);
    let mut l = p.pair();
    let mid = Transfer::download(&mut l, &f.mid);
    let dst = f.result(&mut l);
    let old = deny.then(|| {
        l.aliasing_barrier(Some(&f.dst), Some(&f.old));
        Transfer::download(&mut l, &f.old)
    });
    l.close().unwrap();
    let wait = Gate::hold(q);
    let warnings = WARNINGS.lock().unwrap().len();
    let accepted = q.try_submit(&[&l.cb]);
    write(&f.cb, &[0, 0, 0, 0, u32::from(deny)]);
    drop(wait);
    accepted.unwrap();
    q.wait_idle();
    same(&mid, &p.expected);
    assert_eq!(
        WARNINGS.lock().unwrap()[warnings..]
            .iter()
            .any(|s| s.contains("No prior invalidation inferred")),
        reuse
    );
    if let Some(old) = old {
        let err = q.take_submission_error().unwrap();
        assert!(
            err.contains("observed [0, 0, 1]") && err.contains("dispatched [0, 0, 0]"),
            "{err}"
        );
        same(&old, &texels(SMALL, false));
        if let Some(bytes) = before {
            same(&dst, &bytes);
        }
        let other = Queue::new(ListType::Direct, "quarantine check").unwrap();
        let tail = p.tail();
        for r in [&f.old, &f.dst, &f.mid, &tail] {
            let read = contact(&f.a, r);
            decline(&other, &read, "failed protected placement");
            decline(q, &read, "queue lost");
        }
    } else {
        assert_eq!(q.take_submission_error(), None);
        same(&dst, &p.expected);
    }
}

fn orders(q: &Queue) {
    let other = Queue::new(ListType::Direct, "unordered growth").unwrap();
    // A completed foreign contact with any one of the three generations
    // is permanent. A later local contact cannot turn it into queue order.
    for index in 0..3 {
        let p = Pair::seed(q, true);
        let f = &p.f;
        let r = [&f.old, &f.dst, &f.mid][index];
        let mut l = p.pair();
        l.close().unwrap();
        for queue in [&other, q] {
            let prior = contact(&f.a, r);
            queue.try_submit(&[&prior.cb]).unwrap();
            queue.wait_idle();
            assert_eq!(queue.take_submission_error(), None);
            decline(q, &l, "ordered contacts");
        }
    }

    let p = Pair::seed(q, true);
    let f = &p.f;
    let mut l = p.pair();
    let result = f.result(&mut l);
    l.close().unwrap();
    // Test the final descriptors and retry the very same recorded list.
    f.last.srv(0, &f.old);
    decline(q, &l, "in one operation");
    f.last.srv(0, &f.mid);
    let gate = Gate::hold(q);
    let prior = contact(&f.a, &f.old);
    q.try_submit(&[&prior.cb]).unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    // An alias created *after* publication has no old owner ID or history.
    let late = p.tail();
    for r in [&late, &f.old, &f.dst, &f.mid] {
        decline(&other, &contact(&f.a, r), "unordered submission");
    }
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    same(&result, &p.expected);
    let retired = contact(&f.a, &late);
    other.try_submit(&[&retired.cb]).unwrap();
    other.wait_idle();
    assert_eq!(other.take_submission_error(), None);
}

// Even with a live third placement in the extension, an explicit switch
// and upload may initialize every texel. The shifted write must leave the
// first column untouched and must run without a compatibility warning.
fn explicit_growth(q: &Queue) {
    let p = Pair::seed(q, true);
    let f = &p.f;
    let _tail = p.tail();
    let mut l = begin(&f.a);
    f.first.run(&mut l, [20, 17, 32]);
    l.aliasing_barrier(Some(&f.old), Some(&f.dst));
    l.barrier_list(&[transition(&f.mid, 8, 0x40), transition(&f.dst, 0, 0x400)]);
    let init = texels(LARGE, true);
    let _upload = Transfer::upload(&mut l, &f.dst, &init);
    l.barrier_list(&[transition(&f.dst, 0x400, 8)]);
    write(&f.cb, &[0, 0, 0, 0, 0, 0, 1]);
    f.last.run(&mut l, FULL);
    let got = f.result(&mut l);
    let before = WARNINGS.lock().unwrap().len();
    execute(q, l);
    assert_eq!(WARNINGS.lock().unwrap().len(), before);
    let mut expected = p.expected;
    for i in (0..init.len()).step_by(LARGE[0] as usize * 4) {
        expected[i..i + 4].copy_from_slice(&init[i..i + 4]);
    }
    same(&got, &expected);
}

// Increasing the dimensions need not increase the rounded allocation.
// Cover this case with a literal origin and distinct intermediate bytes.
fn equal_span(q: &Queue) {
    let (small, large) = (NEW, OLD);
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let dst = placed(image(26, large, UAV), None);
    let old = placed(image(26, small, UAV), Some(&dst));
    let mid = placed(dst.desc, None);
    assert_eq!(
        allocation_info(&old.desc).unwrap(),
        allocation_info(&dst.desc).unwrap()
    );
    let first = Dispatch::new(FIXED, &[&old], &[&mid], None);
    let last = Dispatch::new(FIXED, &[&mid], &[&dst], None);
    let mut l = begin(&a);
    let _small = Transfer::upload(&mut l, &old, &texels(small, false));
    let _large = Transfer::upload(&mut l, &mid, &texels(large, true));
    l.barrier_list(&[transition(&old, 0x400, 0x40), transition(&mid, 0x400, 8)]);
    first.run(&mut l, [1; 3]);
    l.barrier_list(&[transition(&mid, 8, 0x40), transition(&dst, 0, 8)]);
    last.run(&mut l, GRID);
    let src = snapshot(&mut l, &mid, 0x40);
    let got = snapshot(&mut l, &dst, 8);
    execute(q, l);
    let actual = src.read();
    assert_ne!(actual, texels(large, true));
    same(&got, &actual);
}

fn suffix_and_retry(q: &Queue) {
    let p = Pair::new(q);
    let f = &p.f;
    let mut short = p.prior();
    f.last.run(&mut short, [22, 18, 32]);
    short.close().unwrap();
    decline(q, &short, "does not cover");
    let mut l = p.pair();
    let dst = f.result(&mut l);
    l.close().unwrap();
    let tail = p.tail();
    decline(q, &l, "live placement");
    let mut contacted = p.prior();
    contacted.aliasing_barrier(None, Some(&tail));
    f.last.run(&mut contacted, FULL);
    contacted.close().unwrap();
    decline(q, &contacted, "already contacted");
    let mut later = begin(&f.a);
    let _read = Transfer::download(&mut later, &tail);
    later.close().unwrap();
    assert!(q
        .try_submit(&[&l.cb, &later.cb])
        .unwrap_err()
        .contains(MISSING));
    // Keep just the submitted lease alive. Releasing the D3D placement
    // cannot hide its pending use, even from a retry on the same queue.
    let prior = contact(&f.a, &tail);
    let gate = Gate::hold(q);
    q.try_submit(&[&prior.cb]).unwrap();
    drop((tail, prior, contacted, later));
    decline(q, &l, "pending placement use");
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    same(&dst, &p.expected);
}

pub(super) fn run(q: &Queue) {
    eprintln!("direct volume growth");
    for reuse in [false, true] {
        late_origin(reuse, false);
        late_origin(reuse, true);
    }
    suffix_and_retry(q);
    orders(q);
    explicit_growth(q);
    equal_span(q);
    returns::run();
}
