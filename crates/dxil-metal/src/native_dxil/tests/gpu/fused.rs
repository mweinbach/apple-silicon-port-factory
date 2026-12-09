use super::super::fused::{FAST, STRICT};
use super::*;

fn check(reference: bool) {
    let gpu = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    // (1 + 2^-23) * (1 - 2^-23) = 1 - 2^-46. Separate multiplication
    // rounds to 1. A fused add or subtract retains the signed residual.
    let mut input = Vec::new();
    for z in [-1f32, 1., 1., -1.] {
        input.extend([0x3f80_0001, 0x3f7f_fffe, z.to_bits()]);
    }
    let one = 1f32.to_bits();
    let plus = (127 - 46) << 23;
    let minus = plus | 0x8000_0000;
    // The last product is also stored on its own and must stay split.
    let split = [0, 0, 0, one, 0];
    let contracted = [minus, minus, plus, one, 0];
    for (code, fast) in [(FAST, true), (STRICT, false)] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let run = |k: &Kernel| super::waves::dispatch(&gpu, k, &rs, &input, 5, [1, 1, 1]);
        for fuse_products in [false, true] {
            let tr = translate_with_passes(
                &req,
                Passes {
                    fuse_products,
                    ..Passes::default()
                },
            )
            .unwrap();
            let expected = if fast && fuse_products {
                contracted
            } else {
                split
            };
            assert_eq!(
                run(&gpu.native(&tr)),
                expected,
                "fast {fast}, fused {fuse_products}"
            );
        }
        if reference {
            let got = run(&gpu.reference(&req));
            assert_eq!(
                got,
                if fast { contracted } else { split },
                "reference fast {fast}"
            );
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn exact_fused_residuals() {
    check(false)
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn compare_fused_residuals() {
    check(true)
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn mad_table_residuals_and_precise_veto() {
    use super::super::fused::{TABLE, TABLE_PRECISE};
    let gpu = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    // Exact product is 1 - 2^-46. The middle expression uses a load
    // with alias metadata and the third one is a pair of binary operations.
    let neg_one = (-1.0f32).to_bits();
    let input = [0x3f80_0001, 0x3f7f_fffe, neg_one, 1];
    let residual = 0x8000_0000u32 | ((127 - 46) << 23);
    for (source, fast) in [(TABLE, true), (TABLE_PRECISE, false)] {
        let req = CompileRequest::new(source, Some(&rs), &opts);
        for fuse_mad in [false, true] {
            for fuse_products in [false, true] {
                let tr = translate_with_passes(
                    &req,
                    Passes {
                        fuse_mad,
                        fuse_products,
                        ..Passes::default()
                    },
                )
                .unwrap();
                let mad = if fast && fuse_mad { residual } else { 0 };
                let product = if fast && fuse_products { residual } else { 0 };
                let actual =
                    super::waves::dispatch(&gpu, &gpu.native(&tr), &rs, &input, 4, [1, 1, 1]);
                assert_eq!(
                    actual,
                    [mad, mad, product, neg_one],
                    "fast={fast} mad={fuse_mad} products={fuse_products}"
                );
            }
        }
    }
}
