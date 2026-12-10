//! Mix sparse static rows, dynamic indices and a two-word trailing row.
use super::*;

const PS: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.rows.dxil");

pub(super) fn run(q: &Queue) {
    let f = Draw::with_argument(q, VS, PS, 0, root(RootDescriptorKind::Cbv, 0));
    for i in 7..=10 {
        f.write(TILE + i, Some(if i & 1 != 0 { &f.a } else { &f.b }), mip(1));
    }
    let cb = buffer(&[0; 70]);
    let short = buffer(&[0; 69]);
    for mesh in [false, true] {
        let draw = |va| {
            let mut l = f.begin_with(mesh, 4, |l| l.gfx_root.set_descriptor(0, va).unwrap());
            if mesh {
                l.dispatch_mesh(1, 1, 1).unwrap();
            } else {
                l.draw(3, 1, 0, 0).unwrap();
            }
            f.end(l)
        };
        for va in [0, cb.gpu_va + 1] {
            rejected(q, &draw(va), "null or misaligned root address");
        }
        rejected(q, &draw(short.gpu_va), "outside a live allocation");
        for k in [0u32, 1, 13, 15, u32::MAX] {
            let list = draw(cb.gpu_va);
            let mut data = [0u32; 70];
            let delta = (k & 15) as f32;
            let value = |i: usize| (i as f32 - 31.0) * 0.5 + delta;
            data[1] = k;
            for (i, p) in data.iter_mut().enumerate().take(68).skip(4) {
                *p = value(i).to_bits();
            }
            data[68] = 17;
            data[69] = 29;
            write(&cb, &data);
            f.submit(q, list, [7, 8], None, None);
            f.expect(std::array::from_fn(|i| {
                let row = (k.wrapping_add(i as u32) & 15) as usize;
                [
                    value(8) + value(11),
                    value(61) - value(62),
                    value(64) + value(66) + value(7 + 4 * row) + 17.,
                    if i & 1 == 0 { 40. } else { 62. },
                ]
            }));
        }
    }
}
