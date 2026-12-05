//! Exercise the actual direct draw path, including late descriptor and
//! selector changes. Each half of the target depends on a different draw.
use super::*;
use d3d12_metal::metal::{encstats, passtiming};
use std::sync::atomic::Ordering::Relaxed;

const BOTH: [[f32; 4]; 4] = [
    [11., 22., 11., 3.],
    [33., 22., 33., 3.],
    [33., -33., 44., 4.],
    [0., -33., 0., 2.],
];

fn pair(f: &Draw, ib: &Resource, split: bool) -> CommandList {
    let mut l = f.begin(false, 4, [0, 0, 0, 1]);
    let before = encstats::c::draw_pass.load(Relaxed);
    l.draw(3, 1, 0, 0).unwrap();
    if split {
        l.barrier();
    }
    l.gfx.ib = Some((ib.gpu_va, 16, 42));
    l.gfx_root.set_constants(0, 0, &[1, 0, 0, 2]).unwrap();
    l.draw_indexed(3, 1, 1, 0, 0).unwrap();
    if encstats::active() {
        let passes = encstats::c::draw_pass.load(Relaxed) - before;
        eprintln!("direct draws with explicit barrier={split} used {passes} passes");
        if env::var_os("AW2_LEGACY_BARRIERS").is_none()
            && env::var_os("AW2_BARRIER_MASKS").is_none()
        {
            assert_eq!(passes, if split || passtiming::split() { 2 } else { 1 });
        }
    }
    f.end(l)
}

pub(super) fn run(q: &Queue) {
    let f = Draw::new(q);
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
    let l = pair(&f, &ib, false);
    ib.retire_native_access();
    rejected(q, &l, "index buffer");
}
