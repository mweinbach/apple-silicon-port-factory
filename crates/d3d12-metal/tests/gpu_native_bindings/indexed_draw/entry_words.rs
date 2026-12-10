//! Update a bound root CBV after recording and compare both loop
//! results with scalar sums. Keep the texture read and its fault path.
use super::*;

const PS: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.entrywords.dxil");

pub(super) fn run(q: &Queue) {
    let f = Draw::with_argument(q, VS, PS, 0, root(RootDescriptorKind::Cbv, 0));
    for i in 7..=10 {
        f.write(TILE + i, Some(if i & 1 != 0 { &f.a } else { &f.b }), mip(1));
    }
    let cb = buffer(&[0; 4]);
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
        for (mode, bias, side) in [(0, 0, 1), (3, 0, 17), (0, 7, 9), (4, 7, 19), (9, 2, 11)] {
            let list = draw(cb.gpu_va);
            write(&cb, &[0, bias, mode, side]);
            f.submit(q, list, [7, 8], None, None);
            f.expect(std::array::from_fn(|i| {
                let x = i as u32;
                let mut sum = 0;
                let mut next = 0;
                for j in 0..mode {
                    sum += if (x + j) & 1 == 0 { x } else { mode };
                }
                if x >= 1 {
                    for j in 0..bias {
                        next += if (x + j) & 1 == 0 { mode } else { bias };
                    }
                }
                [
                    sum as f32,
                    next as f32,
                    (side ^ x) as f32,
                    if i & 1 == 0 { 11. } else { 33. },
                ]
            }));
        }
    }
}
