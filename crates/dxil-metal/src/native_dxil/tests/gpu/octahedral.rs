use super::*;
use crate::native_dxil::tests::octahedral::{CODE, PRECISE};

fn inputs() -> Vec<u32> {
    let mut words = Vec::new();
    // First use coordinates that are invariant to multiplication contraction.
    for i in 0..8 {
        for j in 0..8 {
            words.push((1 << i) | (1 << (11 + j)));
        }
    }
    // Every value on both axes. Include both endpoints, both sides of
    // each fold boundary, sign changes and independently permuted pairs.
    for y in 0..4096 {
        let n = (y as f64 / 4095. * 2. - 1.).abs();
        let limit = (n * 1023.5) as u32;
        for x in [
            0,
            1,
            1023,
            1024,
            2046,
            2047,
            limit,
            limit + 1,
            2047 - limit,
            2046 - limit,
            y & 2047,
            (y * 1987) & 2047,
        ] {
            words.push(x | (y << 11));
        }
    }
    words
}

fn expected(word: u32) -> [u32; 4] {
    // Binary64 holds the exact product of the unsigned field and scale.
    // Round after the product and after subtracting one. The rest of
    // the unfolded path is exact on this grid, including zero signs.
    let unpack = |n: u32, scale: u32| {
        let t = (f64::from(n) * f64::from(f32::from_bits(scale))) as f32;
        f64::from((f64::from(t) - 1.) as f32)
    };
    let x = unpack(word & 2047, 0x3a801002);
    let y = unpack(word >> 11 & 4095, 0x3a000801);
    let z = 1. - x.abs() - y.abs();
    let sx = if x < 0. { -1. } else { 1. };
    let sy = if y < 0. { -1. } else { 1. };
    let (a, b) = if z < 0. {
        (sx * (1. - y.abs()), sy * (1. - x.abs()))
    } else {
        (x, y)
    };
    [a, b, z, x.min(y)].map(|v| (v as f32).to_bits())
}

fn check(reference: bool) {
    let g = Gpu::new();
    let rs = crate::native_dxil::tests::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let input = inputs();
    assert_eq!(input.len() % 32, 0);
    let cpu: Vec<_> = input.iter().copied().map(expected).collect();
    assert!(cpu.iter().any(|p| p[0] == 0x80000000));
    assert!(cpu.iter().any(|p| p[1] == 0x80000000));
    for &p in &input[..64] {
        for (v, bits) in [(p & 2047, 0x3a801002), (p >> 11, 0x3a000801)] {
            let s = f32::from_bits(bits);
            assert_eq!(
                ((v as f32) * s - 1.).to_bits(),
                (v as f32).mul_add(s, -1.).to_bits()
            );
        }
    }
    let run = |k: &Kernel, n: usize| {
        let got = super::waves::dispatch(&g, k, &rs, &input[..n], 4 * n, [(n / 32) as u32, 1, 1]);
        assert_eq!(got.len(), 4 * n);
        for (j, v) in got.chunks_exact(4).enumerate() {
            assert_eq!(v, cpu[j], "lane {j} input {:#x}", input[j]);
        }
    };
    for code in [PRECISE, CODE] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        if reference {
            // Apple may fuse the fast shader. Compare all precise inputs
            // and the full independent contraction-invariant set for fast.
            run(
                &g.reference(&req),
                if code == PRECISE { input.len() } else { 64 },
            );
            continue;
        }
        for base in [Passes::NONE, Passes::default()] {
            for octahedral_coordinates in [false, true] {
                let t = translate_with_passes(
                    &req,
                    Passes {
                        octahedral_coordinates,
                        fuse_products: false,
                        ..base
                    },
                )
                .unwrap();
                if base == Passes::NONE {
                    let count = t
                        .optimizations
                        .iter()
                        .filter(|o| o.pass == "octahedral_coordinates")
                        .count();
                    assert_eq!(count, usize::from(code == CODE && octahedral_coordinates));
                }
                run(&g.native(&t), input.len());
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn checked_coordinate_folds() {
    check(false)
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_coordinate_folds() {
    check(true)
}
