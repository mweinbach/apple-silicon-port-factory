//! A possible indirect read of the old placement feeds a full SampleLevel
//! copy into a resized alias. A separate confirmed write bounds the
//! accepted histories. An empty indirect grid is legal here.
use super::*;
use d3d12_metal::metal::cmdlist::IndirectBuffer;
use descriptor::sampler_heap as sam;

#[path = "sample/order.rs"]
mod order;
#[path = "sample/transitions.rs"]
mod transitions;

const READ: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/image_tiles_readBack.cs.dxil");
const FULL: &[u8] = include_bytes!("../../fixtures/placed_sample.full.dxil");
const PARTIAL: &[u8] = include_bytes!("../../fixtures/placed_sample.partial.dxil");
const OLD: [u32; 3] = [128, 72, 1];
const NEW: [u32; 3] = [61, 31, 1];
const INPUT: [u32; 3] = [128, 128, 1];
const LIVE: [u32; 3] = [53, 19, 1];
const QUIET: [u32; 3] = [0, 19, 1];
const NO_LINK: &str = "no still-active input";

fn grid([w, h, _]: [u32; 3]) -> [u32; 3] {
    [w.div_ceil(7), h.div_ceil(5), 1]
}

// Exact finite half values. Different x, y and source channels distinguish
// a wrong sample, an uncovered border and an untouched previous texel.
fn pixels([w, h, _]: [u32; 3], source: impl Fn(u32, u32) -> u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    for y in 0..h {
        for x in 0..w {
            for v in [
                0x3400 + x as u16,
                0x3800 + y as u16,
                0x3c00 + source(x, y),
                0xbc00,
            ] {
                bytes.extend(v.to_le_bytes());
            }
        }
    }
    bytes
}

fn check(t: &Transfer, size: [u32; 3], source: impl Fn(u32, u32) -> u16) {
    let (got, want) = (t.read(), pixels(size, source));
    assert_eq!(got.len(), want.len());
    for (i, (a, b)) in got.chunks_exact(8).zip(want.chunks_exact(8)).enumerate() {
        assert_eq!(a, b, "texel {i} of {size:?}");
    }
}

fn dispatch(code: &[u8], sampled: bool, src: &Resource, dst: &Resource) -> Dispatch {
    let mut tables = vec![Param::DescriptorTable(vec![
        range(Class::Srv, 0, 0, 1, 0),
        range(Class::Uav, if sampled { 0 } else { 3 }, 0, 1, 1),
    ])];
    if sampled {
        tables.push(Param::DescriptorTable(vec![range(
            Class::Sampler,
            0,
            0,
            1,
            0,
        )]));
    }
    let rs = signature(tables, vec![]);
    let p = Arc::new(
        ComputePipeline::new_with_all_opts(rs, code, "image sample", true, false).unwrap(),
    );
    assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
    let d = Dispatch {
        p,
        h: heap::new(2, true, "image sample").unwrap(),
    };
    d.srv(0, src);
    d.uav(1, dst);
    d
}

fn indirect(l: &mut CommandList, args: &Resource) {
    l.execute_indirect_buffers(
        &IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap(),
        1,
        IndirectBuffer::new(args, 0).unwrap(),
        // The GPU argument buffer is authoritative even with a stale CPU copy.
        Some(&[0; 12]),
        None,
    )
    .unwrap();
}

struct Case {
    old_size: [u32; 3],
    new_size: [u32; 3],
    a: CommandAllocator,
    seed: Box<Resource>,
    old: Box<Resource>,
    mid: Box<Resource>,
    new: Box<Resource>,
    sampler: DescriptorHeap,
    history: Dispatch,
    reader: Dispatch,
    copy: Dispatch,
    live: Resource,
    quiet: Resource,
}
impl Case {
    fn new(q: &Queue) -> Self {
        Self::sized(q, OLD, NEW)
    }

