//! Recheck changed attachments, placement history and each draw's result
//! even when the final descriptor bytes are identical.
use super::*;
use d3d12_metal::{
    metal::{cmdlist::Barrier, heap::Heap},
    types::HeapDesc,
};

pub(super) fn run(q: &Queue, f: &Draw) {
    let jobs = [7, 8];
    let mut l = f.begin(true, 4, WORDS);
    l.copy_texture_region(
        CopyLoc::Subresource(&f.target, 1),
        [0; 3],
        CopyLoc::Subresource(&f.b, 1),
        None,
    )
    .unwrap();
    l.barrier();
    // Read mip one of the actual attachment while writing its mip zero.
    // Rebind inline words on the next draw with both directories unchanged.
    f.write(TILE + 32, Some(&f.target), mip(1));
    for side in [1, 2] {
        l.gfx_root.set_constants(0, 3, &[side]).unwrap();
        l.dispatch_mesh(1, 1, 1).unwrap();
    }
    f.submit(q, f.end(l), jobs, None, None);
    f.expect([
        [11., 22., 11., 3.],
        [33., 22., 33., 3.],
        [11., 22., 22., 4.],
        [33., 22., 44., 4.],
    ]);

    // The same view is allowed on the first draw. Only the second draw
    // attaches its mip. Reusing the first mask here would allow feedback.
    let other = texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET);
    f.write(TILE + 32, Some(&f.target), mip(0));
    let mut l = f.begin(true, 4, WORDS);
    for target in [&other, &f.target] {
        l.set_render_targets(vec![TargetView::rtv(target, None).unwrap()], None);
        l.dispatch_mesh(1, 1, 1).unwrap();
        l.barrier();
    }
    f.submit(q, f.end(l), jobs, None, Some("overlapping texture"));

    // Reverse the transition. The first draw avoids the denied slot and
    // writes alternating red 33 and 0 to the target. The next reads that
    // same mip through slot 32, both by Load at x=0 and by point sampling
    // at odd x. The full triangle keeps both horizontal neighbors covered.
    let mut l = f.begin(true, 4, [0, 32, 0, 0]);
    l.dispatch_mesh(1, 1, 1).unwrap();
    l.barrier_list(&[Barrier::Transition(
        &f.target as *const Resource as usize,
        0x4,  // RENDER_TARGET
        0x80, // PIXEL_SHADER_RESOURCE
    )]);
    l.set_render_targets(vec![TargetView::rtv(&other, None).unwrap()], None);
    l.gfx_root.set_constants(0, 1, &[0]).unwrap();
    l.dispatch_mesh(1, 1, 1).unwrap();
    l.barrier();
    l.copy_texture_region(
        CopyLoc::Footprint(&f.pixels, footprint(4, 2)),
        [0; 3],
        CopyLoc::Subresource(&other, 0),
        None,
    )
    .unwrap();
    l.close().unwrap();
    f.submit(q, l, jobs, None, None);
    f.expect([
        [11., 22., 11., 2.],
        [33., 22., 0., 4.],
        [11., 22., 22., 2.],
        [33., 22., 0., 4.],
    ]);

    // Two faults in one list. The first draw's fault must be reported
    // before the later one, even with a shared directory.
    f.write(TILE + 32, Some(&f.b), mip(1));
    let mut l = f.begin(true, 4, WORDS);
    for bias in [4, 1] {
        l.gfx_root.set_constants(0, 1, &[bias]).unwrap();
        l.dispatch_mesh(1, 1, 1).unwrap();
    }
    // Make t35 valid so only its right neighbor can fault.
    f.write(TILE + 35, Some(&f.a), mip(1));
    f.submit(q, f.end(l), jobs, None, Some("texture SRV t36"));

    placement(q, f);
}

fn placement(q: &Queue, f: &Draw) {
    let heap = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 1 << 20,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "draw placement",
        )
        .unwrap(),
    );
    let make = || Resource::new_placed_default(&heap, 0, &f.a.desc, "aliased tile").unwrap();
    let (a, b) = (make(), make());
    f.write(TILE + 8, Some(&a), mip(1));
    let record = |back: bool| {
        let mut l = f.begin(true, 4, WORDS);
        l.dispatch_mesh(1, 1, 1).unwrap();
        l.aliasing_barrier(Some(&a), Some(&b));
        l.copy_texture_region(
            CopyLoc::Subresource(&b, 1),
            [0; 3],
            CopyLoc::Subresource(&f.a, 1),
            None,
        )
        .unwrap();
        if back {
            l.aliasing_barrier(Some(&b), Some(&a));
        }
        l.dispatch_mesh(1, 1, 1).unwrap();
        f.end(l)
    };
    rejected(
        q,
        &record(false),
        "slot 9: overlapping placed allocations without a matching aliasing barrier",
    );
    f.submit(q, record(true), [7, 8], None, None);
    f.expect([
        [11., 22., 11., 2.],
        [33., 22., 33., 2.],
        [11., 22., 22., 2.],
        [33., 22., 44., 2.],
    ]);
}
