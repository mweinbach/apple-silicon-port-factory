use super::*;
use d3d12_metal::metal::resource::allocation_info;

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
            let mut read = begin(&f.a);
            read.aliasing_barrier(None, Some(r));
            read.close().unwrap();
            decline(&other, &read, "failed protected placement");
            decline(q, &read, "queue lost");
        }
    } else {
        assert_eq!(q.take_submission_error(), None);
        same(&dst, &p.expected);
    }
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
    let mut prior = begin(&f.a);
    prior.aliasing_barrier(None, Some(&tail));
    prior.close().unwrap();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&prior.cb]);
    drop((tail, prior, contacted, later));
    let blocked = q.try_submit(&[&l.cb]);
    gate.signal_cpu(1);
    accepted.unwrap();
    assert!(blocked.unwrap_err().contains("pending placement use"));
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
}
