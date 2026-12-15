use super::super::ratio_residuals::{FAST, STRICT};
use super::*;

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_ratio_residuals() {
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    // Exact power-of-two divisors isolate the two binary32 rounding
    // decisions from any reciprocal error. Include values outside [0,1].
    let mut data = Vec::new();
    let mut ordered = Vec::new();
    let mut grouped = Vec::new();
    for n in 0..16384u32 {
        let x = (n % 1024) as f32 / 1023.;
        let y = ((n.wrapping_mul(317) + 43) % 1031) as f32 / 1023.;
        let d = [0.25, 0.5, 1., 2., 4.][n as usize % 5];
        data.extend([x * d, y * d, d, -0.0].map(f32::to_bits));
        ordered.extend([x, y, (1. - x) - y, -0.0].map(f32::to_bits));
        grouped.extend([x, y, 1. - (x + y), -0.0].map(f32::to_bits));
    }
    assert_ne!(ordered, grouped);
    for dxil in [FAST, STRICT] {
        let req = CompileRequest::new(dxil, Some(&rs), &opts);
        for ratio_residuals in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    ratio_residuals,
                    reciprocal: false,
                    ..Passes::default()
                },
            )
            .unwrap();
            let out =
                super::waves::dispatch(&g, &g.native(&t), &rs, &data, data.len(), [16384, 1, 1]);
            let expected = if ratio_residuals && dxil == FAST {
                &grouped
            } else {
                &ordered
            };
            for (i, (&actual, &want)) in out.iter().zip(expected).enumerate() {
                assert_eq!(
                    actual,
                    want,
                    "word {i}, fast={}, grouped={ratio_residuals}",
                    dxil == FAST
                );
            }
        }
    }
}
