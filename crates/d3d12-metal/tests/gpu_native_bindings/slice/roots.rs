//! The same pipeline can need either an ordinary or a projected table after
//! Close. Change both root constants and table bases within a single list.
use super::*;

struct Draws {
    a: Box<Resource>,
    b: Box<Resource>,
    heap: DescriptorHeap,
    ib: Resource,
    target: Resource,
}

impl Draws {
    fn new(q: &Queue) -> Self {
        let d = Self {
            a: image(q, 1, 37, true),
            b: image(q, 1, 57, true),
            heap: srv::new(12, true, "draw roots").unwrap(),
            ib: buffer(&[0, 1, 2]),
            target: texture(3, 1, 1, resource_flags::ALLOW_RENDER_TARGET),
        };
        d.set(0, &d.a, IMAGE);
        d.set(5, &d.a, IMAGE);
        d.set(11, &d.b, IMAGE);
        d.set(2, &d.a, ARRAY);
        d.set(8, &d.b, ARRAY);
        d
    }

    fn set(&self, i: usize, r: &Resource, view: &[u32]) {
        unsafe { srv::write_srv(self.heap.cpu_base + i * 24, Some(r), Some(&desc(view))).unwrap() };
    }

    fn begin(&self, l: &mut CommandList, alloc: &CommandAllocator, p: &Arc<GraphicsPipeline>) {
        l.begin(alloc).unwrap();
        l.set_graphics_pipeline(p.clone());
        l.gfx.topology = 4;
        l.gfx.ib = Some((self.ib.gpu_va, 12, 42));
        l.set_render_targets(vec![TargetView::rtv(&self.target, None).unwrap()], None);
        l.set_viewports_raw(&[(0., 0., 4., 2., 0., 1.)]);
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: 4,
            bottom: 2,
        }]);
        l.set_descriptor_heaps(self.heap.gpu_base, 0);
        l.gfx_root.set_root_signature(p.rs.clone()).unwrap();
        l.gfx_root.set_table(2, self.heap.gpu_base).unwrap();
    }

    fn draw(&self, l: &mut CommandList, i: u32) {
        let base = self.heap.gpu_base + u64::from(i & 1) * 6 * 24;
        l.gfx_root.set_table(1, base).unwrap();
        l.gfx_root
            .set_constants(0, 0, &[0, (i >> 1) & 1, (i >> 2) & 1, 0])
            .unwrap();
        l.draw_indexed(3, 1, 0, 0, 0).unwrap();
    }

    fn copy(&self, l: &mut CommandList, dst: &Resource, i: u32) {
        l.barrier();
        let fp = PlacedFootprint {
            format: 3,
            offset: u64::from(i) * 512,
            ..footprint(4, 2)
        };
        l.copy_texture_region(
            CopyLoc::Footprint(dst, fp),
            [0; 3],
            CopyLoc::Subresource(&self.target, 0),
            None,
        )
        .unwrap();
        l.barrier();
    }
}

fn verify(out: &Resource, slot: u32, draw: u32, swapped: bool) {
    let values = [37, 57];
    let side = (draw & 1) as usize;
    let neighbor = values[side];
    let base = values[side ^ usize::from(swapped)];
    let value = base + 10 * ((draw >> 1) & 1) + ((draw >> 2) & 1);
    let expected = [[value, 0, 0, 1], DIMS, PLAIN, [neighbor, 0, 0, 1]];
    let start = slot as usize * 128;
    assert!((start + 128) * 4 <= out.desc.Width as usize);
    // The queue has completed and each footprint covers exactly 128 words.
    let words = unsafe {
        out.cpu_ptr()
            .unwrap()
            .cast::<u32>()
            .add(start)
            .cast::<[u32; 128]>()
            .read_unaligned()
    };
    for row in words.chunks_exact(64) {
        assert_eq!(row[..16], expected.concat(), "draw {draw}");
        assert!(row[16..].iter().all(|&w| w == GUARD));
    }
}

pub(super) fn retry(q: &Queue, p: &Arc<GraphicsPipeline>) {
    const N: u32 = 521;
    let d = Draws::new(q);
    let out = buffer(&vec![GUARD; N as usize * 128]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut l = CommandList::new(ListType::Direct).unwrap();
    d.begin(&mut l, &alloc, p);
    for i in 0..N {
        d.draw(&mut l, i);
        d.copy(&mut l, &out, i);
    }
    l.close().unwrap();

    // Reject *after* publishing every private table. A retry must restore
    // the first pointer and rebuild the second from a different final view.
    d.set(2, &d.a, IMAGE);
    d.set(8, &d.b, IMAGE);
    assert!(q
        .try_submit(&[&l.cb, &l.cb])
        .unwrap_err()
        .contains("repeated"));
    assert_eq!(read::<1>(&out), [GUARD]);
    d.set(2, &d.b, ARRAY);
    d.set(8, &d.target, &[3, 4, 0x1688, 0, 0, 1]);
    rejected(q, &l, "overlap");
    d.set(8, &d.a, IMAGE);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut l, 0);
    // The prepared recording must own its images across a new begin.
    d.begin(&mut l, &alloc, p);
    d.draw(&mut l, 0);
    l.close().unwrap();
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let result = q.try_submit_prepared(batch);
    q.flush_timeline();
    drop((l, d));
    gate.signal_cpu(1);
    result.unwrap();
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    for i in 0..N {
        verify(&out, i, i, true);
    }
}

