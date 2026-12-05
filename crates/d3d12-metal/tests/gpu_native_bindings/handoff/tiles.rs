//! Exercise the actual submitted placement walk. All expected pixels are
//! computed independently from the input list and the public fixture.
use super::*;
use d3d12_metal::metal::{
    clear::{encode_element, ClearValue},
    cmdlist::IndirectBuffer,
};
use std::{sync::mpsc, time::Duration};

#[path = "empty.rs"]
mod empty;
#[path = "tile_growth.rs"]
mod growth;
#[path = "tile_history.rs"]
mod history;
#[path = "pair.rs"]
mod pair;

const READ: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/image_tiles_readBack.cs.dxil");
const PAINT: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/image_tiles_paint.cs.dxil");
const STAMP: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/image_tiles_stamp.cs.dxil");
const RELAY: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/image_tiles_relay.cs.dxil");
const CONDITIONAL: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/image_tiles_conditional.cs.dxil");
const OLD: [u32; 3] = [24, 16, 1];
const NEW: [u32; 3] = [19, 11, 1];
const LARGER: [u32; 3] = [24, 400, 1];
// One tile can miss the conflicting output but hit the ordinary peer.
const PEER: [u32; 3] = [25, 17, 1];
const PEER_ONLY: u32 = 3 | (2 << 16);
const EDGE: u32 = 2 | (1 << 16);
const CAP: usize = 70;
const CLEAR: ClearValue = ClearValue::Float([0.25, 0.5, 1., 2.]);

fn count([w, h, _]: [u32; 3]) -> usize {
    (w * h) as usize
}
fn peer_bytes() -> Vec<u8> {
    (0..count(PEER)).map(|i| 1 + (i % 173) as u8).collect()
}
fn plain() -> IndirectLayout {
    IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap()
}
fn warnings() -> usize {
    WARNINGS.lock().unwrap().len()
}

struct Case {
    a: CommandAllocator,
    old: Box<Resource>,
    new: Box<Resource>,
    peer: Box<Resource>,
    mirror: Box<Resource>,
    read: Dispatch,
    paint: Dispatch,
    prior: Resource,
    upload: Resource,
    args: Box<Resource>,
    list: Box<Resource>,
}

impl Case {
    fn new(q: &Queue, shader: &[u8], clear: bool) -> Self {
        Self::with_source(q, shader, clear, None)
    }

    fn with_source(q: &Queue, shader: &[u8], clear: bool, source: Option<&Resource>) -> Self {
        Self::sized(q, shader, clear, source, NEW)
    }

    fn sized(
        q: &Queue,
        shader: &[u8],
        clear: bool,
        source: Option<&Resource>,
        size: [u32; 3],
    ) -> Self {
        Self::on_heap(q, shader, clear, source, size, None)
    }

    fn on_heap(
        q: &Queue,
        shader: &[u8],
        clear: bool,
        source: Option<&Resource>,
        size: [u32; 3],
        parent: Option<&Resource>,
    ) -> Self {
        Self::with_sizes(q, shader, clear, source, OLD, size, parent)
    }

