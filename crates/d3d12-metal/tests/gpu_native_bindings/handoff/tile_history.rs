//! A real invalidating clear on a different placement from the last
//! possible reader. Every case starts with a nonzero incoming definition.
use super::*;
use d3d12_metal::{
    metal::{resource::allocation_info, swapchain::Swapchain},
    types::Rect,
};
use objc2_metal::{MTL4CommandBuffer, MTL4CommandEncoder, MTL4ComputeCommandEncoder};

const LARGE: [u32; 3] = [259, 173, 1];
const INITIAL: ClearValue = ClearValue::Float([4., 3., 2., 1.]);

fn queue() -> Arc<Queue> {
    Arc::new(Queue::new(ListType::Direct, "sparse history").unwrap())
}

fn named(f: &Case, r: &Resource) -> CommandList {
    let mut l = begin(&f.a);
    l.aliasing_barrier(None, Some(r));
    l.close().unwrap();
    l
}

fn raw(f: &Case) -> CommandList {
    let mut l = begin(&f.a);
    l.close().unwrap();
    l
}

fn initialize(f: &Case, r: &Resource, value: ClearValue) -> CommandList {
    let mut l = begin(&f.a);
    l.aliasing_barrier(None, Some(r));
    l.clear_uav(r, Some(&desc(&[10, 4])), value, &[]).unwrap();
    l
}

// The timeline can precede the physical callback. Append an independent
// positive control to the *same* list and wait until its last clear earns
// an ordinary transfer. A denial can no longer pass just on callback lag.
fn append_control(q: &Queue, l: &mut CommandList) -> Case {
    let control = Case::new(q, PAINT, false);
    reject(q, control.pair(), NO_WRITE);
    let r = &control.old;
    l.barrier_list(&[transition(r, 0x40, 8)]);
    l.clear_uav(r, Some(&desc(&[10, 4])), CLEAR, &[]).unwrap();
    l.barrier_list(&[transition(r, 8, 0x40)]);
    control
}

