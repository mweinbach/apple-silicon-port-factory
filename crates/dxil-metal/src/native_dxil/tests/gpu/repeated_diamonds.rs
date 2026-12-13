use super::*;
use crate::native_dxil::tests::repeated_diamonds::{CODE, PRECISE};

// All inputs, intermediate products and quotients are exactly representable
// in binary32. Exercise equality at each guard and zero/negative divisors.
fn vectors() -> (Vec<u32>, Vec<u32>) {
    let mut input = vec![];
    let mut output = vec![];
    let mut paths = [0; 8];
    for id in 0usize..4096 {
        let n = (id * 1259) & 4095;
        let x = (n % 16) as f64 * 0.25 - 2.;
        let y = [-2., -0.25, 0., 0.125, 0.25, 0.5, 1., 2.][n >> 4 & 7];
        let z = [0., 0.25, 0.9375, 1., 1.0625, 1.5, 2., 3.][n >> 7 & 7];
        let w = [-1., 0., 0.125, 1.][n >> 10];
        input.extend([x, y, z, w].map(|v| (v as f32).to_bits()));
        let path = 4 * usize::from(w > 0.) + 2 * usize::from(z > 1.) + usize::from(x.abs() < y);
        paths[path] += 1;
        let u = if z > 1. { (2.0_f64 - z).max(0.) } else { z };
        let v = if x.abs() < y {
            (x + y) * (x + y) / y
        } else {
            u
        };
        let b = (v * u).min(1.);
        let a = if w > 0. { b + w } else { z };
        output.extend([a, b].map(|v| (v as f32).to_bits()));
    }
    assert!(paths.into_iter().all(|n| n > 0));
    (input, output)
}

fn check(reference: bool) {
    let g = Gpu::new();
    let rs = crate::native_dxil::tests::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let (values, expected) = vectors();
    let run = |k: &Kernel| {
        let got = super::waves::dispatch(&g, k, &rs, &values, expected.len(), [128, 1, 1]);
        assert_eq!(got.len(), expected.len());
        for (j, (a, b)) in got.iter().zip(&expected).enumerate() {
            assert_eq!(a, b, "lane {} component {}", j / 2, j % 2);
        }
    };
    for code in [PRECISE, CODE] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        if reference {
            run(&g.reference(&req));
            continue;
        }
        for base in [Passes::NONE, Passes::default()] {
            for repeated_diamonds in [false, true] {
                let t = translate_with_passes(
                    &req,
                    Passes {
                        repeated_diamonds,
                        ..base
                    },
                )
                .unwrap();
                if base == Passes::NONE {
                    let count = t
                        .optimizations
                        .iter()
                        .filter(|o| o.pass == "repeated_diamonds")
                        .count();
                    assert_eq!(
                        count,
                        if code == CODE && repeated_diamonds {
                            2
                        } else {
                            0
                        }
                    );
                }
                run(&g.native(&t));
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn repeated_guarded_divisions() {
    check(false)
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_guarded_divisions() {
    check(true)
}
