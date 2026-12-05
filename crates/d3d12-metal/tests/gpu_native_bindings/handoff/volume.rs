use super::*;
use std::{sync::mpsc, time::Duration};

const FIXED: &[u8] = include_bytes!("../../../../dxil-metal/tests/fixtures/volume_fixed.cs.dxil");
const SHIFT: &[u8] = include_bytes!("../../../../dxil-metal/tests/fixtures/volume_shifted.cs.dxil");
const CONDITIONAL: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/volume_conditional.cs.dxil");
const PERMUTED: &[u8] =
    include_bytes!("../../../../dxil-metal/tests/fixtures/volume_permuted.cs.dxil");
const OLD: [u32; 3] = [6, 4, 4];
const NEW: [u32; 3] = [5, 3, 3];
const GRID: [u32; 3] = [2, 2, 2];

// Finite, exactly representable R11G11B10_FLOAT triples. Distinct rows,
// planes and padding distinguish an omitted dispatch from a complete copy.
fn texels([w, h, d]: [u32; 3], transposed: bool) -> Vec<u8> {
    let mut v = Vec::new();
    for z in 0..d {
        for y in 0..h {
            for x in 0..w {
                let (y, z) = if transposed { (z, y) } else { (y, z) };
                let t = (0x3c0 + x) | ((0x3c0 + y) << 11) | ((0x1e0 + z) << 22);
                v.extend(t.to_le_bytes());
            }
        }
    }
    v
}
struct Volumes {
    a: CommandAllocator,
    old: Box<Resource>,
    mid: Box<Resource>,
    dst: Box<Resource>,
    first: Dispatch,
    last: Dispatch,
    cb: Box<Resource>,
}
impl Volumes {
    fn new(q: &Queue, code: &[u8]) -> Self {
        let a = CommandAllocator::new(ListType::Direct).unwrap();
        let old = placed(image(26, OLD, UAV), None);
        let mid = placed(image(26, NEW, UAV), None);
        let dst = placed(mid.desc, Some(&old));
        let cb = shared(256, heap_type::UPLOAD);
        write(&cb, &[0; 64]);
        // Transpose the payload so accidentally retaining the old bytes
        // cannot satisfy the final copy oracle.
        let first = Dispatch::new(PERMUTED, &[&old], &[&mid], None);
        let last = Dispatch::new(code, &[&mid], &[&dst], Some(&cb));
        let mut l = begin(&a);
        let _upload = Transfer::upload(&mut l, &old, &texels(OLD, false));
        l.barrier_list(&[transition(&old, 0x400, 0x840), transition(&mid, 0, 8)]);
        execute(q, l);
        Self {
            a,
            old,
            mid,
            dst,
            first,
            last,
            cb,
        }
    }
    fn prior(&self, l: &mut CommandList) {
        self.first.run(l, GRID);
        l.barrier_list(&[transition(&self.mid, 8, 0x840), transition(&self.dst, 0, 8)]);
    }
    fn pair(&self) -> CommandList {
        let mut l = begin(&self.a);
        self.prior(&mut l);
        self.last.run(&mut l, GRID);
        l
    }
    fn result(&self, l: &mut CommandList) -> Transfer {
        l.barrier_list(&[transition(&self.dst, 8, 0x800)]);
        Transfer::download(l, &self.dst)
    }
}

// CPU changes behind the queue wait are legal. The guard must see them at
// the point of execution. A failed check suppresses the original dispatch,
// delivers the error before the subsequent signal, and does not roll back
// the already ordered predecessor or cancel unrelated later commands.
fn late(q: &Queue, deny: bool, callback: bool) {
    eprintln!("late deny={deny} callback={callback}");
    let f = Volumes::new(q, SHIFT);
    write(&f.cb, &[0, 0, 0, 0, u32::from(!deny), 0, 0]);
    let mut l = f.pair();
    let mid = Transfer::download(&mut l, &f.mid);
    let done = Arc::new(Fence::new(0).unwrap());
    let wait = Fence::new(0).unwrap();
    let (tx, rx) = mpsc::channel();
    l.close().unwrap();
    q.wait(&wait, 1);
    let submitted = if callback {
        let mut batch = q.begin_prepare(0);
        q.prepare_list(&mut batch, &mut l, 0);
        let completed = done.clone();
        q.try_submit_prepared_with_native_fault(batch, move |e| {
            tx.send((completed.completed(), e)).unwrap();
        })
        .map(|_| ())
    } else {
        q.try_submit(&[&l.cb]).map(|_| ())
    };
    drop(l);
    q.signal(&done, 1);
    write(&f.cb, &[0, 0, 0, 0, 0, 0, u32::from(deny)]);
    wait.signal_cpu(1);
    submitted.unwrap();
    assert!(done.wait_cpu(1, 10_000));
    let error = if callback {
        assert_eq!(q.take_submission_error(), None);
        let (value, e) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(value, 0);
        Some(e)
    } else {
        q.take_submission_error()
    };
    if deny {
        let e = error.unwrap();
        assert!(
            e.contains("GPU origin check")
                && e.contains("observed [1, 0, 0]")
                && e.contains("dispatched [0, 0, 0]"),
            "{e}"
        );
    } else {
        assert_eq!(error, None);
    }
    assert_eq!(mid.read(), texels(NEW, true));
    let mut read = begin(&f.a);
    let got = if deny {
        Transfer::download(&mut read, &f.old)
    } else {
        f.result(&mut read)
    };
    execute(q, read);
    assert_eq!(got.read(), texels(if deny { OLD } else { NEW }, !deny));
}

