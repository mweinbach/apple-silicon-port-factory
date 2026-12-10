use super::*;

const PAIR: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.mip_pair.dxil");
const WRAP: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.mip_wrap.dxil");
const OTHER: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.mip_other.dxil");
const UNION: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.mip_union.dxil");

pub(super) fn run(q: &Queue) {
    // Two accessible levels. The base is 4x2 with red 8 in every texel.
    // Mip one is 2x1 with red 11 and 22. The second read adds the
    // view-relative width. Initialize both levels even on skipped arms.
    let tex = colors_resource(q, [11., 22.]);
    let src = buffer(&[8.0f32.to_bits(); 128]);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut upload = CommandList::new(ListType::Direct).unwrap();
    upload.begin(&alloc).unwrap();
    upload
        .copy_texture_region(
            CopyLoc::Subresource(&tex, 0),
            [0; 3],
            CopyLoc::Footprint(&src, footprint(4, 2)),
            None,
        )
        .unwrap();
    upload.close().unwrap();
    q.try_submit(&[&upload.cb]).unwrap();
    q.wait_idle();
    let full = desc(&[2, 4, 0x1688, 0, 0, 2]);
    let jobs = [7, 8];
    let clear = [-1.; 4];
    let f = Draw::with(q, VS, PAIR);
    f.sampler();
    f.write(TILE + 31, Some(&tex), full);
    for mesh in [false, true] {
        let list = f.direct(mesh, 4, [0, 0, 0, 1]);
        // A one-level view makes both clamped indices zero.
        f.write(TILE + 32, Some(&tex), mip(1));
        f.submit(q, list, jobs, None, None);
        let a = [2., 11., 24., -14.];
        let single = [1., -3., -5., -14.];
        f.expect([a, single, a, single]);
        let list = f.direct(mesh, 4, [0, 0, 0, u32::MAX]);
        f.write(TILE + 32, None, mip(0));
        f.submit(q, list, jobs, None, None);
        let null = [0., -3., -5., -14.];
        f.expect([a, null, a, null]);
        f.submit(q, f.direct(mesh, 1, [0, 0, 1, 0]), jobs, None, None);
        f.expect([[2., 8., 12., -11.], clear, clear, clear]);
        f.submit(q, f.direct(mesh, 4, [0, 0, 1, 2]), jobs, None, None);
        let same = [2., -3., -5., 0.];
        let absent = [0., -3., -5., 0.];
        f.expect([same, absent, same, absent]);
        f.submit(
            q,
            f.direct(mesh, 4, [0, 1, 0, 1]),
            jobs,
            None,
            Some("texture SRV t33"),
        );
    }

    for (code, side) in [(WRAP, 1), (UNION, 7)] {
        let f = Draw::with(q, VS, code);
        f.sampler();
        f.write(TILE + 31, Some(&tex), full);
        f.write(TILE + 32, None, mip(0));
        for mesh in [false, true] {
            f.submit(q, f.direct(mesh, 4, [0, 0, 0, side]), jobs, None, None);
            // Here the null lane enters the branch. It must read zero.
            let a = [2., 11., 24., -11.];
            let b = [0., 0., 0., -11.];
            f.expect([a, b, a, b]);
        }
    }

    let f = Draw::with(q, VS, OTHER);
    f.sampler();
    for mesh in [false, true] {
        f.write(TILE + 31, Some(&tex), full);
        f.write(TILE + 32, None, mip(0));
        f.submit(q, f.direct(mesh, 4, [0, 0, 0, 1]), jobs, None, None);
        // The first query used a non-null view. The loads use a different one.
        let a = [2., 0., 0., -3.];
        let b = [0., -3., -5., -3.];
        f.expect([a, b, a, b]);
        f.write(TILE + 32, Some(&tex), full);
        f.submit(
            q,
            f.direct(mesh, 4, [0, 0, 0, 1]),
            jobs,
            None,
            Some("texture SRV t33"),
        );
    }
}