    fn sized(q: &Queue, old_size: [u32; 3], new_size: [u32; 3]) -> Self {
        use d3d12_metal::metal::resource::allocation_info;
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let make = |size| placed(image(10, size, RT | UAV), None);
        let (seed, mid) = (make(INPUT), make(INPUT));
        let before = image(10, old_size, RT | UAV);
        let after = image(10, new_size, RT | UAV);
        let (old, new) =
            if allocation_info(&before).unwrap().0 >= allocation_info(&after).unwrap().0 {
                let old = placed(before, None);
                let new = placed(after, Some(&old));
                (old, new)
            } else {
                let new = placed(after, None);
                let old = placed(before, Some(&new));
                (old, new)
            };
        let sampler = sam::new(1, true, "sample level zero").unwrap();
        let point = views::SamplerDesc {
            filter: 0,
            address: [3; 3],
            max_anisotropy: 1,
            max_lod: f32::MAX,
            min_lod: -f32::MAX,
            ..Default::default()
        };
        unsafe { sam::write(sampler.cpu_base, &point).unwrap() };
        // Initialize the incoming placement, then the others in a separate
        // Execute. Upload copies alone are not admissible write evidence.
        let mut l = begin(&a);
        let _first = Transfer::upload(&mut l, &new, &pixels(new_size, |_, _| 5));
        execute(q, l);
        let mut l = begin(&a);
        let _held = [
            Transfer::upload(&mut l, &seed, &pixels(INPUT, |_, _| 1)),
            Transfer::upload(&mut l, &old, &pixels(old_size, |_, _| 2)),
            Transfer::upload(&mut l, &mid, &pixels(INPUT, |_, _| 3)),
        ];
        l.barrier_list(&[
            transition(&seed, 0x400, 0x40),
            transition(&old, 0x400, 8),
            transition(&mid, 0x400, 8),
        ]);
        execute(q, l);
        Self {
            old_size,
            new_size,
            a,
            history: dispatch(FULL, true, &seed, &old),
            reader: dispatch(READ, false, &old, &mid),
            copy: dispatch(FULL, true, &mid, &new),
            seed,
            old,
            mid,
            new,
            sampler,
            live: buffer_with_flags(&LIVE, 0),
            quiet: buffer_with_flags(&QUIET, 0),
        }
    }

    fn bind(&self, l: &mut CommandList, d: &Dispatch) {
        l.set_compute_pipeline(d.p.clone());
        l.set_descriptor_heaps(d.h.gpu_base, self.sampler.gpu_base);
        l.compute_root.set_root_signature(d.p.rs.clone()).unwrap();
        l.compute_root.set_table(0, d.h.gpu_base).unwrap();
        l.compute_root.set_table(1, self.sampler.gpu_base).unwrap();
    }

    fn write_old(&self, [x, y, z]: [u32; 3]) -> (CommandList, Transfer) {
        let mut l = begin(&self.a);
        self.bind(&mut l, &self.history);
        l.dispatch(x, y, z).unwrap();
        let t = snapshot(&mut l, &self.old, 8);
        l.barrier_list(&[transition(&self.old, 8, 0x40)]);
        l.close().unwrap();
        (l, t)
    }

    fn seed(&self, q: &Queue) {
        let (l, t) = self.write_old(grid(self.old_size));
        q.try_submit(&[&l.cb]).unwrap();
        q.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        check(&t, self.old_size, |_, _| 1);
    }

    fn read(&self, l: &mut CommandList, live: bool) {
        self.reader.bind(l);
        indirect(l, if live { &self.live } else { &self.quiet });
        l.barrier_list(&[transition(&self.mid, 8, 0x40)]);
    }

    fn store(&self, l: &mut CommandList, d: &Dispatch, [x, y, z]: [u32; 3]) {
        l.barrier_list(&[transition(&self.new, 0x400, 8)]);
        self.bind(l, d);
        l.dispatch(x, y, z).unwrap();
    }

    fn pair(&self) -> CommandList {
        let mut l = begin(&self.a);
        self.read(&mut l, true);
        self.store(&mut l, &self.copy, grid(self.new_size));
        l.close().unwrap();
        l
    }
}

fn readback(q: &Queue, old_size: [u32; 3], new_size: [u32; 3], live: bool, explicit: bool) {
    eprintln!("sampled handoff {old_size:?} to {new_size:?} live={live} explicit={explicit}");
    let f = Case::sized(q, old_size, new_size);
    let mut l = begin(&f.a);
    if live {
        // On this path the second operation also has the ordinary private
        // grid used by the empty-dispatch check. It must really run.
        f.reader.bind(&mut l);
        indirect(&mut l, &f.quiet);
        l.barrier();
    }
    f.read(&mut l, live);
    let _init = explicit.then(|| {
        l.aliasing_barrier(Some(&f.old), Some(&f.new));
        Transfer::upload(&mut l, &f.new, &pixels(new_size, |_, _| 4))
    });
    f.store(&mut l, &f.copy, grid(new_size));
    let mid = snapshot(&mut l, &f.mid, 0x40);
    let dst = snapshot(&mut l, &f.new, 8);
    l.close().unwrap();

    let (write, old) = f.write_old(grid(old_size));
    let gate = Gate::hold(q);
    q.try_submit(&[&write.cb]).unwrap();
    if !explicit {
        decline(q, &l, NO_WRITE);
    }
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    check(&old, old_size, |_, _| 1);
    let before = WARNINGS.lock().unwrap().len();
    if !explicit {
        // The closed lists read final descriptors. A different input,
        // even an identically sized, live placement, loses the link.
        f.copy.srv(0, &f.seed);
        decline(q, &l, NO_LINK);
        f.copy.srv(0, &f.old);
        decline(q, &l, "in one operation");
        f.copy.srv(0, &f.mid);
    }
    after_feedback(|| q.try_submit(&[&l.cb]));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    let expected = |x, y| {
        if live && x < LIVE[0] && y < LIVE[1] {
            1
        } else {
            3
        }
    };
    check(&mid, INPUT, expected);
    check(&dst, new_size, expected);
    {
        let warnings = WARNINGS.lock().unwrap();
        let added = &warnings[before..];
        assert_eq!(added.len(), if explicit { 0 } else { 2 });
        if !explicit {
            assert!(added
                .iter()
                .any(|s| s.contains("Indirect work may have skipped both")));
            assert!(added.iter().any(|s| s
                .contains("Confirmed unconditional direct store with a whole fixed-level input")));
        }
    }
    if !explicit {
        // The two aliases now share the last batch. Neither order is proved.
        decline(q, &f.pair(), NO_WRITE);
    }
}

