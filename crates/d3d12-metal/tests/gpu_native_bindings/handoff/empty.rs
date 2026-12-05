//! A possible old SRV read, then a possible write and read of the same
//! overlapping image. None of these copy shaders has a tiled store proof.
use super::*;

struct Pair {
    f: Case,
    writer: Dispatch,
    reader: Dispatch,
    output: Box<Resource>,
}

fn dispatch(l: &mut CommandList, p: &Dispatch, args: &Resource) {
    p.bind(l);
    // A decoy zero CPU snapshot can prove neither permission nor failure.
    l.execute_indirect_buffers(
        &plain(),
        1,
        IndirectBuffer::new(args, 4).unwrap(),
        Some(&[0; 12]),
        None,
    )
    .unwrap();
}

impl Pair {
    fn new(q: &Queue) -> Self {
        Self::sized(q, NEW)
    }
    fn sized(q: &Queue, size: [u32; 3]) -> Self {
        // No confirmed earlier clear. These operations must never rely on
        // discard contents or acquire permission to invalidate the old data.
        let f = Case::sized(q, PAINT, false, None, size);
        let output = placed(f.new.desc, None);
        let copy = |src: &Resource, dst: &Resource| {
            let d = Dispatch {
                p: f.read.p.clone(),
                h: heap::new(2, true, "plain image copy").unwrap(),
            };
            d.srv(0, src);
            d.uav(1, dst);
            d
        };
        let writer = copy(&f.mirror, &f.new);
        let reader = copy(&f.new, &output);
        let mut init = begin(&f.a);
        let _data = Transfer::upload(&mut init, &output, &vec![0x37; count(size) * 8]);
        init.barrier_list(&[transition(&output, 0x400, 8)]);
        execute(q, init);
        Self {
            f,
            writer,
            reader,
            output,
        }
    }

    fn start(&self) -> CommandList {
        let mut l = begin(&self.f.a);
        self.f.reader(&mut l);
        l.barrier_list(&[transition(&self.f.mirror, 8, 0x40)]);
        l
    }

    fn record(&self, written: &Resource) -> CommandList {
        // Both commands read the *same* nonzero byte offset at different
        // times. A final overwrite makes even a post-submit snapshot wrong.
        let mut l = self.start();
        for (n, p) in [&self.writer, &self.reader].into_iter().enumerate() {
            l.copy_buffer(&self.f.args, 4, &self.f.upload, n as u64 * 12, 12)
                .unwrap();
            l.barrier_list(&[transition(&self.f.args, 0x400, 0x200)]);
            dispatch(&mut l, p, &self.f.args);
            if n == 0 {
                l.barrier_list(&[transition(written, 8, 0x40)]);
            } else {
                l.barrier_list(&[transition(written, 0x40, 8)]);
            }
            l.barrier_list(&[transition(&self.f.args, 0x200, 0x400)]);
        }
        l.copy_buffer(&self.f.args, 4, &self.f.upload, 24, 12)
            .unwrap();
        l
    }

    fn unchanged(&self, q: &Queue) {
        let mut l = begin(&self.f.a);
        let old = snapshot(&mut l, &self.f.old, 0x40);
        let mirror = snapshot(&mut l, &self.f.mirror, 0x40);
        let out = snapshot(&mut l, &self.output, 8);
        execute(q, l);
        assert_eq!(old.read(), vec![0x34; count(OLD) * 8]);
        assert_eq!(mirror.read(), old.read());
        assert_eq!(
            out.read(),
            vec![0x37; self.output.desc.Width as usize * self.output.desc.Height as usize * 8]
        );
    }
}