// An explicit activation remains independent of the compatibility guard.
// A shifted copy can legally leave the first column of a fully uploaded
// target alone. The predecessor must also be readable through an ordinary
// UAV -> COPY_SOURCE transition without any candidate in that list.
fn explicit(q: &Queue) {
    let f = Volumes::new(q, SHIFT);
    let mut l = begin(&f.a);
    f.first.run(&mut l, GRID);
    l.barrier_list(&[transition(&f.mid, 8, 0x800)]);
    let mid = Transfer::download(&mut l, &f.mid);
    execute(q, l);
    assert_eq!(mid.read(), texels(NEW, true));

    let mut l = begin(&f.a);
    l.barrier_list(&[transition(&f.mid, 0x800, 8)]);
    f.first.run(&mut l, GRID);
    l.aliasing_barrier(Some(&f.old), Some(&f.dst));
    l.barrier_list(&[transition(&f.mid, 8, 0x40), transition(&f.dst, 0, 0x400)]);
    let mut expected = texels(NEW, true);
    let sentinel = 0x740e01c0u32.to_le_bytes();
    let _upload = Transfer::upload(&mut l, &f.dst, &sentinel.repeat(expected.len() / 4));
    for row in expected.chunks_exact_mut(NEW[0] as usize * 4) {
        row[..4].copy_from_slice(&sentinel);
    }
    l.barrier_list(&[transition(&f.dst, 0x400, 8)]);
    write(&f.cb, &[0, 0, 0, 0, 0, 0, 1]);
    f.last.run(&mut l, GRID);
    let got = f.result(&mut l);
    let before = WARNINGS.lock().unwrap().len();
    execute(q, l);
    assert_eq!(WARNINGS.lock().unwrap().len(), before);
    assert_eq!(got.read(), expected);
}

fn copied_origin(q: &Queue) {
    eprintln!("GPU copied origin");
    let f = Volumes::new(q, SHIFT);
    let gpu = shared(256, heap_type::DEFAULT);
    write(&f.cb, &[0, 0, 0, 0, 3]);
    let mut l = begin(&f.a);
    f.prior(&mut l);
    l.copy_buffer(&gpu, 0, &f.cb, 0, 256).unwrap();
    l.barrier_list(&[transition(&gpu, 0x400, 1)]);
    f.last.run(&mut l, GRID);
    l.close().unwrap();
    // The last descriptor changes after Close and points at GPU-written data.
    f.last.cbv(2, &gpu);
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    let error = q.take_submission_error().unwrap();
    assert!(error.contains("observed [0, 0, 3]"), "{error}");
    let mut l = begin(&f.a);
    let old = Transfer::download(&mut l, &f.old);
    execute(q, l);
    assert_eq!(old.read(), texels(OLD, false));
}

