use super::*;

#[test]
fn exact_scales_require_a_checked_square_and_keep_the_intermediate() {
    let rs = dual_sampler_layout();
    let opts = options();
    let enable = |p| Passes {
        prepared_scales: true,
        ..p
    };
    let flags = Passes {
        bounded_ellipse: true,
        shared_ellipse: true,
        prepared_squares: true,
        prepared_isotropic: true,
        prepared_single_lines: true,
        ..passes()
    };
    for code in [FILTERS, MIXED] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for off in [
            Passes {
                prepared_gradients: false,
                ..flags
            },
            Passes {
                prepared_squares: false,
                ..flags
            },
            Passes {
                bounded_ellipse: false,
                ..flags
            },
        ] {
            assert_eq!(
                translate_with_passes(&req, off).unwrap(),
                translate_with_passes(&req, enable(off)).unwrap()
            );
        }
        let plain = include_str!(concat!(env!("OUT_DIR"), "/square.metal"));
        let scaled = include_str!(concat!(env!("OUT_DIR"), "/square_scaled.metal"));
        assert!(plain.contains("eig.major2 / limited > 1.0f"));
        assert!(scaled.contains("eig.major2 > limited ?"));
        assert!(scaled.contains("ldexp(ldexp(p.axis, int2(-shift)), int2(exponent))"));
        for prepared_isotropic in [false, true] {
            let p = Passes {
                prepared_isotropic,
                ..flags
            };
            let before = translate_with_passes(&req, p).unwrap();
            let mut after = translate_with_passes(&req, enable(p)).unwrap();
            assert_eq!(after.msl.matches(scaled).count(), 1);
            let span = "float2 size = float2(float(t.tex.get_width()));";
            assert_eq!(after.msl.matches(span).count(), 1);
            assert!(!before.msl.contains(span));
            assert!(after.msl.contains("span != t.tex.get_height()"));
            after.msl = after
                .msl
                .replace(
                    span,
                    "float2 size = float2(t.tex.get_width(), t.tex.get_height());",
                )
                .replace(scaled, plain)
                .replace(
                    "pf_line_lod(pf_dx * size, pf_dy * size)",
                    "pf_isotropic_lod(pf_dx * size, pf_dy * size)",
                );
            let count = after.optimizations.len();
            after.optimizations.retain(|v| v.pass != "prepared_scales");
            assert_eq!(after.optimizations.len() + 1, count);
            assert_eq!(before, after);
        }
    }
}
