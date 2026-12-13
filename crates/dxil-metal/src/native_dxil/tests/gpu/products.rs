use super::*;
use crate::native_dxil::tests::products::{FAST, PRECISE};

#[derive(Clone, Copy, Debug)]
enum Order {
    Source,
    Bytecode,
    Ordered,
}

fn input(i: u32) -> [u32; 8] {
    let mut n = i;
    std::array::from_fn(|_| {
        n = n.wrapping_mul(1664525).wrapping_add(1013904223);
        if i < 2048 {
            (((n >> 28) + 1) as f32 / 16.0).to_bits()
        } else {
            // Comparable finite magnitudes, with cancellation and signs.
            (n & 0x807fffff) | 0x3f800000
        }
    })
}

// Source describes the precise build. The optimized DXIL has already
// regrouped the outer additions. Evaluate its order separately. mul_add
// performs a single binary32 rounding on the host.
fn expected(v: [u32; 8], order: Order) -> u32 {
    let [a, b, c, d, e, f, g, h] = v.map(f32::from_bits);
    let x = a * e + b * f;
    let y = c * g + d * h;
    let z = a * b - h * g;
    match order {
        Order::Source => (((x * h + y * e) + z * c) + d * f) + b * b,
        Order::Bytecode => (((d * f + b * b) + y * e) + x * h) + z * c,
        Order::Ordered => {
            let x = a.mul_add(e, b * f);
            let y = c.mul_add(g, d * h);
            let z = a.mul_add(b, -(h * g));
            x.mul_add(h, y.mul_add(e, z.mul_add(c, d.mul_add(f, b * b))))
        }
    }
    .to_bits()
}

fn check(reference: bool) {
    let g = Gpu::new();
    let rs = crate::native_dxil::tests::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let values: Vec<_> = (0..4096).map(input).collect();
    let mut differences = [0usize; 2];
    for (i, &v) in values.iter().enumerate() {
        let ordered = expected(v, Order::Ordered);
        for (j, order) in [Order::Source, Order::Bytecode].into_iter().enumerate() {
            if expected(v, order) != ordered {
                assert!(i >= 2048);
                differences[j] += 1;
            }
        }
    }
    assert!(differences.into_iter().all(|n| n > 0));
    let run = |k: &Kernel, n: usize, order: Order| {
        let got = super::waves::dispatch(
            &g,
            k,
            &rs,
            values[..n].as_flattened(),
            n,
            [(n / 32) as u32, 1, 1],
        );
        assert_eq!(got.len(), n);
        for (i, (a, &v)) in got.iter().zip(&values).enumerate() {
            assert_eq!(*a, expected(v, order), "lane {i}, {order:?}");
        }
    };
    for code in [FAST, PRECISE] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        if reference {
            // The converter may choose other valid contractions in the
            // fast build. Compare only exact dyadic inputs for that case.
            run(
                &g.reference(&req),
                if code == PRECISE { 4096 } else { 2048 },
                Order::Source,
            );
            continue;
        }
        for ordered_products in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    ordered_products,
                    ..Passes::NONE
                },
            )
            .unwrap();
            let order = if code == PRECISE {
                Order::Source
            } else if ordered_products {
                Order::Ordered
            } else {
                Order::Bytecode
            };
            run(&g.native(&t), 4096, order);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn compare_product_orders() {
    check(false)
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_precise_and_exact_products() {
    check(true)
}