fn failed_history(q: &Queue) {
    let f = Case::new(q);
    let pair = f.pair();
    decline(q, &pair, NO_WRITE);
    let (write, old) = f.write_old(grid(OLD));
    crate::mip::reject_after(q, &write);
    // Real writes reached memory, but this Execute also failed a GPU check.
    check(&old, OLD, |_, _| 1);
    decline(q, &pair, NO_WRITE);
}

fn partial_history(q: &Queue) {
    let f = Case::new(q);
    let [x, y, _] = grid(OLD);
    let (write, old) = f.write_old([x, y - 1, 1]);
    q.try_submit(&[&write.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    check(&old, OLD, |_, row| if row < 5 * (y - 1) { 1 } else { 2 });
    decline(q, &f.pair(), NO_WRITE);
}

fn refusal(q: &Queue, f: &Case, live: bool) {
    let partial = dispatch(PARTIAL, true, &f.mid, &f.new);
    let [x, y, z] = grid(f.new_size);
    for (d, groups, why) in [
        (&f.copy, [x - 1, y, z], "does not cover"),
        (&f.copy, [x, y - 1, z], "does not cover"),
        (&f.copy, [x, y, 2], MISSING),
        (&partial, [x, y, z], MISSING),
    ] {
        let mut l = begin(&f.a);
        f.read(&mut l, live);
        f.store(&mut l, d, groups);
        l.close().unwrap();
        decline(q, &l, why);
    }

    // Either intervening use destroys the exact association. The old
    // allocation must also stay inaccessible after a successful transfer.
    for (r, why) in [(&f.mid, NO_LINK), (&f.old, MISSING)] {
        let mut l = begin(&f.a);
        f.read(&mut l, live);
        let _intervening = snapshot(&mut l, r, 0x40);
        f.store(&mut l, &f.copy, grid(f.new_size));
        l.close().unwrap();
        decline(q, &l, why);
    }
    // Both allocations still have tags, but they now refer to different
    // steps. Neither the register numbers nor the shader identity suffice.
    let unrelated = dispatch(READ, false, &f.seed, &f.mid);
    let mut l = begin(&f.a);
    f.read(&mut l, live);
    l.barrier_list(&[transition(&f.mid, 0x40, 8)]);
    unrelated.bind(&mut l);
    indirect(&mut l, &f.quiet);
    l.barrier_list(&[transition(&f.mid, 8, 0x40)]);
    f.store(&mut l, &f.copy, grid(f.new_size));
    l.close().unwrap();
    decline(q, &l, NO_LINK);

    let mut first = begin(&f.a);
    f.read(&mut first, live);
    first.close().unwrap();
    let mut last = begin(&f.a);
    f.store(&mut last, &f.copy, grid(f.new_size));
    last.close().unwrap();
    let e = q.try_submit(&[&first.cb, &last.cb]).unwrap_err();
    assert!(e.contains(MISSING), "{e}");

    let mut l = begin(&f.a);
    f.read(&mut l, live);
    f.store(&mut l, &f.copy, grid(f.new_size));
    let _tail = snapshot(&mut l, &f.old, 0x40);
    l.close().unwrap();
    decline(q, &l, MISSING);

    let predicate = buffer(&[1, 0]);
    let mut l = begin(&f.a);
    f.read(&mut l, live);
    l.set_predication_buffer(IndirectBuffer::new(&predicate, 0).unwrap(), 1)
        .unwrap();
    f.store(&mut l, &f.copy, grid(f.new_size));
    l.close().unwrap();
    decline(q, &l, MISSING);
}

pub(super) fn run(q: &Queue) {
    for live in [true, false] {
        readback(q, OLD, NEW, live, true);
        readback(q, OLD, NEW, live, false);
    }
    failed_history(q);
    partial_history(q);
    let f = Case::new(q);
    f.seed(q);
    refusal(q, &f, true);
    order::run(q);
}
