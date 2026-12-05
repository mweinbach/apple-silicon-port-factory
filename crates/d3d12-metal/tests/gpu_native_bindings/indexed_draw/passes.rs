//! Exercise the actual direct draw path, including late descriptor and
//! selector changes. Each half of the target depends on a different draw.
use super::*;
use d3d12_metal::{
    metal::{encstats, heap::Heap, passtiming},
    types::HeapDesc,
};
use std::sync::atomic::Ordering::Relaxed;

#[path = "pass_state.rs"]
mod state;

const BOTH: [[f32; 4]; 4] = [
    [11., 22., 11., 3.],
    [33., 22., 33., 3.],
    [33., -33., 44., 4.],
    [0., -33., 0., 2.],
];

pub(super) fn draw_passes() -> u64 {
    encstats::c::draw_pass.load(Relaxed)
}

pub(super) fn check_passes(before: u64, draws: u64, separate: bool) {
    if encstats::active() {
        let passes = draw_passes() - before;
        eprintln!("direct draw passes={passes}, separate={separate}");
        let forced = passtiming::split()
            || env::var_os("AW2_LEGACY_BARRIERS").is_some_and(|v| v != "0")
            || env::var_os("AW2_BARRIER_MASKS").is_some_and(|v| v == "0");
        assert_eq!(passes, if separate || forced { draws } else { 1 });
    }
}

fn pair(f: &Draw, ib: &Resource, split: bool) -> CommandList {
    let mut l = f.begin(false, 4, [0, 0, 0, 1]);
    let before = draw_passes();
    l.draw(3, 1, 0, 0).unwrap();
    if split {
        l.barrier();
    }
    l.gfx.ib = Some((ib.gpu_va, 16, 42));
    l.gfx_root.set_constants(0, 0, &[1, 0, 0, 2]).unwrap();
    l.draw_indexed(3, 1, 1, 0, 0).unwrap();
    check_passes(before, 2, split);
    f.end(l)
}

pub(super) fn run(q: &Queue) {
    let mut f = Draw::new(q);
    f.sampler();
    let ib = buffer(&[7, 0, 1, 2]);
    for split in [false, true] {
        // Replace apparent feedback with a legal read after Close. Each
        // draw still needs its own roots and checked directory on the GPU.
        f.write(TILE + 32, Some(&f.target), mip(0));
        let l = pair(&f, &ib, split);
        f.write(TILE + 32, Some(&f.b), mip(1));
        f.submit(q, l, [7, 8], None, None);
        f.expect(BOTH);
    }

    // Install feedback for the second draw alone after Close. The first
    // draw cannot vouch for a later draw's guarded reads or index buffer.
    let l = pair(&f, &ib, false);
    f.write(TILE + 63, Some(&f.target), mip(0));
    f.submit(q, l, [7, 8], None, Some("overlapping texture"));
    f.write(TILE + 63, Some(&f.b), mip(1));

    // Both draws cover the entire target. Check the first fault in command
    // order without relying on any pixel from a rejected invocation.
    f.write(TILE + 35, Some(&f.a), mip(1));
    let mut l = f.begin(false, 4, [0, 4, 0, 0]);
    let before = draw_passes();
    l.draw(3, 1, 0, 0).unwrap();
    l.gfx_root.set_constants(0, 1, &[1]).unwrap();
    l.draw(3, 1, 0, 0).unwrap();
    check_passes(before, 2, false);
    f.submit(q, f.end(l), [7, 8], None, Some("texture SRV t36"));

    state::run(q, &f);
    deferred_clear(q, &f);
    moved_target(q, &mut f);
    placed_feedback(q, &mut f, &ib);
    let l = pair(&f, &ib, false);
    ib.retire_native_access();
    rejected(q, &l, "index buffer");
}

// The second draw will read the result of this clear. Its final source
// is invisible to the recorder, and the clear targets a different texture.
fn deferred_clear(q: &Queue, f: &Draw) {
    let source = texture(2, 1, 1, resource_flags::ALLOW_RENDER_TARGET);
    let mut l = f.begin(false, 4, [0, 0, 0, 1]);
    let before = draw_passes();
    l.draw(3, 1, 0, 0).unwrap();
    let view = TargetView::rtv(&source, None).unwrap();
    unsafe { l.clear_rtv(&view, [91.; 4], &[]).unwrap() };
    l.gfx_root.set_constants(0, 0, &[1, 0, 0, 2]).unwrap();
    l.draw(3, 1, 0, 0).unwrap();
    check_passes(before, 2, true);
    let l = f.end(l);
    f.write(TILE + 63, Some(&source), mip(0));
    f.submit(q, l, [7, 8], None, None);
    f.expect([BOTH[0], BOTH[1], [91., -91., 91., 6.], [0., -91., 0., 2.]]);
    f.write(TILE + 63, Some(&f.b), mip(1));
}

// Both allocations remain live. The raw TargetView is byte-for-byte
// identical across the two calls, but the encoder still holds the old one.
fn moved_target(q: &Queue, f: &mut Draw) {
    let mut old = texture(2, 1, 2, resource_flags::ALLOW_RENDER_TARGET);
    let first = buffer(&[GUARD; 128]);
    let mut l = f.begin(false, 4, WORDS);
    let before = draw_passes();
    l.draw(3, 1, 0, 0).unwrap();
    std::mem::swap(&mut old, &mut f.target);
    l.set_render_targets(vec![TargetView::rtv(&f.target, None).unwrap()], None);
    l.gfx_root.set_constants(0, 0, &[1]).unwrap();
    l.draw(3, 1, 0, 0).unwrap();
    check_passes(before, 2, true);
    l.barrier();
    l.copy_texture_region(
        CopyLoc::Footprint(&first, footprint(4, 2)),
        [0; 3],
        CopyLoc::Subresource(&old, 0),
        None,
    )
    .unwrap();
    f.submit(q, f.end(l), [7, 8], None, None);
    for row in read::<128>(&first).chunks_exact(64) {
        for (pixel, expected) in row[..16].chunks_exact(4).zip([
            [11., 22., 11., 2.],
            [33., 22., 33., 2.],
            [11., 22., 22., 2.],
            [33., 22., 44., 2.],
        ]) {
            assert_eq!(pixel, expected.map(f32::to_bits));
        }
        assert_eq!(&row[16..], &[GUARD; 48]);
    }
    let null = [0., -33., 0., 0.];
    f.expect([[33., -33., 33., 2.], null, [33., -33., 44., 2.], null]);
}

fn placed_feedback(q: &Queue, f: &mut Draw, ib: &Resource) {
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
            "draw target heap",
        )
        .unwrap(),
    );
    let make = || Resource::new_placed_default(&heap, 0, &f.target.desc, "draw texture").unwrap();
    let (target, alias) = (make(), make());
    f.target = target;
    let l = pair(f, ib, false);
    // Even disjoint mip numbers cannot authorize two different resources
    // over the same bytes. A failed admission must leave the list repairable.
    f.write(TILE + 63, Some(&alias), mip(1));
    rejected(q, &l, "overlapping placed allocations");
    f.write(TILE + 63, Some(&f.b), mip(1));
    f.submit(q, l, [7, 8], None, None);
    f.expect(BOTH);
}
