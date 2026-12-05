//! A full store to a sibling cannot establish a conditional write. Exercise
//! both roles of the same shader, first as history and then as a transfer.
use super::*;
use d3d12_metal::metal::cmdlist::TargetView;
use std::time::{Duration, Instant};

const WRITE: &[u8] = include_bytes!("../../../../dxil-metal/tests/fixtures/image_witness.cs.dxil");
const READ: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/image_stores_update.cs.dxil");
const GRID: [u32; 3] = [2, 2, 1];
const OLD: [u32; 3] = [8, 6, 1];
const NEW: [u32; 3] = [7, 5, 1];
const ONE: u16 = 0x3c00;
const NO_WRITE: &str = "no confirmed ordered invalidation";

#[path = "witness/many.rs"]
mod many;

// Always unblock the queue, including if an assertion fails under the wait.
struct Gate(Fence);
impl Gate {
    fn hold(q: &Queue) -> Self {
        let gate = Self(Fence::new(0).unwrap());
        q.wait(&gate.0, 1);
        gate
    }
}
impl Drop for Gate {
    fn drop(&mut self) {
        self.0.signal_cpu(1);
    }
}

fn controls(r: &Resource, [enabled, limit, dx, dy]: [f32; 4]) {
    write(r, &[0., 0., enabled, limit, dx, dy].map(f32::to_bits));
}

fn pixels([w, h, _]: [u32; 3], mut pixel: impl FnMut(u32, u32) -> Vec<u16>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for y in 0..h {
        for x in 0..w {
            for v in pixel(x, y) {
                bytes.extend(v.to_le_bytes());
            }
        }
    }
    bytes
}
fn color(x: u32, y: u32) -> Vec<u16> {
    vec![0x3800 + x as u16, 0x3400 + y as u16, 0xbc00, ONE]
}

fn setup(q: &Queue, a: &CommandAllocator, images: &[Box<Resource>]) {
    let mut l = begin(a);
    for r in images {
        unsafe {
            l.clear_rtv(&TargetView::rtv(r, None).unwrap(), [0.25; 4], &[])
                .unwrap()
        };
    }
    execute(q, l);
}

fn read(q: &Queue, a: &CommandAllocator, r: &Resource, before: u32) -> Vec<u8> {
    let mut l = begin(a);
    l.barrier_list(&[transition(r, before, 0x800)]);
    let got = Transfer::download(&mut l, r);
    l.barrier_list(&[transition(r, 0x800, before)]);
    execute(q, l);
    got.read()
}

struct Pair {
    a: CommandAllocator,
    old: [Box<Resource>; 2],
    dst: [Box<Resource>; 2],
    mid: [Box<Resource>; 2],
    _source: Box<Resource>,
    _mask: Box<Resource>,
    current: Box<Resource>,
    cb: Box<Resource>,
    history: Dispatch,
    prior: Dispatch,
    last: Dispatch,
}

impl Pair {
    fn new(q: &Queue) -> Self {
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let make = |fmt, size| placed(image(fmt, size, RT | UAV), None);
        let old = [10, 54].map(|fmt| make(fmt, OLD));
        let mid = [10, 54].map(|fmt| make(fmt, NEW));
        let dst = std::array::from_fn(|i| placed(mid[i].desc, Some(&old[i])));
        let source = make(10, OLD);
        let mask = make(54, [4, 2, 1]);
        let current = make(54, [4, 2, 1]);
        let cb = shared(256, heap_type::UPLOAD);
        write(&cb, &[0; 64]);
        let history = Dispatch::new(WRITE, &[&source, &mask], &[&old[0], &old[1]], Some(&cb));
        let prior = Dispatch::new(READ, &[&old[0], &old[1]], &[&mid[0], &mid[1]], None);
        let last = Dispatch::new(WRITE, &[&mid[0], &current], &[&dst[0], &dst[1]], Some(&cb));
        let mut l = begin(&a);
        let _uploads = [
            Transfer::upload(&mut l, &source, &pixels(OLD, color)),
            Transfer::upload(&mut l, &mask, &ONE.to_le_bytes().repeat(8)),
            Transfer::upload(&mut l, &current, &[0; 16]),
        ];
        l.barrier_list(&[
            transition(&source, 0x400, 0x40),
            transition(&mask, 0x400, 0x40),
            transition(&mid[0], 4, 8),
            transition(&mid[1], 4, 8),
        ]);
        execute(q, l);
        // Neither recording the original clears nor a write preceding
        // the smaller images' last contact can establish invalidation.
        setup(q, &a, &old);
        setup(q, &a, &dst);
        Self {
            a,
            old,
            dst,
            mid,
            _source: source,
            _mask: mask,
            current,
            cb,
            history,
            prior,
            last,
        }
    }