    fn with_sizes(
        q: &Queue,
        shader: &[u8],
        clear: bool,
        source: Option<&Resource>,
        prior: [u32; 3],
        size: [u32; 3],
        parent: Option<&Resource>,
    ) -> Self {
        use d3d12_metal::metal::resource::allocation_info;

        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let previous = image(10, prior, RT | UAV);
        let incoming = image(10, size, RT | UAV);
        let bytes = |d| allocation_info(d).unwrap().0;
        let (old, new) = if bytes(&incoming) > bytes(&previous) {
            let new = placed(incoming, parent);
            (placed(previous, Some(&new)), new)
        } else {
            let old = placed(previous, parent);
            let new = placed(incoming, Some(&old));
            (old, new)
        };
        let peer = placed(image(61, PEER, RT | UAV), None);
        let mirror = placed(old.desc, None);
        let make = |code: &[u8], ranges: Vec<DescriptorRange>| {
            let slots = ranges.len() as u32;
            let rs = signature(vec![Param::DescriptorTable(ranges)], vec![]);
            let p = Arc::new(
                ComputePipeline::new_with_all_opts(rs, code, "tile test", true, true).unwrap(),
            );
            assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
            Dispatch {
                p,
                h: heap::new(slots, true, "tile views").unwrap(),
            }
        };
        let read = make(
            READ,
            vec![range(Class::Srv, 0, 0, 1, 0), range(Class::Uav, 3, 0, 1, 1)],
        );
        read.srv(0, &old);
        read.uav(1, &mirror);
        let mut ranges = vec![
            range(Class::Srv, 5, 0, 1, 0),
            range(Class::Uav, 3, 0, 1, 1),
            range(Class::Uav, 7, 0, 1, 2),
        ];
        if source.is_some() {
            ranges.push(range(Class::Srv, 0, 0, 1, 3));
        }
        let paint = make(shader, ranges);
        paint.uav(1, &new);
        paint.uav(2, &peer);
        if let Some(source) = source {
            paint.srv(3, source);
        }
        let mut init = begin(&a);
        // Both incoming allocations have a prior definition. The peer
        // stays defined. The positive case uses a later real clear of old
        // as evidence that new was invalidated.
        let _prior = Transfer::upload(&mut init, &new, &[0x35; 8].repeat(count(size)));
        let _peer = Transfer::upload(&mut init, &peer, &peer_bytes());
        init.barrier_list(&[
            transition(&new, 0x400, 8),
            transition(&peer, 0x400, 8),
            transition(&mirror, 0, 8),
        ]);
        execute(q, init);
        let mut init = begin(&a);
        init.aliasing_barrier(None, Some(&old));
        if clear {
            init.clear_uav(&old, Some(&desc(&[10, 4])), CLEAR, &[])
                .unwrap();
            init.barrier_list(&[transition(&old, 8, 0x40)]);
            execute(q, init);
        } else {
            let _copy = Transfer::upload(&mut init, &old, &[0x34; 8].repeat(count(prior)));
            init.barrier_list(&[transition(&old, 0x400, 0x40)]);
            execute(q, init);
        }
        let f = Self {
            a,
            old,
            new,
            peer,
            mirror,
            read,
            paint,
            prior: buffer(&prior),
            upload: buffer(&[0; CAP + 10]),
            args: shared(32, heap_type::DEFAULT),
            list: shared(4 * (CAP + 2), heap_type::DEFAULT),
        };
        f.set_list(&f.list, 4);
        f.set([1, 1, 1], &[0]);
        f
    }

    // The committed upload is only a blit source. Keep it alive ourselves
    // while testing retirement of all the admitted bindings.
    fn release_bindings(self) -> Resource {
        self.upload
    }

    fn set_list(&self, list: &Resource, stride: u32) {
        let d = desc(&[0, 1, 5768, 0, 1, 0, (CAP * 4) as u32 / stride, stride, 0]);
        unsafe { heap::write_srv(self.paint.addr(0), Some(list), Some(&d)).unwrap() };
    }

    fn set(&self, grid: [u32; 3], words: &[u32]) {
        // Valid decoys before and after the SRV. The effective argument
        // record also starts at a nonzero byte offset.
        let mut src = [0; CAP + 10];
        src[0] = 1;
        src[1..4].copy_from_slice(&grid);
        src[9..9 + CAP].fill(u32::MAX);
        src[9..9 + words.len()].copy_from_slice(words);
        write(&self.upload, &src);
    }

    fn reader(&self, l: &mut CommandList) {
        self.read.bind(l);
        l.execute_indirect_buffers(
            &plain(),
            1,
            IndirectBuffer::new(&self.prior, 0).unwrap(),
            None,
            None,
        )
        .unwrap();
    }

    fn inputs(&self, l: &mut CommandList) {
        l.copy_buffer(&self.args, 0, &self.upload, 0, 32).unwrap();
        l.copy_buffer(&self.list, 0, &self.upload, 32, self.list.desc.Width)
            .unwrap();
        l.barrier_list(&[
            transition(&self.args, 0x400, 0x200),
            transition(&self.list, 0x400, 0x40),
        ]);
        self.paint.bind(l);
    }

    fn writer(&self, l: &mut CommandList) {
        self.inputs(l);
        // A stale CPU shadow must not authorize or suppress a launch.
        l.execute_indirect_buffers(
            &plain(),
            1,
            IndirectBuffer::new(&self.args, 4).unwrap(),
            Some(&[0; 12]),
            None,
        )
        .unwrap();
    }

    fn pair(&self) -> CommandList {
        let mut l = begin(&self.a);
        self.reader(&mut l);
        self.writer(&mut l);
        l
    }