fn late(q: &Queue, grids: [[u32; 3]; 2], denied: Option<usize>) {
    late_pair(q, Pair::new(q), grids, denied);
}
fn late_pair(q: &Queue, p: Pair, grids: [[u32; 3]; 2], denied: Option<usize>) {
    let decoy = if denied.is_some() { [0, 1, 1] } else { [1; 3] };
    write(&p.f.upload, &[decoy; 3].concat());
    let mut l = p.record(&p.f.new);
    let final_args = shared(12, heap_type::READBACK);
    l.barrier_list(&[transition(&p.f.args, 0x400, 0x800)]);
    l.copy_buffer(&final_args, 0, &p.f.args, 4, 12).unwrap();
    // This ungranted use of the old owner must still be legal.
    let old = snapshot(&mut l, &p.f.old, 0x40);
    l.close().unwrap();
    let before = warnings();
    let gate = Fence::new(0).unwrap();
    let done = Arc::new(Fence::new(0).unwrap());
    let (tx, rx) = mpsc::channel();
    q.wait(&gate, 1);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut l, 0);
    let signal = done.clone();
    let accepted = q.try_submit_prepared_with_native_fault(batch, move |e| {
        tx.send((signal.completed(), e)).unwrap();
    });
    q.signal(&done, 1);
    let pending = warnings();
    write(&p.f.upload, &[grids[0], grids[1], decoy].concat());
    gate.signal_cpu(1);
    accepted.unwrap();
    assert_eq!(pending, before);
    assert!(done.wait_cpu(1, 10_000));
    assert_eq!(read::<3>(&final_args), decoy);
    assert_eq!(old.read(), vec![0x34; count(OLD) * 8]);
    if let Some(n) = denied {
        let (seen, error) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        eprintln!("expected denial {error}");
        assert_eq!(seen, 0, "diagnosis must precede guest success");
        assert!(error.contains("Required an empty GPU dispatch"), "{error}");
        assert!(
            error.contains(&format!("observed {:?}", grids[n])),
            "{error}"
        );
        assert!(error.contains("launch [0, 0, 0]"), "{error}");
    } else {
        assert!(rx.try_recv().is_err());
    }
    assert_eq!(q.take_submission_error(), None);
    let reports = WARNINGS.lock().unwrap()[before..].to_vec();
    assert_eq!(reports.len(), 2 - usize::from(denied.is_some()));
    for (n, grid) in grids.iter().enumerate() {
        if Some(n) != denied {
            assert!(reports
                .iter()
                .any(|s| s.contains(&format!("GPU grid {grid:?} at "))
                    && s.contains("No shader access, initialization or alias transfer")));
        }
    }
    p.unchanged(q);
}

fn clear(l: &mut CommandList, r: &Resource) {
    l.clear_uav(r, Some(&desc(&[10, 4])), CLEAR, &[]).unwrap();
}

fn permissions(q: &Queue) {
    let p = Pair::new(q);
    write(&p.f.upload, &[0; 9]);
    let other = placed(p.f.new.desc, Some(&p.f.mirror));
    let empty = buffer(&[99, 0, 1, 1]);
    let real = buffer(&[99, NEW[0], NEW[1], 1]);

    // The two empty commands cannot grant access to the incoming owner.
    // A later full initialization, by itself, still needs real permission.
    for wrong in [false, true] {
        let mut l = p.record(&p.f.new);
        if wrong {
            l.aliasing_barrier(Some(&p.f.new), Some(&p.f.old));
        }
        clear(&mut l, &p.f.new);
        reject(q, l, MISSING);
    }

    // A wrong explicit endpoint also ends the original reader evidence.
    let mut l = p.start();
    l.aliasing_barrier(Some(&p.f.old), Some(&other));
    dispatch(&mut l, &p.writer, &empty);
    reject(q, l, MISSING);

    // The mirror was a real UAV in the first command. A merely bound SRV
    // in an empty writer must not turn that write into reader evidence.
    let mut l = p.start();
    dispatch(&mut l, &p.writer, &empty);
    p.reader.srv(0, &other);
    dispatch(&mut l, &p.reader, &empty);
    reject(q, l, MISSING);
    p.reader.srv(0, &p.f.new);

    // A named grant on the mirror must survive its unused SRV binding.
    // Separately order and initialize new after *both* empty commands.
    // The final ordinary dispatch must actually copy the new clear.
    let before = warnings();
    let mut l = p.start();
    l.aliasing_barrier(Some(&p.f.mirror), Some(&other));
    dispatch(&mut l, &p.writer, &empty);
    l.barrier_list(&[transition(&p.f.new, 8, 0x40)]);
    dispatch(&mut l, &p.reader, &empty);
    l.barrier_list(&[transition(&p.f.new, 0x40, 8)]);
    clear(&mut l, &other);
    l.aliasing_barrier(Some(&p.f.old), Some(&p.f.new));
    clear(&mut l, &p.f.new);
    l.barrier_list(&[transition(&p.f.new, 8, 0x40)]);
    dispatch(&mut l, &p.reader, &real);
    let result = [(&other, 8), (&p.f.new, 0x40), (&p.output, 8)]
        .map(|(r, state)| snapshot(&mut l, r, state));
    execute(q, l);
    for bytes in result {
        assert_eq!(
            bytes.read(),
            encode_element(10, CLEAR).unwrap().repeat(count(NEW))
        );
    }
    assert_eq!(warnings(), before + 2);
}

