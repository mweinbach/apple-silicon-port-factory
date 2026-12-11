//! Check channel contributions and failures after the residual is spent.
use super::*;

const IDLE: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.idle.dxil");

fn upload(q: &Queue, pixels: [f32; 8]) -> Resource {
    let tex = texture(2, 1, 2, 0);
    let src = buffer(&[0; 64]);
    write(&src, &pixels.map(|x| x.to_bits()));
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.copy_texture_region(
        CopyLoc::Subresource(&tex, 1),
        [0; 3],
        CopyLoc::Footprint(&src, footprint(2, 1)),
        None,
    )
    .unwrap();
    list.close().unwrap();
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    tex
}

fn expected(images: &[[f32; 8]; 4], count: u32, odd: usize, dense: bool) -> [f32; 4] {
    let mut out = [0.0; 4];
    let mut residual = 1.0;
    for j in (0..count as usize).rev() {
        let channel = j % 4;
        let x = images[if dense { 0 } else { j / 4 }][odd * 4 + channel];
        // Independent interval form. Clamp nonpositive inputs before
        // the product, and calculate the descending ramp on [1/2, 1].
        let gain = if x > 0.0 { (2.0 * x).min(1.0) } else { 0.0 };
        let weight = gain * residual;
        if weight > 0.125 {
            out[0] += if dense {
                images[0][4 * odd]
            } else {
                (47 + channel) as f32
            };
            out[1] += weight;
            out[2] += weight * (j as f32 + 1.0);
            out[3] += 1.0;
        }
        if x > 0.5 {
            residual *= 2.0 * (1.0 - x).max(0.0);
        }
    }
    out
}

pub(super) fn run(q: &Queue) {
    let mut f = Draw::with(q, VS, IDLE);
    f.sampler();
    let cut = 0.0625f32;
    let high = f32::from_bits(cut.to_bits() + 1);
    let colors = [
        [1., 0., 0.25, 0., 1., cut, 0., 0.75],
        [0., high, 0., 0.125, 0.5, 0., 0., cut],
        [0., -0.0, -1., 0., 0.25, 0.25, 0., 0.],
        [0.75, 0., 0., 0., 0., 0.5, 0.125, 0.],
    ];
    let images = colors.map(|p| Box::new(upload(q, p)));
    let source = [46u32, 47, 48, 49, 50].map(|n| Box::new(upload(q, [n as f32; 8])));
    for (i, t) in images.iter().enumerate() {
        f.write(TILE + 31 + i, Some(t), mip(1));
    }
    for (i, t) in source.iter().enumerate() {
        f.write(TILE + 46 + i, Some(t), mip(1));
    }
    let edge = upload(q, [cut; 8]);
    let above = upload(q, [high; 8]);
    f.write(TILE + 40, Some(&edge), mip(1));
    f.write(TILE + 41, Some(&above), mip(1));
    f.write(TILE + 64, None, mip(1));
    let jobs = [7, 7];
    for mesh in [false, true] {
        for count in 0..=15u32 {
            f.submit(q, f.direct(mesh, 4, [0, 31, count, 1]), jobs, None, None);
            let a = expected(&colors, count, 0, false);
            let b = expected(&colors, (count + 1) & 15, 1, false);
            f.expect([a, b, a, b]);
            let pixels = read::<128>(&f.pixels);
            for (chunk, pixel) in pixels
                .chunks_exact(64)
                .flat_map(|row| row[..16].chunks_exact(4))
                .zip([a, b, a, b, a, b, a, b])
            {
                assert_eq!(chunk, pixel.map(f32::to_bits));
            }
        }
        for base in [40, 64] {
            f.submit(q, f.direct(mesh, 4, [0, base, 4, 0]), jobs, None, None);
            f.expect([[0.; 4]; 4]);
        }
        // The successor of the cutoff must still execute the body.
        f.submit(
            q,
            f.direct(mesh, 4, [0, 41, 1, 0]),
            jobs,
            None,
            Some("texture SRV t57 space 1, table slot 58"),
        );
        // The first sample at t31 sets the balance to zero. The next
        // lookup at t30 must fail even though no contribution is possible.
        f.submit(
            q,
            f.direct(mesh, 4, [0, 30, 5, 0]),
            jobs,
            None,
            Some("texture SRV t30 space 1, table slot 31"),
        );
    }
    f.dense(views::srv_entry(Some(&images[0]), Some(&mip(1))).unwrap());
    for mesh in [false, true] {
        f.submit(q, f.direct(mesh, 4, [0, 31, 14, 1]), jobs, None, None);
        let a = expected(&colors, 14, 0, true);
        let b = expected(&colors, 15, 1, true);
        f.expect([a, b, a, b]);
    }
}