    fn check(&self, q: &Queue, target: &Resource, fill: u8, words: &[u32], denied: bool) {
        let mut l = begin(&self.a);
        let earlier = snapshot(&mut l, &self.mirror, 8);
        let result = if denied {
            snapshot(&mut l, &self.old, 0x40)
        } else {
            snapshot(&mut l, target, 8)
        };
        let other = snapshot(&mut l, &self.peer, 8);
        execute(q, l);
        let old = encode_element(10, CLEAR).unwrap().repeat(count(OLD));
        assert_eq!(
            earlier.read(),
            old,
            "earlier reader must finish before initialization"
        );
        if denied {
            assert_eq!(result.read(), old, "denied transfer changed the old owner");
            assert_eq!(other.read(), peer_bytes());
        } else {
            let (expected, peer) = tile_bytes(NEW, fill, words);
            assert_eq!(result.read(), expected, "tiled writes or discard holes");
            assert_eq!(other.read(), peer, "ordinary peer and its defined holes");
        }
    }
}

fn tile_bytes(size: [u32; 3], fill: u8, words: &[u32]) -> (Vec<u8>, Vec<u8>) {
    let mut peer = peer_bytes();
    let mut expected = vec![fill; 8 * count(size)];
    for &word in words {
        for lane in 0..64 {
            let x = (word & 65535) * 8 + lane % 8;
            let y = (word >> 16) * 8 + lane / 8;
            if x < size[0] && y < size[1] {
                let i = (y * size[0] + x) as usize * 8;
                let pixel = ClearValue::Float([(64 - lane) as f32, x as f32, y as f32, 1.]);
                expected[i..i + 8].copy_from_slice(&encode_element(10, pixel).unwrap());
            }
            if x < PEER[0] && y < PEER[1] {
                peer[(y * PEER[0] + x) as usize] = 255;
            }
        }
    }
    (expected, peer)
}

// Change both GPU copy sources after acceptance, behind a queue wait.
// Neither a zero grid nor out-of-view words can authorize initialization.
fn late(q: &Queue, grid: [u32; 3], words: &[u32], failure: Option<u32>, callback: bool) {
    let f = Case::new(q, PAINT, true);
    if failure.is_none() {
        f.set([0; 3], &[]);
    }
    // Resolve a volatile binding at Execute, including its generation.
    let unrelated = placed(f.new.desc, None);
    f.paint.uav(1, &unrelated);
    let mut l = f.pair();
    l.close().unwrap();
    f.paint.uav(1, &f.new);
    let before = warnings();
    let wait = Fence::new(0).unwrap();
    let done = Arc::new(Fence::new(0).unwrap());
    let (tx, rx) = mpsc::channel();
    // One denial checks that neither generation can be admitted on a
    // different queue until diagnosis, even though neither grid will open.
    let foreign = callback.then(|| {
        let other = Queue::new(ListType::Direct, "unordered tile user").unwrap();
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let lists = [(&f.old, 0x40), (&f.new, 8)].map(|(r, state)| {
            let mut l = begin(&a);
            let value = snapshot(&mut l, r, state);
            l.close().unwrap();
            (l, value)
        });
        (other, a, lists)
    });
    q.wait(&wait, 1);
    let accepted = after_feedback(|| {
        if callback {
            let mut batch = q.begin_prepare(0);
            q.prepare_list(&mut batch, &mut l, 0);
            let signal = done.clone();
            let tx = tx.clone();
            q.try_submit_prepared_with_native_fault(batch, move |e| {
                tx.send((signal.completed(), e)).unwrap();
            })
            .map(|_| ())
        } else {
            q.try_submit(&[&l.cb]).map(|_| ())
        }
    });
    drop(l);
    let blocked = foreign.as_ref().map(|(other, _, lists)| {
        lists
            .each_ref()
            .map(|(l, _)| other.try_submit(&[&l.cb]).map(|_| ()))
    });
    q.signal(&done, 1);
    f.set(grid, words);
    let pending = warnings();
    wait.signal_cpu(1);
    accepted.unwrap();
    if let Some(results) = blocked {
        for r in results {
            let e = r.unwrap_err();
            assert!(e.contains("reserved by an unordered submission"), "{e}");
        }
    }
    assert_eq!(pending, before);
    assert!(done.wait_cpu(1, 10_000));
    let error = if callback {
        assert_eq!(q.take_submission_error(), None);
        let (seen, e) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(seen, 0, "failure must precede the guest signal");
        Some(e)
    } else {
        q.take_submission_error()
    };
    if let Some(status) = failure {
        let e = error.unwrap();
        eprintln!("expected denial {e}");
        for required in [
            "GPU tile check",
            &format!("status {status}"),
            &format!("grid {grid:?}"),
            "discard [0, 0, 0], dispatch [0, 0, 0]",
        ] {
            assert!(e.contains(required), "{e}");
        }
        assert_eq!(warnings(), before);
    } else {
        assert_eq!(error, None);
        assert_eq!(warnings(), before + 1);
        let message = WARNINGS.lock().unwrap().last().unwrap().clone();
        for required in [
            "without a D3D aliasing barrier",
            "unspecified",
            "later reads",
            "transparent black",
            "list[69]",
        ] {
            assert!(message.contains(required), "{message}");
        }
    }
    f.check(q, &f.new, 0, words, failure.is_some());
    // Both accepted transfers and suppressed attempts are contacts.
    // The same earlier invalidating clear must never authorize a retry.
    reject(q, f.pair(), "no confirmed ordered invalidation");
}