// The only prior operand naming dst is an ExecuteIndirect descriptor on
// another queue. No other image in the pair visits that queue. Read back
// only after refusal so a copy cannot supply the lifetime mark.
fn indirect_use(q: &Queue) {
    let f = Volumes::new(q, FIXED);
    let other = Queue::new(ListType::Direct, "prior indirect contact").unwrap();
    let input = placed(f.mid.desc, None);
    let write = Dispatch::new(FIXED, &[&input], &[&f.dst], None);
    let mut indirect = begin(&f.a);
    let _upload = Transfer::upload(&mut indirect, &input, &texels(NEW, true));
    indirect.barrier_list(&[transition(&input, 0x400, 0x40), transition(&f.dst, 0, 8)]);
    write.bind(&mut indirect);
    let args = buffer(&GRID);
    indirect
        .execute_indirect(
            &IndirectLayout::new(12, &[(arg::DISPATCH, [0; 3])]).unwrap(),
            1,
            args.gpu_va,
            None,
            None,
        )
        .unwrap();
    execute(&other, indirect);
    let mut l = f.pair();
    l.close().unwrap();
    decline(q, &l, "ordered contacts");
    let mut read = begin(&f.a);
    let value = f.result(&mut read);
    execute(q, read);
    assert_eq!(value.read(), texels(NEW, true));
}

fn retirement(q: &Queue) {
    let f = Volumes::new(q, SHIFT);
    let mut l = f.pair();
    let value = f.result(&mut l);
    l.close().unwrap();
    let mut retry = f.pair();
    retry.close().unwrap();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let accepted = q.try_submit(&[&l.cb]);
    f.dst.retire_native_access();
    let rejected = q.try_submit(&[&retry.cb]);
    drop((l, retry, f));
    gate.signal_cpu(1);
    accepted.unwrap();
    let e = rejected.unwrap_err();
    assert!(e.contains("released"), "{e}");
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(value.read(), texels(NEW, true));
}

fn refusals(q: &Queue) {
    eprintln!("volume refusals");
    for code in [CONDITIONAL, PERMUTED] {
        let f = Volumes::new(q, code);
        let mut l = f.pair();
        l.close().unwrap();
        decline(q, &l, MISSING);
    }
    let f = Volumes::new(q, FIXED);
    let mut l = begin(&f.a);
    f.prior(&mut l);
    f.last.run(&mut l, [1, 2, 2]);
    l.close().unwrap();
    decline(q, &l, "does not cover");
    let mut l = begin(&f.a);
    f.prior(&mut l);
    l.aliasing_barrier(Some(&f.old), Some(&f.mid));
    f.last.run(&mut l, GRID);
    l.close().unwrap();
    decline(q, &l, MISSING);
    let third = placed(f.dst.desc, Some(&f.old));
    let mut wrong = begin(&f.a);
    f.prior(&mut wrong);
    wrong.aliasing_barrier(Some(&f.old), Some(&third));
    f.last.run(&mut wrong, GRID);
    wrong.close().unwrap();
    decline(q, &wrong, MISSING);
    let mut split = begin(&f.a);
    f.prior(&mut split);
    split.close().unwrap();
    let mut end = begin(&f.a);
    f.last.run(&mut end, GRID);
    end.close().unwrap();
    assert!(q
        .try_submit(&[&split.cb, &end.cb])
        .unwrap_err()
        .contains(MISSING));
    let mut l = f.pair();
    let _forbidden = Transfer::download(&mut l, &f.old);
    l.close().unwrap();
    decline(q, &l, MISSING);
    let mut l = f.pair();
    l.close().unwrap();
    f.last.srv(0, &f.old);
    decline(q, &l, "in one operation");
    let other = placed(f.mid.desc, None);
    f.last.srv(0, &other);
    decline(q, &l, "still-active input");
    f.last.srv(0, &f.mid);
    let same = placed(f.old.desc, Some(&f.old));
    f.last.uav(1, &same);
    decline(q, &l, MISSING);
    unsafe {
        heap::write_uav(
            f.last.addr(1),
            Some(&f.dst),
            None,
            Some(&desc(&[26, 8, 0, 1, 2])),
        )
        .unwrap();
    }
    decline(q, &l, "partial 3D UAV W range");
    f.last.uav(1, &f.dst);
    // A later list rejects the batch. No lifetime mark is published.
    let mut tail = begin(&f.a);
    let _old = Transfer::download(&mut tail, &f.old);
    tail.close().unwrap();
    assert!(q
        .try_submit(&[&l.cb, &tail.cb])
        .unwrap_err()
        .contains(MISSING));
    let mut read = begin(&f.a);
    let value = f.result(&mut read);
    read.close().unwrap();
    q.try_submit(&[&l.cb, &read.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    assert_eq!(value.read(), texels(NEW, true));
}

#[path = "volume/growth.rs"]
mod growth;

pub(super) fn run(q: &Queue) {
    growth::run(q);
    explicit(q);
    refusals(q);
    late(q, false, false);
    late(q, true, false);
    late(q, true, true);
    copied_origin(q);
    indirect_use(q);
    retirement(q);
}