fn repair(q: &Queue) {
    let p = Pair::new(q);
    let fresh = placed(p.f.new.desc, None);
    let mut init = begin(&p.f.a);
    let _fill = Transfer::upload(&mut init, &fresh, &vec![0x36; count(NEW) * 8]);
    init.barrier_list(&[transition(&fresh, 0x400, 8)]);
    execute(q, init);
    write(&p.f.upload, &[5, 3, 1, 8, 2, 1, 0, 0, 0]);
    let mut l = p.record(&fresh);
    l.close().unwrap();
    let before = warnings();
    let last = q.last_submitted();
    // Both copies have been routed to reports before the duplicate list
    // rejects this batch. Neither choice may survive a repaired admission.
    let e = q.try_submit(&[&l.cb, &l.cb]).unwrap_err();
    assert!(e.contains("already submitted"), "{e}");
    assert_eq!(q.last_submitted(), last);
    assert_eq!(warnings(), before);
    p.reader.uav(1, &p.f.old);
    decline(q, &l, "in one operation");
    p.reader.uav(1, &p.output);

    // Retarget both volatile slots after Close. There is no conflict now.
    // Verify every texel of each different nonempty grid and untouched tail.
    p.writer.uav(1, &fresh);
    p.reader.srv(0, &fresh);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    decline(q, &l, "already submitted");
    let mut read = begin(&p.f.a);
    let [old, first, second] = [(&p.f.old, 0x40), (&fresh, 8), (&p.output, 8)]
        .map(|(r, state)| snapshot(&mut read, r, state));
    execute(q, read);
    assert_eq!(old.read(), vec![0x34; count(OLD) * 8]);
    let (first, second) = (first.read(), second.read());
    for y in 0..NEW[1] {
        for x in 0..NEW[0] {
            let i = 8 * (y * NEW[0] + x) as usize;
            let a = if x < 5 && y < 3 { 0x34 } else { 0x36 };
            let b = if x < 8 && y < 2 { a } else { 0x37 };
            assert_eq!(first[i..i + 8], [a; 8]);
            assert_eq!(second[i..i + 8], [b; 8]);
        }
    }
    assert_eq!(warnings(), before);
}

// The real argument access must still consume permissions. Empty shader
// operands on a different heap must leave its first actual use available.
fn placements(q: &Queue) {
    use d3d12_metal::{metal::heap::Heap, types::HeapDesc};

    let p = Pair::new(q);
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 65536,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                Flags: 0xc0,
                ..Default::default()
            },
            "overlapping argument buffers",
        )
        .unwrap(),
    );
    let make =
        || Resource::new_placed_default(&heap, 0, &p.f.args.desc, "plain arguments").unwrap();
    let (args, sibling) = (make(), make());
    let zero = buffer(&[99, 0, 1, 1]);
    let nonzero = buffer(&[99, 4, 1, 1]);
    let mut init = begin(&p.f.a);
    init.copy_buffer(&args, 0, &zero, 0, 16).unwrap();
    init.barrier_list(&[transition(&args, 0x400, 0x200)]);
    execute(q, init);

    let mut l = p.start();
    l.copy_buffer(&sibling, 0, &zero, 0, 16).unwrap();
    dispatch(&mut l, &p.writer, &args);
    reject(q, l, MISSING);

    let mut l = p.start();
    l.barrier_list(&[transition(&args, 0x200, 0x400)]);
    l.copy_buffer(&args, 0, &zero, 0, 16).unwrap();
    l.barrier_list(&[transition(&args, 0x400, 0x200)]);
    l.aliasing_barrier(Some(&args), Some(&sibling));
    dispatch(&mut l, &p.writer, &args);
    l.copy_buffer(&sibling, 0, &nonzero, 0, 16).unwrap();
    reject(q, l, MISSING);

    let before = warnings();
    let mut l = p.start();
    dispatch(&mut l, &p.writer, &args);
    l.barrier_list(&[transition(&p.f.new, 8, 0x40)]);
    dispatch(&mut l, &p.reader, &args);
    l.aliasing_barrier(Some(&args), Some(&sibling));
    l.copy_buffer(&sibling, 0, &nonzero, 0, 16).unwrap();
    let other = placed(p.output.desc, Some(&p.output));
    clear(&mut l, &other);
    let got = snapshot(&mut l, &other, 8);
    execute(q, l);
    assert_eq!(warnings(), before + 2);
    assert_eq!(
        got.read(),
        encode_element(10, CLEAR).unwrap().repeat(count(NEW))
    );
}