// Commit feedback and the queue timeline may arrive in either order.
// Retry only an as-yet unconfirmed write, never an execution failure.
fn after_feedback(mut submit: impl FnMut() -> Result<(), String>) -> Result<(), String> {
    let until = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match submit() {
            Err(e)
                if e.contains("no confirmed ordered invalidation")
                    && std::time::Instant::now() < until =>
            {
                std::thread::yield_now();
            }
            result => return result,
        }
    }
}

fn explicit(q: &Queue) {
    for (grid, words) in [
        ([0, 1, 1], vec![]),
        ([1, 1, 1], vec![PEER_ONLY]),
        ([2, 1, 1], vec![0, EDGE]),
    ] {
        let f = Case::new(q, PAINT, true);
        let before = warnings();
        let mut l = begin(&f.a);
        f.reader(&mut l);
        l.aliasing_barrier(Some(&f.old), Some(&f.new));
        l.barrier_list(&[transition(&f.new, 8, 0x400)]);
        let _upload = Transfer::upload(&mut l, &f.new, &[0x38; 8].repeat(count(NEW)));
        l.barrier_list(&[transition(&f.new, 0x400, 8)]);
        f.set(grid, &words);
        f.writer(&mut l);
        execute(q, l);
        assert_eq!(warnings(), before);
        f.check(q, &f.new, 0x38, &words, false);
    }
}