    fn old_write(&self, before: u32) -> CommandList {
        let mut l = begin(&self.a);
        for r in &self.old {
            if before != 4 {
                l.barrier_list(&[transition(r, before, 4)]);
            }
            l.discard_resource(r, None);
            l.barrier_list(&[transition(r, 4, 8)]);
        }
        // First and only direct dispatch. There is no transfer here.
        self.history.run(&mut l, GRID);
        l.barrier_list(&self.old.each_ref().map(|r| transition(r, 8, 0x40)));
        l.close().unwrap();
        l
    }

    fn pair(&self, origin: u16) -> (CommandList, Transfer) {
        self.pair_with_cbv(origin, None)
    }

    fn pair_with_cbv(&self, origin: u16, gpu: Option<&Resource>) -> (CommandList, Transfer) {
        let mut l = begin(&self.a);
        self.prior.run(&mut l, GRID);
        if let Some(gpu) = gpu {
            l.copy_buffer(gpu, 0, &self.cb, 0, 256).unwrap();
            l.barrier_list(&[transition(gpu, 0x400, 1)]);
        }
        // GPU writes the final mask *inside this list*. Only the first
        // 2x4 block can pass when the switch is on and origin is one.
        let mut bytes = [0; 16];
        bytes[..2].copy_from_slice(&origin.to_le_bytes());
        let upload = Transfer::upload(&mut l, &self.current, &bytes);
        l.barrier_list(&[
            transition(&self.current, 0x400, 0x40),
            transition(&self.mid[0], 8, 0x40),
            transition(&self.mid[1], 8, 0x40),
            transition(&self.dst[0], 4, 8),
            transition(&self.dst[1], 4, 8),
        ]);
        self.last.run(&mut l, GRID);
        l.close().unwrap();
        (l, upload)
    }

    fn seed(&self, q: &Queue) {
        controls(&self.cb, [1.; 4]);
        let l = self.old_write(4);
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
    }
}

// Public queue retirement can precede delivery of Metal commit feedback.
// Only that exact delay is retryable. No admission may consume pending bits.
fn submit(q: &Queue, l: &CommandList) {
    after_feedback(|| q.try_submit(&[&l.cb]));
}

fn after_feedback(mut send: impl FnMut() -> Result<u64, String>) {
    let end = Instant::now() + Duration::from_secs(5);
    while let Err(e) = send() {
        assert!(e.contains(NO_WRITE) && Instant::now() < end, "{e}");
        std::thread::yield_now();
    }
}

