use super::super::reciprocal::{BRANCH, STRICT};
use super::*;

const GUARD: u32 = 0xcdcd_cdcd;

// Neither fixture requests fp32-denorm-mode=preserve. Pin the Apple
// GPU's signed flush-to-zero result on the original and candidate paths,
// including the half-minimum quotient at the upper reciprocal limit.
fn result_bits(x: f32) -> u32 {
    if x.is_subnormal() {
        x.to_bits() & 0x8000_0000
    } else {
        x.to_bits()
    }
}

fn check_reciprocal(r: f32, y: f32) {
    let near = 1.0f32 / y.abs();
    let m = f64::from(y.abs());
    let spacing = if f64::from(near) * m > 1.0 {
        near - near.next_down()
    } else {
        near.next_up() - near
    };
    // Binary64 represents both products of binary32 operands exactly.
    assert!(r.is_finite());
    assert!(
        (f64::from(r) * f64::from(y) - 1.0).abs() <= f64::from(spacing) * m,
        "{y} -> {r}"
    );
}

fn run(reference: bool) {
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let mut cases = vec![
        [41.0f32, 41., -1681., 1.],
        [-41., 41., 1681., 1.],
        [41., -41., 1681., 1.],
        [41.0f32.next_down(), 41., -1681., 1.],
        [1.0f32.next_up(), 1. - f32::EPSILON, -1., 1.],
        [13.125, -7., -1., 1.],
        [1., 1., 9., 0.],
    ];
    if !reference {
        for word in [0, 0x00800000, 0x7e800000, 0x7e800001, 0x7f7fffff] {
            for sign in [0, 0x80000000] {
                cases.push([0.5, f32::from_bits(word | sign), 1., 1.]);
            }
        }
    }
    let data = cases
        .iter()
        .flatten()
        .copied()
        .map(f32::to_bits)
        .collect::<Vec<_>>();
    let dispatch = |k: &Kernel| {
        super::waves::dispatch(
            &g,
            k,
            &rs,
            &data,
            data.len(),
            [cases.len().try_into().unwrap(), 1, 1],
        )
    };
    for (code, fast) in [(BRANCH, true), (STRICT, false)] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let mut control = None::<Vec<u32>>;
        for (reciprocal, unit_ratio) in [(false, false), (true, false), (true, true)] {
            let tr = translate_with_passes(
                &req,
                Passes {
                    reciprocal,
                    unit_ratio,
                    fuse_products: reciprocal,
                    ..Passes::default()
                },
            )
            .unwrap();
            let output = dispatch(&g.native(&tr));
            let enabled = fast && reciprocal;
            for (i, &[x, y, z, w]) in cases.iter().enumerate() {
                let row = &output[4 * i..4 * i + 4];
                if w == 0. {
                    assert_eq!(row, [GUARD, GUARD, GUARD, z.to_bits()]);
                    continue;
                }
                if reciprocal && (!fast || !(0x00800000..=0x7e800000).contains(&y.abs().to_bits()))
                {
                    assert_eq!(
                        &row[..2],
                        &control.as_ref().unwrap()[4 * i..4 * i + 2],
                        "unchanged division {i}"
                    );
                }
                let r = f32::from_bits(row[1]);
                let expected = if enabled && (0x00800000..=0x7e800000).contains(&y.abs().to_bits())
                {
                    check_reciprocal(r, y);
                    x * r
                } else {
                    assert_eq!(r.to_bits(), result_bits(1.0 / y), "direct reciprocal {i}");
                    x / y
                };
                let sum = if enabled { x.mul_add(y, z) } else { x * y + z };
                assert_eq!(
                    row,
                    [result_bits(expected), r.to_bits(), sum.to_bits(), GUARD],
                    "row {i}, fast {fast}, reciprocal {reciprocal}"
                );
            }
            if !reciprocal {
                control = Some(output.clone());
            }
            if reference && enabled {
                assert_eq!(output, dispatch(&g.reference(&req)));
            }
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn reciprocal_bounds_and_fallback() {
    run(false)
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn compare_scoped_reciprocal() {
    run(true)
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn unit_ratio_signed_endpoints() {
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(BRANCH, Some(&rs), &opts);
    let mut data = Vec::new();
    for sign in [0, 0x8000_0000] {
        for bits in [
            0, 1, 0x007fffff, 0x00800000, 0x00800001, 0x7e7fffff, 0x7e800000, 0x7e800001,
            0x7f7fffff, 0x7f800000, 0x7f800001, 0x7fc12345,
        ] {
            data.extend([0.5f32.to_bits(), sign | bits, 0, 1f32.to_bits()]);
        }
    }
    let run = |unit_ratio| {
        let tr = translate_with_passes(
            &req,
            Passes {
                reciprocal: true,
                unit_ratio,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(tr.msl.contains(" = pf_unit_ratio("), unit_ratio);
        super::waves::dispatch(
            &g,
            &g.native(&tr),
            &rs,
            &data,
            data.len(),
            [(data.len() / 4) as u32, 1, 1],
        )
    };
    let control = run(false);
    let trial = run(true);
    assert_eq!(trial, control);
    for (input, output) in data.chunks_exact(4).zip(trial.chunks_exact(4)) {
        let y = f32::from_bits(input[1]);
        let r = f32::from_bits(output[1]);
        if y.is_nan() {
            assert!(r.is_nan());
        } else if y == 0.0 || y.is_subnormal() {
            assert_eq!(r, f32::INFINITY.copysign(y));
        } else if y.abs().to_bits() > 0x7e800000 {
            assert_eq!(r.to_bits(), 0.0f32.copysign(y).to_bits());
        } else {
            check_reciprocal(r, y);
        }
    }
}