// A later list crosses back without permission. This must reject the
// *whole* Execute after the exceptional arguments have been populated.
// Repair the live descriptor and retry the same recording. Neither the
// stale destination nor its enabled predicate may survive the rejection.
fn retry(q: &Queue) {
    let f = Case::new(q, PAINT, true);
    let fresh = placed(f.new.desc, None);
    let mut init = begin(&f.a);
    let _fill = Transfer::upload(&mut init, &fresh, &[0x37; 8].repeat(count(NEW)));
    init.barrier_list(&[transition(&fresh, 0x400, 8)]);
    execute(q, init);
    f.set([1; 3], &[PEER_ONLY]);
    let mut l = f.pair();
    l.close().unwrap();
    let mut back = begin(&f.a);
    let saved = snapshot(&mut back, &f.old, 0x40);
    back.close().unwrap();
    let before = warnings();
    let last = q.last_submitted();
    let error = q.try_submit(&[&l.cb, &back.cb]).unwrap_err();
    assert!(
        error.contains(MISSING) && !error.contains("handoff declined"),
        "{error}"
    );
    assert_eq!(q.last_submitted(), last);
    f.paint.uav(1, &fresh);
    q.try_submit(&[&l.cb, &back.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(warnings(), before);
    assert_eq!(
        saved.read(),
        encode_element(10, CLEAR).unwrap().repeat(count(OLD))
    );
    f.check(q, &fresh, 0x37, &[PEER_ONLY], false);
}

fn reject(q: &Queue, mut l: CommandList, reason: &str) {
    l.close().unwrap();
    decline(q, &l, reason);
}

// Transfer the *second* output instead, with a much larger old range.
// Its single in-bounds pixel lies outside the first image. All bytes of
// the already defined first image must survive. Also drop the recorded
// list and retire its list SRV while the accepted work waits on the GPU.
fn second_output(q: &Queue) {
    let f = Case::new(q, PAINT, true);
    let size = [513, 257, 1];
    let old = placed(image(61, size, RT | UAV), None);
    let next = placed(image(61, PEER, RT | UAV), Some(&old));
    let color = placed(f.new.desc, None);
    let mirror = placed(image(10, size, RT | UAV), None);
    let mut l = begin(&f.a);
    let _prior = Transfer::upload(&mut l, &next, &peer_bytes());
    let sentinel = [0x38; 8].repeat(count(NEW));
    let _defined = Transfer::upload(&mut l, &color, &sentinel);
    l.barrier_list(&[
        transition(&next, 0x400, 8),
        transition(&color, 0x400, 8),
        transition(&mirror, 0, 8),
    ]);
    execute(q, l);
    let mut l = begin(&f.a);
    l.aliasing_barrier(None, Some(&old));
    l.clear_uav(&old, Some(&desc(&[61, 4])), ClearValue::Float([1.; 4]), &[])
        .unwrap();
    l.barrier_list(&[transition(&old, 8, 0x40)]);
    execute(q, l);

    // Two earlier readers and two conflicting writes still must fail.
    let mut both = begin(&f.a);
    f.reader(&mut both);
    let other = Dispatch {
        p: f.read.p.clone(),
        h: heap::new(2, true, "second reader").unwrap(),
    };
    other.srv(0, &old);
    other.uav(1, &mirror);
    other.bind(&mut both);
    let grid = buffer(&size);
    both.execute_indirect_buffers(
        &plain(),
        1,
        IndirectBuffer::new(&grid, 0).unwrap(),
        None,
        None,
    )
    .unwrap();
    f.paint.uav(2, &next);
    f.writer(&mut both);
    reject(q, both, "exactly one conflicting allocation");

    write(&f.prior, &size);
    f.read.srv(0, &old);
    f.read.uav(1, &mirror);
    f.paint.uav(1, &color);
    f.set([1; 3], &[PEER_ONLY]);
    let mut l = f.pair();
    let result = [&mirror, &color, &next].map(|r| snapshot(&mut l, r, 8));
    l.close().unwrap();
    let mut later = f.pair();
    later.close().unwrap();
    let before = warnings();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = after_feedback(|| q.try_submit(&[&l.cb]).map(|_| ()));
    f.list.retire_native_access();
    let refused = q.try_submit(&[&later.cb]);
    let _upload = f.release_bindings();
    drop((l, later, other, grid, old, next, color, mirror));
    gate.signal_cpu(1);
    accepted.unwrap();
    let e = refused.unwrap_err();
    assert!(e.contains("released"), "{e}");
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(warnings(), before + 1);
    assert!(WARNINGS
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .contains("u7 space 0"));
    let [read, kept, target] = result.map(|t| t.read());
    let pixel = encode_element(10, ClearValue::Float([1., 0., 0., 1.])).unwrap();
    assert!(read == pixel.repeat(count(size)), "earlier whole R8 reader");
    assert_eq!(kept, sentinel);
    let mut expected = vec![0; count(PEER)];
    *expected.last_mut().unwrap() = 255;
    assert_eq!(target, expected);
}

// A paired writer also reads a different old image. That SRV can supply
// the next predecessor. Check that the single-output writer still needs
// its own lifetime evidence and a hit in its own list.
fn chained(q: &Queue) {
    enum Second {
        Transfer,
        Explicit,
        Miss,
    }
    for mode in [Second::Transfer, Second::Explicit, Second::Miss] {
        let explicit = matches!(mode, Second::Explicit);
        let miss = matches!(mode, Second::Miss);
        let last = Case::new(q, STAMP, false);
        let first = Case::with_source(q, RELAY, true, Some(&last.old));
        let before = warnings();
        let mut l = first.pair();
        let _fill = explicit.then(|| {
            l.aliasing_barrier(Some(&last.old), Some(&last.new));
            l.barrier_list(&[transition(&last.new, 8, 0x400)]);
            let t = Transfer::upload(&mut l, &last.new, &[0x37; 8].repeat(count(NEW)));
            l.barrier_list(&[transition(&last.new, 0x400, 8)]);
            t
        });
        last.set([if miss { 1 } else { 2 }, 1, 1], &[PEER_ONLY, EDGE]);
        last.writer(&mut l);
        l.close().unwrap();

        let source = if explicit {
            // The explicit path needs no prior invalidation.
            vec![0x34; 8]
        } else {
            // Reject the entire chain before publication. Only a real
            // subsequent clear of this older image can repair the history
            // used here. Retry exactly the same recording.
            decline(q, &l, "no confirmed ordered invalidation");
            let value = ClearValue::Float([0.75, 0.125, 0.5, 3.]);
            let mut clear = begin(&last.a);
            clear.barrier_list(&[transition(&last.old, 0x40, 8)]);
            clear
                .clear_uav(&last.old, Some(&desc(&[10, 4])), value, &[])
                .unwrap();
            clear.barrier_list(&[transition(&last.old, 8, 0x40)]);
            execute(q, clear);
            encode_element(10, value).unwrap()
        };
        after_feedback(|| q.try_submit(&[&l.cb]).map(|_| ())).unwrap();
        q.wait_idle();
        if miss {
            let e = q.take_submission_error().unwrap();
            assert!(
                e.contains("status 3") && e.contains("discard [0, 0, 0], dispatch [0, 0, 0]"),
                "{e}"
            );
        } else {
            assert_eq!(q.take_submission_error(), None);
        }
        {
            let warnings = WARNINGS.lock().unwrap();
            let issued = &warnings[before..];
            assert_eq!(issued.len(), 1 + usize::from(!explicit && !miss));
            assert!(issued[0].contains("list[0]"));
            if issued.len() == 2 {
                assert!(issued[1].contains("list[1]"));
            }
        }

        let mut copy = begin(&first.a);
        let [mirror, relay, peer, result, untouched] = [
            (&first.mirror, 8),
            (&first.new, 8),
            (&first.peer, 8),
            if miss {
                (&last.old, 0x40)
            } else {
                (&last.new, 8)
            },
            (&last.peer, 8),
        ]
        .map(|(r, state)| snapshot(&mut copy, r, state));
        execute(q, copy);
        assert_eq!(
            mirror.read(),
            encode_element(10, CLEAR).unwrap().repeat(count(OLD))
        );
        let mut a = vec![0; count(NEW) * 8];
        let mut expected_peer = peer_bytes();
        let mut b = vec![if explicit { 0x37 } else { 0 }; count(NEW) * 8];
        for y in 0..NEW[1] {
            for x in 0..NEW[0] {
                let i = (y * NEW[0] + x) as usize * 8;
                if x < 8 && y < 8 {
                    a[i..i + 8].copy_from_slice(&source);
                    expected_peer[(y * PEER[0] + x) as usize] = 255;
                }
                if x >= 16 && y >= 8 {
                    let lane = (y - 8) * 8 + (x - 16);
                    let pixel = ClearValue::Float([(64 - lane) as f32, x as f32, y as f32, 1.]);
                    b[i..i + 8].copy_from_slice(&encode_element(10, pixel).unwrap());
                }
            }
        }
        assert_eq!(relay.read(), a, "the second old image must be read first");
        assert_eq!(peer.read(), expected_peer);
        assert_eq!(
            result.read(),
            if miss { source.repeat(count(OLD)) } else { b }
        );
        assert_eq!(untouched.read(), peer_bytes());
    }
}

fn refusals(q: &Queue) {
    let unproven = Case::new(q, PAINT, false);
    reject(q, unproven.pair(), "no confirmed ordered invalidation");
    let single = Case::new(q, STAMP, false);
    reject(q, single.pair(), "no confirmed ordered invalidation");
    let conditional = Case::new(q, CONDITIONAL, true);
    reject(q, conditional.pair(), MISSING);

    let f = Case::new(q, PAINT, true);
    let mut l = begin(&f.a);
    f.reader(&mut l);
    l.aliasing_barrier(Some(&f.old), Some(&f.peer));
    f.writer(&mut l);
    reject(q, l, MISSING);

    let mut l = begin(&f.a);
    f.reader(&mut l);
    let _intervening = snapshot(&mut l, &f.old, 0x40);
    f.writer(&mut l);
    reject(q, l, MISSING);

    let mut l = begin(&f.a);
    l.aliasing_barrier(Some(&f.new), Some(&f.old));
    f.reader(&mut l);
    f.writer(&mut l);
    reject(q, l, "first use");

    let mut other = begin(&f.a);
    f.reader(&mut other);
    other.close().unwrap();
    let mut writer = begin(&f.a);
    f.writer(&mut writer);
    writer.close().unwrap();
    let e = q.try_submit(&[&other.cb, &writer.cb]).unwrap_err();
    assert!(e.contains(MISSING), "{e}");

    let mut l = begin(&f.a);
    f.read.run(&mut l, OLD);
    f.writer(&mut l);
    reject(q, l, MISSING);

    // No extension to a direct writer, a count, a predicate, a multi-command
    // signature or even padding between command records.
    let one = buffer(&[1, 0]);
    for kind in ["direct", "count", "predicate", "multi", "stride"] {
        let mut l = begin(&f.a);
        f.reader(&mut l);
        f.inputs(&mut l);
        if kind == "direct" {
            l.dispatch(1, 1, 1).unwrap();
        } else {
            if kind == "predicate" {
                l.set_predication_buffer(IndirectBuffer::new(&one, 0).unwrap(), 1)
                    .unwrap();
            }
            let layout = IndirectLayout::new(
                if kind == "stride" { 16 } else { 12 },
                &[(arg::DISPATCH, [0; 3])],
            )
            .unwrap();
            l.execute_indirect_buffers(
                &layout,
                if kind == "multi" { 2 } else { 1 },
                IndirectBuffer::new(&f.args, 4).unwrap(),
                None,
                (kind == "count").then(|| IndirectBuffer::new(&one, 0).unwrap()),
            )
            .unwrap();
        }
        reject(q, l, MISSING);
    }

    let simultaneous = placed(image(61, NEW, RT | UAV), Some(&f.old));
    f.paint.uav(2, &simultaneous);
    reject(q, f.pair(), "in one operation");
    f.paint.uav(2, &f.peer);

    let mut l = f.pair();
    l.close().unwrap();
    f.set_list(&f.list, 8);
    decline(q, &l, "stride");
    unsafe {
        let null = desc(&[0, 1, 5768, 0, 0, 0, CAP as u32, 4, 0]);
        heap::write_srv(f.paint.addr(0), None, Some(&null)).unwrap();
    }
    decline(q, &l, "missing tracked tile list");
    f.set_list(&f.list, 4);
    // Even a later *possible* contact ends the old invalidation proof.
    let mut touch = begin(&f.a);
    touch.aliasing_barrier(None, Some(&f.new));
    execute(q, touch);
    decline(q, &l, "no confirmed ordered invalidation");
}

#[test]
fn tiled_image_submission() {
    cached("handoff::tiles::tiled_image_submission", ordinary);
}

#[test]
fn tiled_image_history() {
    cached("handoff::tiles::tiled_image_history", history::run);
}

fn ordinary() {
    let q = Queue::new(ListType::Direct, "ordered tile witness").unwrap();
    explicit(&q);
    refusals(&q);
    retry(&q);
    second_output(&q);
    chained(&q);
    empty::run(&q);
    growth::run(&q);
    let mut words = [u32::MAX; CAP];
    words[0] = PEER_ONLY;
    words[CAP - 1] = EDGE;
    late(&q, [CAP as u32, 1, 1], &words, None, false);
    // The only valid tile lies one past the executed prefix.
    late(&q, [CAP as u32 - 1, 1, 1], &words, Some(3), true);
    for grid in [
        [0, 1, 1],
        [1, 2, 1],
        [1, 1, 0],
        [CAP as u32 + 1, 1, 1],
        [u32::MAX, 1, 1],
    ] {
        late(&q, grid, &[0], Some(2), false);
    }
    q.wait_idle();
}

fn cached(test: &str, run: fn()) {
    let Some(file) = env::var_os("PORT_TEST_NATIVE_CHILD") else {
        return cache_children(test);
    };
    log::set_logger(&Diagnostics).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    portable::activate();
    run();
    converters::assert_no_converters();
    let pipeline = ShaderPipeline::global().unwrap();
    let stats = pipeline.stats();
    eprintln!(
        "tiled compiles={} disk_hits={}",
        stats.compiles, stats.disk_hits
    );
    if env::var("PORT_SHADER_BACKEND").unwrap() == "cache-only" {
        assert_eq!(stats.compiles, 0);
        assert!(stats.disk_hits > 0);
    } else {
        assert!(stats.compiles > 0);
        let file = std::path::Path::new(&file);
        portable::utility(file.parent().unwrap());
        fs::write(file, pipeline.converter_fingerprint()).unwrap();
    }
}