fn confirm(q: &Queue, control: Case) {
    let mut pair = control.pair();
    pair.close().unwrap();
    after_feedback(|| q.try_submit(&[&pair.cb]).map(|_| ())).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

pub(super) fn with_feedback(q: &Queue, mut l: CommandList) {
    let control = append_control(q, &mut l);
    execute(q, l);
    confirm(q, control);
}

fn initial(q: &Queue) -> (Case, Box<Resource>) {
    let large = placed(image(10, LARGE, RT | UAV), None);
    (initial_on(q, &large), large)
}

fn initial_on(q: &Queue, large: &Resource) -> Case {
    let f = Case::on_heap(q, PAINT, true, None, NEW, Some(large));
    // The old clear precedes the more recent, independently defined
    // incoming generation. The two-owner proof must fail.
    let mut l = initialize(&f, &f.new, INITIAL);
    let bytes = snapshot(&mut l, &f.new, 8);
    execute(q, l);
    assert_eq!(
        bytes.read(),
        encode_element(10, INITIAL).unwrap().repeat(count(NEW))
    );
    reject(q, f.pair(), NO_WRITE);
    f
}

fn extension(f: &Case) -> Resource {
    // This placement touches the witness alone, outside both operands.
    Resource::new_placed_default(
        f.old.placed_in.as_ref().unwrap(),
        allocation_info(&f.old.desc).unwrap().0,
        &f.new.desc,
        "witness extension",
    )
    .unwrap()
}

fn handled_clear(f: &Case, large: &Resource, matches: bool) -> (CommandList, DescriptorHeap) {
    // Consume the real staging handle, then overwrite it. Only the final
    // shader-visible publication at submission can complete this proof.
    let cpu = heap::new(1, false, "staging").unwrap();
    let gpu = heap::new(1, true, "visible").unwrap();
    let d = desc(&[10, 4]);
    unsafe { heap::write_uav(cpu.cpu_base, Some(large), None, Some(&d)).unwrap() };
    let clear = heap::ResolvedClear::capture(cpu.cpu_base, gpu.gpu_base, large, "test").unwrap();
    unsafe { heap::write_uav(cpu.cpu_base, Some(&f.new), None, Some(&d)).unwrap() };
    let mut l = begin(&f.a);
    l.aliasing_barrier(None, Some(large));
    l.set_descriptor_heaps(gpu.gpu_base, 0);
    l.clear_uav_resolved(large, clear, CLEAR, &[]).unwrap();
    let visible = if matches { large } else { &f.old };
    unsafe { heap::write_uav(gpu.cpu_base, Some(visible), None, Some(&d)).unwrap() };
    (l, gpu)
}

fn cleared(q: &Queue) -> (Case, Box<Resource>) {
    let (f, large) = initial(q);
    let mut l = initialize(&f, &large, CLEAR);
    let bytes = snapshot(&mut l, &large, 8);
    with_feedback(q, l);
    assert_eq!(
        bytes.read(),
        encode_element(10, CLEAR).unwrap().repeat(count(LARGE))
    );
    (f, large)
}

fn present(q: &Arc<Queue>, substitute: Option<Box<Resource>>) {
    // A real offscreen present owns a raw command buffer. The normal
    // source is committed. A substituted placed back buffer must lose
    // the history even here, where no capture was requested.
    let mut s = unsafe {
        Swapchain::new(std::ptr::null_mut(), q.clone(), 16, 16, 28, 2, &|f| f()).unwrap()
    };
    if let Some(r) = substitute {
        s.buffers[0] = Arc::from(r);
    }
    s.present(0).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

fn distinct_writer() {
    let q = queue();
    let (f, large) = initial(&q);
    // A smaller ordered sibling may also exist. Its real later clear
    // alone cannot satisfy this particular shrinking proof.
    let smaller = placed(image(10, [10, 7, 1], RT | UAV), Some(&f.old));
    with_feedback(&q, initialize(&f, &smaller, CLEAR));
    reject(&q, f.pair(), NO_WRITE);
    execute(&q, initialize(&f, &f.new, INITIAL));
    // The larger clear is the only subsequent write to these bytes.
    // Skip the indirect reader on the GPU. No claim about its contents.
    write(&f.prior, &[0, 1, 1]);
    f.set([1; 3], &[EDGE]);
    let mut l = f.pair();
    let result = snapshot(&mut l, &f.new, 8);
    let peer = snapshot(&mut l, &f.peer, 8);
    l.close().unwrap();
    let (mut clear, _gpu) = handled_clear(&f, &large, true);
    let control = append_control(&q, &mut clear);
    clear.close().unwrap();
    let gate = Gate::hold(&q);
    q.try_submit(&[&clear.cb]).unwrap();
    decline(&q, &l, NO_WRITE);
    drop(gate);
    q.wait_idle();
    confirm(&q, control);
    present(&q, None);
    // Even a named endpoint later in this Execute disqualifies a third
    // placement. A rejected attempt must neither spend nor create proof.
    let before = warnings();
    for suffix in [named(&f, &smaller), named(&f, &large), raw(&f)] {
        let error = q.try_submit(&[&l.cb, &suffix.cb]).unwrap_err();
        assert!(error.contains(NO_WRITE), "{error}");
        assert_eq!(warnings(), before);
    }
    after_feedback(|| q.try_submit(&[&l.cb]).map(|_| ())).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    let (target, other) = tile_bytes(NEW, 0, &[EDGE]);
    assert_eq!(result.read(), target);
    assert_eq!(peer.read(), other);
    assert_eq!(warnings(), before + 1);
    let msg = WARNINGS.lock().unwrap().last().unwrap().clone();
    for text in [
        "larger owner",
        "encoded whole UAV clear",
        "after incoming enqueue",
        "unspecified",
        "list[0]",
    ] {
        assert!(msg.contains(text), "{msg}");
    }
    reject(&q, f.pair(), NO_WRITE);
}

fn protected(grid: [u32; 3], words: &[u32], denied: bool) {
    let q = queue();
    let other = queue();
    let (f, large) = cleared(&q);
    // A real copy redefines the old reader's bytes without supplying
    // confirmed clear evidence. Check the mirror even on a guard miss.
    let old = encode_element(10, CLEAR).unwrap().repeat(count(OLD));
    let mut init = begin(&f.a);
    init.aliasing_barrier(None, Some(&f.old));
    init.barrier_list(&[transition(&f.old, 0x40, 0x400)]);
    let _upload = Transfer::upload(&mut init, &f.old, &old);
    init.barrier_list(&[transition(&f.old, 0x400, 0x40)]);
    execute(&q, init);
    let mut l = f.pair();
    let mirror = snapshot(&mut l, &f.mirror, 8);
    let peer = snapshot(&mut l, &f.peer, 8);
    let bytes = if denied {
        l.aliasing_barrier(Some(&f.new), Some(&f.old));
        snapshot(&mut l, &f.old, 0x40)
    } else {
        snapshot(&mut l, &f.new, 8)
    };
    l.close().unwrap();
    let before = warnings();
    let gate = Gate::hold(&q);
    after_feedback(|| q.try_submit(&[&l.cb]).map(|_| ())).unwrap();
    for r in [&large, &f.old, &f.new, &f.peer] {
        decline(&other, &named(&f, r), "unordered submission");
    }
    decline(&other, &raw(&f), "unordered submission");
    drop(large);
    let late = placed(f.new.desc, Some(&f.old));
    let tail = extension(&f);
    decline(&other, &named(&f, &late), "unordered submission");
    decline(&other, &named(&f, &tail), "unordered submission");
    assert_eq!(warnings(), before);
    // Neither the CPU shadow nor the grid present at admission decides.
    f.set(grid, words);
    drop(gate);
    q.wait_idle();
    assert_eq!(mirror.read(), old);
    if denied {
        let error = q.take_submission_error().unwrap();
        assert!(
            error.contains("GPU tile check")
                && error.contains("discard [0, 0, 0], dispatch [0, 0, 0]"),
            "{error}"
        );
        assert_eq!(warnings(), before);
        assert_eq!(bytes.read(), old);
        assert_eq!(peer.read(), peer_bytes());
        decline(&other, &named(&f, &late), "failed protected placement");
        decline(&other, &named(&f, &tail), "failed protected placement");
    } else {
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(warnings(), before + 1);
        let (expected, other_bytes) = tile_bytes(NEW, 0, words);
        assert_eq!(bytes.read(), expected);
        assert_eq!(peer.read(), other_bytes);
        other.try_submit(&[&named(&f, &late).cb]).unwrap();
        other.wait_idle();
        assert_eq!(other.take_submission_error(), None);
    }
}

fn failed_neighbor() {
    // One positive tile report cannot earn the new warning if another
    // report in the same physical submission fails.
    let q = queue();
    let (f, _large) = cleared(&q);
    write(&f.prior, &[0, 1, 1]);
    let miss = Case::new(&q, PAINT, true);
    miss.set([1; 3], &[PEER_ONLY]);
    let mut good = f.pair();
    good.close().unwrap();
    let mut bad = miss.pair();
    bad.close().unwrap();
    let before = warnings();
    after_feedback(|| q.try_submit(&[&good.cb, &bad.cb]).map(|_| ())).unwrap();
    q.wait_idle();
    assert!(q
        .take_submission_error()
        .unwrap()
        .contains("GPU tile check"));
    assert_eq!(warnings(), before);
    decline(&queue(), &named(&f, &f.new), "failed protected placement");
}

fn unrecorded_write() {
    let q = queue();
    let (f, _large) = cleared(&q);
    let src = placed(f.new.desc, None);
    execute(&q, initialize(&f, &src, INITIAL));
    // A real whole copy with no native recording can redefine incoming.
    // Both the source and the exact destination stay resident and alive.
    // The queue is idle on either side of this raw Metal operation.
    let l = begin(&f.a);
    let e = l.cb.computeCommandEncoder().unwrap();
    unsafe {
        e.copyFromTexture_toTexture(src.texture().unwrap(), f.new.texture().unwrap());
    }
    e.endEncoding();
    execute(&q, l);
    reject(&q, f.pair(), NO_WRITE);
    // Read only after the denial. Otherwise the readback itself would
    // be a tracked later contact and hide the bug.
    let mut l = begin(&f.a);
    let data = snapshot(&mut l, &f.new, 0x400);
    execute(&q, l);
    assert_eq!(
        data.read(),
        encode_element(10, INITIAL).unwrap().repeat(count(NEW))
    );
}

fn prior_gap() {
    // Run before any native recording exists in this fresh process. An
    // unknown submitted before creation can still be pending. Retiring
    // it later cannot restore those registrations' history.
    let other = queue();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = begin(&a);
    l.close().unwrap();
    let gate = Gate::hold(&other);
    other.try_submit(&[&l.cb]).unwrap();
    let large = placed(image(10, LARGE, RT | UAV), None);
    drop(gate);
    other.wait_idle();
    let q = queue();
    let f = initial_on(&q, &large);
    with_feedback(&q, initialize(&f, &large, CLEAR));
    reject(&q, f.pair(), NO_WRITE);
}

fn refusals() {
    let q = queue();
    let (f, large) = cleared(&q);
    let mut l = initialize(&f, &f.new, INITIAL);
    let bytes = snapshot(&mut l, &f.new, 8);
    execute(&q, l);
    reject(&q, f.pair(), NO_WRITE);
    assert_eq!(
        bytes.read(),
        encode_element(10, INITIAL).unwrap().repeat(count(NEW))
    );
    // Even when the clear follows it in list order, any contact with
    // incoming in the same admission disqualifies the clear.
    let mut l = initialize(&f, &f.new, INITIAL);
    l.aliasing_barrier(Some(&f.new), Some(&large));
    l.clear_uav(&large, Some(&desc(&[10, 4])), CLEAR, &[])
        .unwrap();
    with_feedback(&q, l);
    reject(&q, f.pair(), NO_WRITE);

    let (f, _large) = cleared(&q);
    let equivalent = placed(f.new.desc, Some(&f.old));
    execute(&q, initialize(&f, &equivalent, INITIAL));
    reject(&q, f.pair(), NO_WRITE);
    drop(equivalent);
    reject(&q, f.pair(), NO_WRITE);

    let (f, _large) = cleared(&q);
    let _shifted = extension(&f);
    reject(&q, f.pair(), NO_WRITE);

    let (f, large) = initial(&q);
    let (bad, _gpu) = handled_clear(&f, &large, false);
    with_feedback(&q, bad);
    reject(&q, f.pair(), NO_WRITE);

    let (f, large) = initial(&q);
    let mut partial = begin(&f.a);
    partial.aliasing_barrier(None, Some(&large));
    partial
        .clear_uav(
            &large,
            Some(&desc(&[10, 4])),
            CLEAR,
            &[Rect {
                left: 0,
                top: 0,
                right: LARGE[0] as i32 - 1,
                bottom: LARGE[1] as i32,
            }],
        )
        .unwrap();
    with_feedback(&q, partial);
    reject(&q, f.pair(), NO_WRITE);

    // The old reader must have an independently confirmed write.
    // Its real upload and a later possible binding are insufficient.
    let large = placed(image(10, LARGE, RT | UAV), None);
    let f = Case::on_heap(&q, PAINT, false, None, NEW, Some(&large));
    execute(&q, initialize(&f, &f.new, INITIAL));
    with_feedback(&q, initialize(&f, &large, CLEAR));
    reject(&q, f.pair(), NO_WRITE);

    let (f, large) = initial(&q);
    with_feedback(&queue(), initialize(&f, &large, CLEAR));
    reject(&q, f.pair(), NO_WRITE);

    let (f, _large) = cleared(&q);
    present(&q, Some(placed(image(28, [16, 16, 1], RT | UAV), None)));
    reject(&q, f.pair(), NO_WRITE);

    let (f, _large) = cleared(&q);
    q.try_submit(&[&raw(&f).cb]).unwrap();
    q.wait_idle();
    reject(&q, f.pair(), NO_WRITE);

    let (f, large) = cleared(&q);
    large.retire_native_access();
    reject(&q, f.pair(), NO_WRITE);
}

pub(super) fn run() {
    prior_gap();
    distinct_writer();
    protected([2, 1, 1], &[0, EDGE], false);
    protected([1; 3], &[PEER_ONLY], true);
    protected([0, 1, 1], &[0], true);
    failed_neighbor();
    unrecorded_write();
    refusals();
}
