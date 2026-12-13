use super::super::threaded_joins::{layout, CODE};
use super::*;

fn check(reference: bool) {
    let g = Gpu::new();
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let mut kernels = vec![];
    if reference {
        kernels.push(g.reference(&req));
    } else {
        for base in [Passes::NONE, Passes::default()] {
            for threaded_joins in [false, true] {
                let t = translate_with_passes(
                    &req,
                    Passes {
                        threaded_joins,
                        ..base
                    },
                )
                .unwrap();
                assert_eq!(
                    t.optimizations.iter().any(|o| o.pass == "threaded_joins"),
                    threaded_joins
                );
                kernels.push(g.native(&t));
            }
        }
    }
    let l = rs.layout();
    // All three incoming edges of the final join occur in one group.
    for seed in [0u32, 29, u32::MAX, 0x8000_0000] {
        let values: Vec<_> = (0u32..64)
            .map(|i| seed.wrapping_add(0x9e37_79b9u32.wrapping_mul(i)))
            .collect();
        let src = g.buffer(&bytes(&values));
        let mut predicted = vec![0xcdcd_cdcdu32; 132];
        for lane in 0u32..32 {
            let result = if lane & 3 == 0 {
                [values[6], values[4], values[5], values[3]]
            } else {
                let mut v = [lane, lane + 1, 2 * lane, 7 * lane];
                if lane & 8 != 0 {
                    for j in 0..3 {
                        v[j] = v[j].wrapping_mul(values[j]).wrapping_add(values[4 + j]);
                    }
                    v[3] = v[3].wrapping_mul(values[8]).wrapping_add(values[9]);
                }
                v
            };
            let at = 4 * lane as usize;
            predicted[at..at + 4].copy_from_slice(&result);
        }
        for k in &kernels {
            let out = g.buffer(&bytes(&[0xcdcd_cdcd; 132]));
            let mut root = l.new_argument_buffer();
            root.set_root_descriptor(l, 0, src.gpuAddress());
            root.set_root_descriptor(l, 1, out.gpuAddress());
            g.dispatch(k, &root.bytes, &[&src, &out], &[], [1, 1, 1]);
            assert_eq!(read(&src), values);
            assert_eq!(read(&out), predicted, "seed {seed}");
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_threaded_joins() {
    check(false);
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_threaded_joins() {
    check(true);
}
