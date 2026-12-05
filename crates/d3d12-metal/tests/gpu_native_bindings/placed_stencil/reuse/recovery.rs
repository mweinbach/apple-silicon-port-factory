use super::*;

struct Trio {
    src: Resource,
    copy: Resource,
    replacement: Resource,
}
impl Trio {
    fn new() -> Self {
        let size = allocation_info(&texture_desc(LARGE, 20)).unwrap().0;
        let h = storage(size + 65536);
        Self {
            src: placed(&h, 65536, texture_desc(SMALL, 19)),
            copy: placed(&storage(size), 0, texture_desc(SMALL, 19)),
            replacement: placed(&h, 65536, texture_desc(LARGE, 20)),
        }
    }

    fn producer(&self, a: &CommandAllocator, stencil: Option<u8>) -> CommandList {
        let mut l = list(a);
        initialize(&mut l, &self.src);
        l.copy_resource(&self.copy, &self.src).unwrap();
        whole(&mut l, &self.replacement, 0.625, stencil);
        l.close().unwrap();
        l
    }
}

fn compute(a: &CommandAllocator, reader: &Reader, out: &Resource) -> CommandList {
    let mut l = list(a);
    reader.dispatch(&mut l, out);
    l.close().unwrap();
    l
}

fn check(out: &Resource) {
    assert_eq!(
        read::<10>(out),
        [GUARD, 37, 37, 37, 37, 213, 213, 213, 213, GUARD]
    );
}

fn draw(
    a: &CommandAllocator,
    src: &Resource,
    color: &Resource,
    pixels: &Resource,
    write: bool,
    count: u32,
) -> CommandList {
    use d3d12_metal::metal::cmdlist::CopyBox;
    let root = signature(vec![], vec![]);
    let state = |write| {
        pipeline(
            &root,
            include_bytes!("../../../fixtures/placed_stencil.ps.dxil"),
            DepthStencilState {
                depth_compare: MTLCompareFunction::Less,
                depth_write: write,
                ..DepthStencilState::without_depth_stencil()
            },
            20,
            1,
        )
    };
    let mut l = begin(a, 0, &root, TargetView::rtv(color, None).unwrap(), dsv(src));
    l.set_graphics_pipeline(state(false));
    // The vertex shader emits z=0. Map it to 1/2 between the two
    // authored depths and check actual test outcomes in both rows.
    l.set_viewports_raw(&[(0., 0., 8., 2., 0.5, 1.)]);
    unsafe {
        l.clear_rtv(&TargetView::rtv(color, None).unwrap(), [-1.; 4], &[])
            .unwrap()
    };
    l.draw(count, 1, 0, 0).unwrap();
    if write {
        // A second draw can change the effective state in the very same
        // encoder. The first read-only attachment cannot certify a writer.
        l.set_graphics_pipeline(state(true));
        l.draw(count, 1, 0, 0).unwrap();
    }
    l.barrier_list(&[transition(color, 4, 0x800)]);
    l.copy_texture_region(
        CopyLoc::Footprint(pixels, footprint(8, 2)),
        [0; 3],
        CopyLoc::Subresource(color, 0),
        Some(CopyBox {
            right: 8,
            bottom: 2,
            back: 1,
            ..Default::default()
        }),
    )
    .unwrap();
    l.barrier_list(&[transition(color, 0x800, 4)]);
    l.close().unwrap();
    l
}

pub(super) fn exercise(q: &Queue, reader: &Reader) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let r = Trio::new();
    let (one, two) = (buffer(&[GUARD; 10]), buffer(&[GUARD; 10]));
    reader.select(&r.copy);
    let first = compute(&a, reader, &one);
    let mut second = compute(&a, reader, &two);
    let color = color_target(r.src.desc);
    let pixels = buffer(&[GUARD; 128]);
    let test = draw(&a, &r.src, &color, &pixels, false, 3);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut second, 0);
    let producer = r.producer(&a, Some(91));
    reader.select(&r.src);
    let hold = Fence::new(0).unwrap();
    let signal = Fence::new(0).unwrap();
    q.wait(&hold, 1);
    let p = q.try_submit(&[&producer.cb]);
    q.signal(&signal, 3);
    let b = q.try_submit(&[&first.cb]);
    let d = q.try_submit(&[&test.cb]);
    let c = q.try_submit_prepared(batch);
    let pending = signal.completed();
    hold.signal_cpu(1);
    p.unwrap();
    b.unwrap();
    d.unwrap();
    assert_eq!(c.unwrap().submitted_cbs, 1);
    q.wait_idle();
    assert_eq!(pending, 0);
    assert_eq!(signal.completed(), 3);
    assert_eq!(q.take_submission_error(), None);
    check(&one);
    check(&two);
    for row in read::<128>(&pixels).chunks_exact(64) {
        assert_eq!(&row[..16], &[(-1f32).to_bits(); 16]);
        for rgba in row[16..32].chunks_exact(4) {
            assert_eq!(rgba, [2., 3., 5., 7.].map(f32::to_bits));
        }
        assert_eq!(&row[32..], &[GUARD; 32]);
    }
    let messages = warnings();
    assert_eq!(messages.len(), 4);
    for message in &messages[1..] {
        assert!(
            message.contains("Temporarily restored")
                && message.contains("independent whole copy")
                && message.contains("depth 0.625, stencil 91"),
            "{message}"
        );
    }
    let saved = Image::new(&r.copy.desc);
    let final_image = Image::new(&r.replacement.desc);
    let mut inspect = list(&a);
    saved.copy(&mut inspect, &r.copy, 0x400);
    final_image.copy(&mut inspect, &r.replacement, DS_WRITE);
    inspect.close().unwrap();
    q.try_submit(&[&inspect.cb]).unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    saved.check(|x| if x < 4 { (0.25, 37) } else { (0.75, 213) });
    final_image.check(|_| (0.625, 91));
}