// Use an isolated process so background retirement from another test cannot
// return a slot to the older pool between filling it and requesting the view.
#[test]
#[ignore = "native projection visibility across Metal view pools"]
fn visibility() {
    use d3d12_metal::metal::view_pool;
    use objc2_metal::MTLPixelFormat;

    let q = Queue::new(ListType::Direct, "projection visibility").unwrap();
    let p = pipeline(Layout::Ordinary, true);
    let d = Draws::new(&q);
    let out = buffer(&[GUARD; 128]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let record = || {
        let mut l = CommandList::new(ListType::Direct).unwrap();
        d.begin(&mut l, &alloc, &p);
        d.draw(&mut l, 0);
        d.copy(&mut l, &out, 0);
        l.close().unwrap();
        l
    };
    // The original image is in an old pool. Only its array sibling will
    // land in the new pool. Warm that exact projection on the newer list.
    d.set(2, &d.a, IMAGE);
    let old = record();
    let stats = view_pool::stats();
    let n = stats.capacity - stats.active_views;
    let fill = buffer(&vec![0; n * 64]);
    for i in 0..n {
        fill.buffer_texture_view_id(MTLPixelFormat::R32Uint, i as u64 * 256, 1, false)
            .unwrap();
    }
    assert_eq!(view_pool::stats().active_views, stats.capacity);
    submit(&q, &record());
    verify(&out, 0, 0, false);
    write(&out, &[GUARD; 128]);
    rejected(
        &q,
        &old,
        "projected view pool was created after recording began",
    );
    assert_eq!(read::<1>(&out), [GUARD]);
    d.set(2, &d.a, ARRAY);
    submit(&q, &old);
    verify(&out, 0, 0, false);
    converters::assert_no_converters();
}

// Run explicitly with PORT_SHADER_COMPILER=native. The matched row is a
// typed control. D3D gives no portable result for the projected mismatch.
#[test]
#[ignore = "paired native draw timings on physical Metal"]
fn stress() {
    use objc2_metal::MTLResidencySet;
    use std::time::Instant;

    const LISTS: u32 = 16;
    const DRAWS: u32 = 512;
    let dev = d3d12_metal::metal::device().unwrap();
    let q = Queue::new(ListType::Direct, "draw timings").unwrap();
    let p = pipeline(Layout::Ordinary, true);
    let d = Draws::new(&q);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let out = buffer(&vec![GUARD; LISTS as usize * 128]);
    let count = || {
        dev.commit_residency();
        dev.with_committed_residency(|| dev.residency.allocationCount())
    };
    eprintln!(
        "device={} shader_validation={}",
        dev.name, dev.shader_validation
    );
    for round in 0..6 {
        for project in [false, true] {
            objc2::rc::autoreleasepool(|_| {
                alloc.reset();
                write(&out, &vec![GUARD; LISTS as usize * 128]);
                let before = count();
                let mut lists = Vec::new();
                let t = Instant::now();
                for j in 0..LISTS {
                    let mut l = CommandList::new(ListType::Direct).unwrap();
                    d.begin(&mut l, &alloc, &p);
                    for i in 0..DRAWS {
                        d.draw(&mut l, i + j);
                    }
                    d.copy(&mut l, &out, j);
                    l.close().unwrap();
                    lists.push(l);
                }
                let record = t.elapsed();
                let view = if project { IMAGE } else { ARRAY };
                d.set(2, &d.a, view);
                d.set(8, &d.b, view);
                let cbs: Vec<_> = lists.iter().map(|l| &*l.cb).collect();
                // Only the warm-up uses a gate, to count residency while every
                // lease is still live. Keep all sampling outside the timed calls.
                let gate = (round == 0).then(|| Fence::new(0).unwrap());
                if let Some(g) = &gate {
                    q.wait(g, 1);
                }
                let t = Instant::now();
                let submitted = q.try_submit(&cbs);
                let submit = t.elapsed();
                if let Some(g) = &gate {
                    let delta = count() as i64 - before as i64;
                    g.signal_cpu(1);
                    eprintln!("project={project} resident_delta={delta}");
                }
                submitted.unwrap();
                drop(lists);
                q.wait_idle();
                let complete = t.elapsed();
                assert_eq!(q.take_submission_error(), None);
                for j in 0..LISTS {
                    verify(&out, j, DRAWS - 1 + j, false);
                }
                eprintln!("draws={} resident_before={before} round={round} project={project} record_us={} submit_us={} submit_through_idle_us={}",
                      LISTS * DRAWS, record.as_micros(), submit.as_micros(), complete.as_micros());
            });
        }
    }
    converters::assert_no_converters();
}