fn failed_batch(q: &Queue) {
    let f = Pair::new(q);
    controls(&f.cb, [1.; 4]);
    let written = f.old_write(4);
    let denied = Pair::new(q);
    denied.seed(q);
    let (fail, _mask) = denied.pair(0);
    after_feedback(|| q.try_submit(&[&written.cb, &fail.cb]));
    q.wait_idle();
    assert!(q
        .take_submission_error()
        .unwrap()
        .contains("GPU conditional store check"));
    // The first recording really wrote the image. A later failed report
    // in the same Execute must nevertheless suppress that evidence.
    assert_eq!(read(q, &f.a, &f.old[0], 0x40), pixels(OLD, color));
    let (next, _upload) = f.pair(ONE);
    decline(q, &next, NO_WRITE);
    // The same proposed transfer qualifies after an independent success.
    let good = f.old_write(0x40);
    q.try_submit(&[&good.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    submit(q, &next);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

fn history_and_renewal(q: &Queue) {
    let f = Pair::new(q);
    let (pair, _upload) = f.pair(ONE);
    decline(q, &pair, NO_WRITE);
    // A genuine all-skipped history. The optional miss must still run
    // the full sibling. No evidence can come from it or the possible SRV.
    controls(&f.cb, [1., 4., 1., 1.]);
    let skipped = f.old_write(4);
    q.try_submit(&[&skipped.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(
        read(q, &f.a, &f.old[1], 0x40),
        pixels(OLD, |_, _| vec![0xbc00])
    );
    decline(q, &pair, NO_WRITE);

    let positive = f.old_write(0x40);
    let gate = Gate::hold(q);
    q.try_submit(&[&positive.cb]).unwrap();
    let pending = q.try_submit(&[&pair.cb]);
    controls(&f.cb, [1.; 4]); // changed *after* submission
    drop(gate);
    assert!(pending.unwrap_err().contains(NO_WRITE));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(read(q, &f.a, &f.old[0], 0x40), pixels(OLD, color));

    // A valid normalized SRV remains ineligible for exact float evidence.
    // Repair the same closed recording and bind GPU-written mask data.
    let normalized = placed(image(61, [4, 2, 1], RT | UAV), None);
    f.last.srv(1, &normalized);
    decline(q, &pair, "missing conditional image store proof");
    f.last.srv(1, &f.current);
    controls(&f.cb, [1., 4., 1., 1.]);
    let gate = Gate::hold(q);
    submit(q, &pair);
    controls(&f.cb, [1.; 4]);
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    let active = |x, y| x < 2 && y < 4;
    assert_eq!(
        read(q, &f.a, &f.dst[0], 8),
        pixels(NEW, |x, y| if active(x, y) {
            color(x, y)
        } else {
            vec![0; 4]
        })
    );
    assert_eq!(
        read(q, &f.a, &f.dst[1], 8),
        pixels(NEW, |x, y| vec![if active(x, y) { ONE } else { 0xbc00 }])
    );
    // Even a confirmed write is stale after a later contact with dst.
    let (again, _upload) = f.pair(ONE);
    decline(q, &again, NO_WRITE);
}

fn late(q: &Queue, origin: u16, words: [f32; 4], allow: bool) {
    let f = Pair::new(q);
    f.seed(q);
    let gpu = shared(256, heap_type::DEFAULT);
    let (pair, _upload) = f.pair_with_cbv(origin, Some(&gpu));
    // Replace the final CBV after Close. Its contents will come from an
    // earlier GPU copy in this very recording, after the queue wait.
    f.last.cbv(4, &gpu);
    controls(&f.cb, [0., 1., 1., 1.]); // initially bypasses the mask
    let done = Fence::new(0).unwrap();
    let gate = Gate::hold(q);
    submit(q, &pair);
    q.signal(&done, 1);
    controls(&f.cb, words);
    drop(gate);
    assert!(done.wait_cpu(1, 10_000));
    if allow {
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(read(q, &f.a, &f.dst[0], 8), pixels(NEW, color));
        assert_eq!(read(q, &f.a, &f.dst[1], 8), pixels(NEW, |_, _| vec![ONE]));
    } else {
        let error = q.take_submission_error().unwrap();
        eprintln!("expected refusal: {error}");
        assert!(
            error.contains("GPU conditional store check")
                && error.contains("dispatched [0, 0, 0]")
                && error.contains("discards [[0, 0, 0], [0, 0, 0]]"),
            "{error}"
        );
        // Inspect the actual prior textures in a separate submission.
        // No byte mapping between opaque aliases is assumed.
        assert_eq!(read(q, &f.a, &f.old[0], 0x40), pixels(OLD, color));
        assert_eq!(
            read(q, &f.a, &f.old[1], 0x40),
            pixels(OLD, |_, _| vec![ONE])
        );
    }
}

fn retry_as_ordinary(q: &Queue) {
    let f = Pair::new(q);
    f.seed(q);
    let (pair, _upload) = f.pair(0);
    let mut tail = begin(&f.a);
    let _cross = Transfer::download(&mut tail, &f.old[0]);
    tail.close().unwrap();
    // Fail after arming the mandatory check, then replace both outputs
    // by ordinary previously defined textures and retry the same list.
    assert!(q
        .try_submit(&[&pair.cb, &tail.cb])
        .unwrap_err()
        .contains(MISSING));
    let other = [10, 54].map(|fmt| placed(image(fmt, NEW, RT | UAV), None));
    let normalized = placed(image(61, [4, 2, 1], RT | UAV), None);
    let mut l = begin(&f.a);
    let _c = Transfer::upload(&mut l, &other[0], &pixels(NEW, |_, _| vec![0x3600; 4]));
    let _w = Transfer::upload(&mut l, &other[1], &pixels(NEW, |_, _| vec![0x3800]));
    let _mask = Transfer::upload(&mut l, &normalized, &[0; 8]);
    l.barrier_list(&[transition(&normalized, 0x400, 0x40)]);
    l.barrier_list(&other.each_ref().map(|r| transition(r, 0x400, 8)));
    execute(q, l);
    f.last.uav(2, &other[0]);
    f.last.uav(3, &other[1]);
    // Also make this an unarmed ordinary dispatch. The normalized view
    // is legal for the shader and insufficient for an exact witness.
    f.last.srv(1, &normalized);
    q.try_submit(&[&pair.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(
        read(q, &f.a, &other[0], 8),
        pixels(NEW, |_, _| vec![0x3600; 4])
    );
    assert_eq!(
        read(q, &f.a, &other[1], 8),
        pixels(NEW, |_, _| vec![0xbc00])
    );
}

pub(super) fn run(q: &Queue) {
    eprintln!("conditional image store readbacks");
    history_and_renewal(q);
    failed_batch(q);
    retry_as_ordinary(q);
    many::run(q);
    // A short-circuited branch must not inspect dormant bad inputs.
    late(q, 0x7e00, [-0., f32::NAN, 0., 0.], true);
    for (origin, words) in [
        (0, [1.; 4]), // actual skip
        (ONE, [1., 1., 0., 1.]),
        (ONE, [1., 1., 1., f32::from_bits(1)]),
        (ONE, [f32::NAN, 1., 1., 1.]),
        (ONE, [1., f32::INFINITY, 1., 1.]),
        (0x7e00, [1.; 4]), // NaN in the typed load
        (0x3a00, [1.; 4]), // threshold tie
        (0x3a00, [1., f32::from_bits(1f32.to_bits() - 1), 1., 1.]),
    ] {
        late(q, origin, words, false);
    }
}