fn refusals(q: &Queue) {
    let p = Pair::new(q);
    let zero = buffer(&[0; 9]);

    // Both operands conflict with separate possible readers. The narrow
    // exception cannot remove both conflicts, even on all-zero arguments.
    let second = Pair::new(q);
    let mut l = p.start();
    second.f.reader(&mut l);
    p.writer.srv(0, &second.f.new);
    dispatch(&mut l, &p.writer, &zero);
    reject(q, l, "empty dispatch requires one conflicting image");
    p.writer.srv(0, &p.f.mirror);

    for kind in ["count", "predicate", "multi", "stride"] {
        let mut l = p.start();
        p.writer.bind(&mut l);
        let b = IndirectBuffer::new(&zero, 0).unwrap();
        if kind == "predicate" {
            l.set_predication_buffer(b, 1).unwrap();
        }
        let layout = IndirectLayout::new(
            if kind == "stride" { 16 } else { 12 },
            &[(arg::DISPATCH, [0; 3])],
        )
        .unwrap();
        l.execute_indirect_buffers(
            &layout,
            if kind == "multi" { 2 } else { 1 },
            b,
            None,
            (kind == "count").then_some(b),
        )
        .unwrap();
        reject(q, l, MISSING);
    }
    let mut l = p.start();
    p.writer.bind(&mut l);
    assert!(l
        .execute_indirect(&plain(), 1, zero.gpu_va + 1, None, None)
        .unwrap_err()
        .contains("alignment"));
    // The malformed raw command was rejected before recording.
    l.close().unwrap();

    let mut l = p.record(&p.f.new);
    l.close().unwrap();
    p.output.retire_native_access();
    decline(q, &l, "released");
}

// The raw queue also diagnoses a nonempty attempt, even if neither
// admitted command may run. It reports the first failure exactly once.
fn both_denied(q: &Queue) {
    let p = Pair::new(q);
    write(&p.f.upload, &[3, 2, 1, 4, 3, 1, 0, 1, 1]);
    let before = warnings();
    let mut l = p.record(&p.f.new);
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    let e = q.take_submission_error().unwrap();
    assert!(
        e.contains("Required an empty GPU dispatch") && e.contains("observed [3, 2, 1]"),
        "{e}"
    );
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(warnings(), before);
    p.unchanged(q);
}

fn concurrent(q: &Queue) {
    let other = Queue::new(ListType::Direct, "competing grid claimant").unwrap();
    let p = Pair::new(q);
    let mut l = p.record(&p.f.new);
    l.close().unwrap();
    // Two independent retains of the very same closed Metal recording.
    // Submit the retained buffers through the ordinary raw queue API.
    let mut duplicate = CommandList::new(ListType::Direct).unwrap();
    duplicate.cb = l.cb.clone();
    let gate = Fence::new(0).unwrap();
    let start = std::sync::Barrier::new(2);
    q.wait(&gate, 1);
    other.wait(&gate, 1);
    let before = warnings();
    let submit = |queue: &Queue, list: CommandList| {
        start.wait();
        queue.try_submit(&[&list.cb]).map(|_| ())
    };
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| submit(q, l));
        let b = s.spawn(|| submit(&other, duplicate));
        let result = (a.join(), b.join());
        write(&p.f.upload, &[0; 9]);
        gate.signal_cpu(1);
        result
    });
    q.wait_idle();
    other.wait_idle();
    match (a.unwrap(), b.unwrap()) {
        (Ok(()), Err(e)) | (Err(e), Ok(())) => assert!(e.contains("already submitted"), "{e}"),
        result => panic!("expected exactly one accepted recording, got {result:?}"),
    }
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(other.take_submission_error(), None);
    assert_eq!(warnings(), before + 2);
    p.unchanged(q);
}

pub(super) fn run(q: &Queue) {
    late(q, [[0, 1, 1], [7, 0, 1]], None);
    late(q, [[0, 0, 0], [2, 3, 0]], None);
    late(q, [[3, 2, 1], [0, 1, 1]], Some(0));
    late(q, [[0, 1, 1], [4, 3, 1]], Some(1));
    late(q, [[65536, 1, 0], [0, 1, 1]], Some(0));
    for (grids, denied) in [
        ([[0, 1, 1], [7, 0, 1]], None),
        ([[3, 2, 1], [0, 1, 1]], Some(0)),
        ([[0, 1, 1], [4, 3, 1]], Some(1)),
    ] {
        late_pair(q, Pair::sized(q, LARGER), grids, denied);
    }
    permissions(q);
    repair(q);
    placements(q);
    refusals(q);
    both_denied(q);
    concurrent(q);
}