fn finished(q: &Queue) {
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
}

fn established(q: &Queue, a: &CommandAllocator) -> Trio {
    let r = Trio::new();
    let producer = r.producer(a, None);
    q.try_submit(&[&producer.cb]).unwrap();
    finished(q);
    let messages = warnings();
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("unspecified stencil"));
    r
}

fn rejected(e: String, why: &str) {
    assert!(e.contains(why), "{e}");
    assert!(warnings().is_empty());
}

const INVALID: &str = "invalidated opaque depth placement";

// A failed admission must consume neither the current proof, nor the claim
// on a previously recorded list. A changed table is always checked again.
fn retry(q: &Queue, reader: &Reader) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let r = established(q, &a);
    let out = buffer(&[GUARD; 10]);
    let color = color_target(r.src.desc);
    let pixels = buffer(&[GUARD; 128]);
    let stale_pass = {
        let gone = Trio::new();
        draw(&a, &gone.src, &color, &pixels, false, 3)
    };
    let error = q.try_submit(&[&stale_pass.cb]).unwrap_err();
    assert!(
        error.contains("native descriptor admission")
            && error.contains("recorded resource is no longer live"),
        "{error}"
    );
    let writes = draw(&a, &r.src, &color, &pixels, true, 3);
    rejected(q.try_submit(&[&writes.cb]).unwrap_err(), INVALID);
    assert_eq!(read::<128>(&pixels), [GUARD; 128]);
    reader.select(&r.src);
    let mut recorded = compute(&a, reader, &out);
    let mut change = list(&a);
    whole(&mut change, &r.copy, 0.125, Some(11));
    change.close().unwrap();
    rejected(
        q.try_submit(&[&recorded.cb, &change.cb]).unwrap_err(),
        "conflicting contact",
    );
    rejected(
        q.try_submit(&[&change.cb, &recorded.cb]).unwrap_err(),
        INVALID,
    );
    // A release, grant or depth-only write cannot initialize both planes.
    let mut partial = list(&a);
    partial.aliasing_barrier(Some(&r.replacement), Some(&r.src));
    whole(&mut partial, &r.src, 0.125, None);
    denied(q, partial, INVALID);
    let mut rect = list(&a);
    rect.aliasing_barrier(None, Some(&r.src));
    unsafe {
        rect.clear_dsv(&dsv(&r.src), true, 0.125, true, 12, &[scissor(4)])
            .unwrap()
    };
    denied(q, rect, INVALID);
    let mut unrelated = list(&a);
    unrelated.aliasing_barrier(None, None);
    unrelated.close().unwrap();
    q.try_submit(&[&unrelated.cb]).unwrap();
    // Replace the descriptor after Close with a retired owner, then
    // repair it. No accepted previous table may leak into the second try.
    let stale = Trio::new();
    reader.select(&stale.src);
    stale.src.retire_native_access();
    rejected(q.try_submit(&[&recorded.cb]).unwrap_err(), "released");
    assert_eq!(read::<10>(&out), [GUARD; 10]);
    reader.select(&r.src);
    q.try_submit(&[&recorded.cb]).unwrap();
    finished(q);
    check(&out);
    assert_eq!(warnings().len(), 1);
    rejected(
        q.try_submit(&[&recorded.cb]).unwrap_err(),
        "already submitted",
    );
    // A new recording of the same logical draw needs its own proof. Check
    // that an empty draw leaves the color untouched apart from the clear.
    let empty = draw(&a, &r.src, &color, &pixels, false, 0);
    q.try_submit(&[&empty.cb]).unwrap();
    finished(q);
    for row in read::<128>(&pixels).chunks_exact(64) {
        assert_eq!(&row[..32], &[(-1f32).to_bits(); 32]);
        assert_eq!(&row[32..], &[GUARD; 32]);
    }
    // Zero vertices omit the draw entirely. Clearing only the separate
    // color attachment must leave the recovery proof intact.
    assert!(warnings().is_empty());
    write(&out, &[GUARD; 10]);
    recorded.begin(&a).unwrap();
    reader.dispatch(&mut recorded, &out);
    recorded.close().unwrap();
    q.try_submit(&[&recorded.cb]).unwrap();
    finished(q);
    check(&out);
    assert_eq!(warnings().len(), 1);
    q.try_submit(&[&change.cb]).unwrap();
    finished(q);
    let stale = compute(&a, reader, &out);
    rejected(q.try_submit(&[&stale.cb]).unwrap_err(), INVALID);
}

