use super::*;
use d3d12_metal::metal::resource::allocation_info;
use std::time::{Duration, Instant};

const WRITE: &[u8] =
    include_bytes!("../../../../../dxil-metal/tests/fixtures/image_witness.cs.dxil");
const SMALL: [u32; 3] = [8, 6, 1];
const LARGE: [u32; 3] = [260, 162, 1];
const FULL: [u32; 3] = [65, 54, 1];

fn clear(l: &mut CommandList, r: &Resource, value: f32) {
    unsafe {
        l.clear_rtv(&TargetView::rtv(r, None).unwrap(), [value; 4], &[])
            .unwrap();
    }
}

// The previous pass reads a small pair and updates only the corresponding
// corner of a larger, already defined pair. The last pass writes every
// weight, but color only where the weight passes a test on the GPU.
fn resize(q: &Queue, renew: bool, deny: bool) {
    let a = CommandAllocator::new(ListType::Direct).unwrap();
    let dst = [10, 54].map(|fmt| placed(image(fmt, LARGE, RT | UAV), None));
    let old = [0, 1].map(|i| placed(image(dst[i].desc.Format, SMALL, RT | UAV), Some(&dst[i])));
    let mid = [0, 1].map(|i| placed(dst[i].desc, None));
    for i in 0..2 {
        assert!(
            allocation_info(&old[i].desc).unwrap().0 < allocation_info(&dst[i].desc).unwrap().0
        );
    }
    let cb = shared(256, heap_type::UPLOAD);
    let words = |limit| [0., 0., 1., limit, 0.5, 0.25].map(f32::to_bits);
    write(&cb, &words(if deny { 1. } else { 2. }));
    let first = Dispatch::new(UPDATE, &[&old[0], &old[1]], &[&mid[0], &mid[1]], None);
    let last = Dispatch::new(WRITE, &[&mid[0], &mid[1]], &[&dst[0], &dst[1]], Some(&cb));
    if renew {
        let mut l = begin(&a);
        for r in &dst {
            clear(&mut l, r, 0.5);
        }
        execute(q, l);
    }
    let mut init = begin(&a);
    for r in &mid {
        clear(&mut init, r, 0.25);
        init.barrier_list(&[transition(r, 4, 8)]);
    }
    execute(q, init);
    let mut l = begin(&a);
    first.run(&mut l, GRID);
    l.barrier_list(&mid.each_ref().map(|r| transition(r, 8, 0x40)));
    l.barrier_list(&dst.each_ref().map(|r| transition(r, 4, 8)));
    last.run(&mut l, FULL);
    l.close().unwrap();
    if renew {
        decline(q, &l, "no confirmed ordered invalidation");
    }
    for (i, r) in old.iter().enumerate() {
        let mut init = begin(&a);
        init.aliasing_barrier(None, Some(r));
        clear(&mut init, r, 1.);
        init.barrier_list(&[transition(r, 4, 0x40)]);
        execute(q, init);
        // A real clear invalidates only the overlapping destination.
        if renew && i == 0 {
            decline(q, &l, "no confirmed ordered invalidation");
        }
    }
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let limit = Instant::now() + Duration::from_secs(5);
    let accepted = loop {
        match q.try_submit(&[&l.cb]) {
            Err(e) if e.contains("no confirmed ordered invalidation") && Instant::now() < limit => {
                std::thread::yield_now();
            }
            result => break result,
        }
    };
    // A renewed conditional output needs a real store in this dispatch,
    // even after both old clears have confirmed independent invalidation.
    write(&cb, &words(if deny { 2. } else { 1. }));
    gate.signal_cpu(1);
    accepted.unwrap();
    q.wait_idle();
    let mut l = begin(&a);
    if deny {
        let e = q.take_submission_error().unwrap();
        assert!(
            e.contains("dispatched [0, 0, 0]") && e.contains("discards [[0, 0, 0], [0, 0, 0]]"),
            "{e}"
        );
        let [c, w] = old.each_ref().map(|r| snapshot(&mut l, r, 0x40));
        execute(q, l);
        assert_eq!(
            c.read(),
            pixels(SMALL, |_, _| [0, 0x3c, 0, 0x3c, 0, 0x3c, 0, 0x3c])
        );
        assert_eq!(w.read(), pixels(SMALL, |_, _| [0, 0x3c]));
    } else {
        assert_eq!(q.take_submission_error(), None);
        let [c, w] = dst.each_ref().map(|r| snapshot(&mut l, r, 8));
        execute(q, l);
        let covered = |x, y| x < SMALL[0] && y < SMALL[1];
        let color = pixels(LARGE, |x, y| {
            if covered(x, y) {
                [0, 0x3c, 0, 0x3c, 0, 0x3c, 0, 0x3c]
            } else {
                [0; 8]
            }
        });
        let weight = pixels(
            LARGE,
            |x, y| if covered(x, y) { [0, 0x3c] } else { [0, 0xbc] },
        );
        assert!(c.read() == color, "wrong color or discarded extension");
        assert!(w.read() == weight, "incomplete unconditional write");
    }
}

pub(super) fn run(q: &Queue) {
    eprintln!("direct color growth");
    resize(q, false, false);
    resize(q, true, false);
    resize(q, true, true);
}
