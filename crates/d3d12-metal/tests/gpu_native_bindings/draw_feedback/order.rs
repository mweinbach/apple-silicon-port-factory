use super::*;

pub(super) fn placement(q: &Queue, p: &Arc<GraphicsPipeline>) {
    let (target, overlap) = placed();
    let f = Fixture::new(p, target);
    let init = |l: &mut CommandList| {
        l.copy_texture_region(
            CopyLoc::Subresource(&overlap, 0),
            [0; 3],
            CopyLoc::Footprint(&f.initial[3], fp()),
            None,
        )
        .unwrap();
    };
    // Neither side of the internal blit grants permission to change
    // owners. Even after a disjoint edit the blit still touches target.
    for before in [true, false] {
        f.set(0, &f.target);
        let mut l = f.begin();
        if before {
            init(&mut l);
        }
        Fixture::draw(&mut l, (0, 4, 5));
        if !before {
            init(&mut l);
        }
        l.close().unwrap();
        for src in [&f.target, &f.other] {
            f.set(0, src);
            reject(q, &[&l], "without a matching aliasing barrier");
        }
    }
    // Make the switch explicit and completely initialize the second
    // placement. Never depend on the first owner's bytes after the switch.
    f.set(0, &f.target);
    let mut l = f.begin();
    Fixture::draw(&mut l, (0, 4, 5));
    l.aliasing_barrier(Some(&f.target), Some(&overlap));
    init(&mut l);
    l.barrier();
    for (dst, src) in f.readbacks.iter().zip([&overlap, &*f.seen]) {
        l.copy_texture_region(
            CopyLoc::Footprint(dst, fp()),
            [0; 3],
            CopyLoc::Subresource(src, 0),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    let [_, seen] = expected(INITIAL, [-9.; 8], false, &[(0, 4, 5)]);
    f.check(q, &l, [OTHER, seen]);
}

pub(super) fn depth(q: &Queue) {
    let p = pipeline(VS, PS, 20);
    let f = Fixture::new(&p, texture(41, 1, 1, RT));
    let depth = texture(20, 1, 1, resource_flags::ALLOW_DEPTH_STENCIL);
    let ds = TargetView::dsv(&depth, None).unwrap();
    let mut l = f.begin();
    // SAFETY: The real attachment and both planes stay live through completion.
    unsafe {
        l.clear_dsv(&ds, true, 1., true, 57, &[]).unwrap();
    }
    l.set_render_targets(
        [&f.target, &f.seen]
            .into_iter()
            .map(|r| TargetView::rtv(r, None).unwrap())
            .collect(),
        Some(ds),
    );
    Fixture::draw(&mut l, (0, 2, 1));
    // All fragments have depth 0.5 and compare LESS. Only the untouched
    // right half should pass. Its mirrored samples need the new left half.
    Fixture::draw(&mut l, (0, 4, 5));
    let planes = [buffer(&[GUARD; 128]), buffer(&[GUARD; 128])];
    l.barrier();
    for (i, b) in planes.iter().enumerate() {
        let dest = PlacedFootprint {
            format: if i == 0 { 41 } else { 62 },
            ..fp()
        };
        l.copy_texture_region(
            CopyLoc::Footprint(b, dest),
            [0; 3],
            CopyLoc::Subresource(&depth, i as u32),
            None,
        )
        .unwrap();
    }
    let l = f.end(l);
    f.check(
        q,
        &l,
        expected(INITIAL, [-9.; 8], false, &[(0, 2, 1), (2, 4, 5)]),
    );
    assert_eq!(read::<128>(&planes[0]), pixels([0.5; 8]));
    let mut stencil = [GUARD; 128];
    stencil[0] = 0x39393939;
    stencil[64] = 0x39393939;
    assert_eq!(read::<128>(&planes[1]), stencil);
}

// Always unblock before either queue is dropped, including on a failed assertion.
struct Release<'a>(&'a Fence);
impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.0.signal_cpu(1);
    }
}

pub(super) fn queues(q: &Queue, p: &Arc<GraphicsPipeline>) {
    let other = Queue::new(ListType::Direct, "independent copy owner").unwrap();
    let f = Fixture::new(p, texture(41, 1, 1, RT));
    let g = Fixture::new(p, texture(41, 1, 1, RT));
    write(&g.initial[0], &pixels(OTHER));
    let l = f.record();
    let independent = g.record();
    let gate = Fence::new(0).unwrap();
    {
        let _release = Release(&gate);
        // Equally sized recordings can be in flight independently. Drop
        // both CPU recordings before releasing their distinct queue leases.
        q.wait(&gate, 1);
        other.wait(&gate, 1);
        q.try_submit(&[&l.cb]).unwrap();
        other.try_submit(&[&independent.cb]).unwrap();
        drop((l, independent));
    }
    for queue in [q, &other] {
        queue.wait_idle();
        assert_eq!(queue.take_submission_error(), None);
    }
    f.pixels(expected(INITIAL, [-9.; 8], false, &[(0, 4, 5)]));
    g.pixels(expected(OTHER, [-9.; 8], false, &[(0, 4, 5)]));

    for cross_queue in [false, true] {
        let consumer = if cross_queue { &other } else { q };
        let mut first = f.begin();
        Fixture::draw(&mut first, (0, 2, 7));
        first.close().unwrap();
        let mut next = Fixture::open();
        f.bind(&mut next);
        Fixture::draw(&mut next, (2, 4, 9));
        let next = f.end(next);
        let gate = Fence::new(0).unwrap();
        let ready = Fence::new(0).unwrap();
        {
            let _release = Release(&gate);
            q.wait(&gate, 1);
            q.try_submit(&[&first.cb]).unwrap();
            if cross_queue {
                // D3D still owns cross-queue synchronization. The internal
                // Metal dependency must see the real producer after this wait.
                q.signal(&ready, 1);
                consumer.wait(&ready, 1);
            }
            consumer.try_submit(&[&next.cb]).unwrap();
            drop((first, next));
        }
        q.wait_idle();
        consumer.wait_idle();
        assert_eq!(q.take_submission_error(), None);
        assert_eq!(consumer.take_submission_error(), None);
        f.pixels(expected(INITIAL, [-9.; 8], false, &[(0, 2, 7), (2, 4, 9)]));
    }
}