fn expiration(q: &Queue, reader: &Reader) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    for cause in [
        "target write",
        "copy alias",
        "target alias",
        "named",
        "retire copy",
        "retire target",
    ] {
        let r = established(q, &a);
        let out = buffer(&[GUARD; 10]);
        reader.select(&r.src);
        let late = compute(&a, reader, &out);
        let mut l = list(&a);
        let third = if cause == "copy alias" {
            placed(r.copy.placed_in.as_ref().unwrap(), 0, r.copy.desc)
        } else {
            placed(r.src.placed_in.as_ref().unwrap(), 65536, r.src.desc)
        };
        let why = match cause {
            "target write" => {
                whole(&mut l, &r.replacement, 0.125, Some(112));
                INVALID
            }
            "copy alias" | "target alias" => {
                l.aliasing_barrier(None, Some(&third));
                whole(&mut l, &third, 0.125, Some(112));
                INVALID
            }
            "named" => {
                l.aliasing_barrier(Some(&r.replacement), Some(&r.src));
                INVALID
            }
            "retire copy" => {
                r.copy.retire_native_access();
                "no longer live"
            }
            "retire target" => {
                r.replacement.retire_native_access();
                "no longer live"
            }
            _ => unreachable!(),
        };
        l.close().unwrap();
        q.try_submit(&[&l.cb]).unwrap();
        finished(q);
        rejected(q.try_submit(&[&late.cb]).unwrap_err(), why);
        assert_eq!(read::<10>(&out), [GUARD; 10]);
        // Denial must leave the latest genuine definition in place.
        if matches!(cause, "target write" | "copy alias" | "target alias") {
            let owner = if cause == "target write" {
                &r.replacement
            } else {
                &third
            };
            let image = Image::new(&owner.desc);
            let mut inspect = list(&a);
            image.copy(&mut inspect, owner, DS_WRITE);
            inspect.close().unwrap();
            q.try_submit(&[&inspect.cb]).unwrap();
            finished(q);
            image.check(|_| (0.125, 112));
        }
    }
}

fn initialize_again(q: &Queue, reader: &Reader) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    for blit in [false, true] {
        let r = established(q, &a);
        let out = buffer(&[GUARD; 10]);
        reader.select(&r.src);
        let late = compute(&a, reader, &out);
        let mut l = list(&a);
        l.aliasing_barrier(Some(&r.replacement), Some(&r.src));
        l.close().unwrap();
        q.try_submit(&[&l.cb]).unwrap();
        rejected(q.try_submit(&[&late.cb]).unwrap_err(), INVALID);
        let mut start = list(&a);
        if blit {
            start.barrier_list(&[
                transition(&r.copy, 0x400, 0x800),
                transition(&r.src, SOURCE, 0x400),
            ]);
            start.copy_resource(&r.src, &r.copy).unwrap();
            start.barrier_list(&[transition(&r.src, 0x400, SOURCE)]);
        } else {
            start.barrier_list(&[transition(&r.src, SOURCE, DS_WRITE)]);
            whole(&mut start, &r.src, 0.875, Some(53));
            start.barrier_list(&[transition(&r.src, DS_WRITE, SOURCE)]);
        }
        start.close().unwrap();
        let gate = Fence::new(0).unwrap();
        q.wait(&gate, 1);
        let p = q.try_submit(&[&start.cb]);
        let c = q.try_submit(&[&late.cb]);
        gate.signal_cpu(1);
        p.unwrap();
        c.unwrap();
        finished(q);
        if blit {
            check(&out)
        } else {
            assert_eq!(
                read::<10>(&out),
                [GUARD, 53, 53, 53, 53, 53, 53, 53, 53, GUARD]
            );
        }
        let image = Image::new(&r.src.desc);
        let mut inspect = list(&a);
        image.copy(&mut inspect, &r.src, SOURCE);
        inspect.close().unwrap();
        q.try_submit(&[&inspect.cb]).unwrap();
        finished(q);
        image.check(|x| {
            if !blit {
                (0.875, 53)
            } else if x < 4 {
                (0.25, 37)
            } else {
                (0.75, 213)
            }
        });
        assert!(warnings().is_empty());
    }
}

fn queues(q: &Queue, reader: &Reader) {
    let other = Queue::new(ListType::Direct, "unordered depth control").unwrap();
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let r = established(q, &a);
    let out = buffer(&[GUARD; 10]);
    reader.select(&r.src);
    let late = compute(&a, reader, &out);
    rejected(other.try_submit(&[&late.cb]).unwrap_err(), INVALID);
    let alias = placed(r.src.placed_in.as_ref().unwrap(), 65536, r.src.desc);
    let mut competing = list(&a);
    whole(&mut competing, &alias, 0.125, Some(5));
    competing.close().unwrap();
    let wait = Fence::new(0).unwrap();
    q.wait(&wait, 1);
    let accepted = q.try_submit(&[&late.cb]);
    let denied = other.try_submit(&[&competing.cb]);
    r.copy.retire_native_access();
    r.replacement.retire_native_access();
    let heap = Arc::downgrade(r.src.placed_in.as_ref().unwrap());
    drop((r, alias, competing, late));
    let pinned = heap.upgrade().is_some();
    wait.signal_cpu(1);
    accepted.unwrap();
    let e = denied.unwrap_err();
    assert!(e.contains("unordered"), "{e}");
    finished(q);
    assert!(pinned && heap.upgrade().is_none());
    check(&out);
    assert_eq!(warnings().len(), 1);
}

pub(super) fn controls(q: &Queue, reader: &Reader) {
    retry(q, reader);
    expiration(q, reader);
    initialize_again(q, reader);
    queues(q, reader);
    compete(q, reader);
    smaller_replacement(q, reader);
}

// Race two genuinely conflicting admissions, keeping the GPU behind an
// ordinary guest wait. Either caller can win. Only one may publish contacts.
fn compete(q: &Queue, reader: &Reader) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let other = Queue::new(ListType::Direct, "concurrent depth alias").unwrap();
    let r = established(q, &a);
    let third = placed(r.src.placed_in.as_ref().unwrap(), 65536, r.src.desc);
    let out = buffer(&[GUARD; 10]);
    reader.select(&r.src);
    let consumer = compute(&a, reader, &out);
    let mut change = list(&a);
    whole(&mut change, &third, 0.125, Some(55));
    change.close().unwrap();
    let wait = Fence::new(0).unwrap();
    q.wait(&wait, 1);
    other.wait(&wait, 1);
    let start = std::sync::Barrier::new(2);
    let (left, right) = std::thread::scope(|scope| {
        let go = &start;
        let t = scope.spawn(move || {
            let consumer = consumer;
            go.wait();
            q.try_submit(&[&consumer.cb])
        });
        start.wait();
        let right = other.try_submit(&[&change.cb]);
        wait.signal_cpu(1);
        (t.join().unwrap(), right)
    });
    finished(q);
    finished(&other);
    match (left, right) {
        (Ok(_), Err(e)) => {
            assert!(e.contains("unordered"), "{e}");
            check(&out);
            assert_eq!(warnings().len(), 1);
        }
        (Err(e), Ok(_)) => {
            // The new writer can already be complete by the time its
            // competitor enters the publication lock.
            assert!(e.contains("unordered") || e.contains(INVALID), "{e}");
            assert_eq!(read::<10>(&out), [GUARD; 10]);
            let image = Image::new(&third.desc);
            let mut inspect = list(&a);
            image.copy(&mut inspect, &third, DS_WRITE);
            inspect.close().unwrap();
            other.try_submit(&[&inspect.cb]).unwrap();
            finished(&other);
            image.check(|_| (0.125, 55));
            assert!(warnings().is_empty());
        }
        pair => panic!("expected one admission, got {pair:?}"),
    }
}

fn smaller_replacement(q: &Queue, reader: &Reader) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let size = allocation_info(&texture_desc(LARGE, 19)).unwrap().0;
    let h = storage(size);
    let r = Trio {
        src: placed(&h, 0, texture_desc(LARGE, 19)),
        copy: placed(&storage(size), 0, texture_desc(LARGE, 19)),
        replacement: placed(&h, 0, texture_desc(SMALL, 20)),
    };
    let p = r.producer(&a, Some(22));
    q.try_submit(&[&p.cb]).unwrap();
    finished(q);
    assert_eq!(warnings().len(), 1);
    let out = buffer(&[GUARD; 10]);
    reader.select(&r.src);
    let late = compute(&a, reader, &out);
    rejected(q.try_submit(&[&late.cb]).unwrap_err(), INVALID);
    assert_eq!(read::<10>(&out), [GUARD; 10]);
}
