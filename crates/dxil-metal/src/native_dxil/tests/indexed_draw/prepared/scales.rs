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
        assert!(plain.contains("sqrt(eig.major2)"));
        assert!(!plain.contains("pf_root_ceiling("));
        assert!(scaled.contains("pf_root_ceiling(eig.major2)"));
        assert!(!scaled.contains("sqrt(eig.major2)"));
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

#[test]
fn scaled_tap_threshold_preserves_both_neighbors_of_every_power_of_four() {
    let helper = include_str!(concat!(env!("OUT_DIR"), "/square_scaled.metal"));
    let expression = "(as_type<uint>(squared) + 0x017ffffeu) >> 24) - 64";
    assert!(helper.contains(expression));
    let mut wrong = 0;
    for power in -63_i32..=63 {
        let base = ((2 * power + 127) as u32) << 23;
        for bits in (base - 2).max(0x0080_0000)..=base + 3 {
            let root = f32::from_bits(bits).sqrt().to_bits();
            let reference = ((root + 0x007f_ffff) >> 23) as i32 - 127;
            assert_eq!(reference, power + i32::from(bits > base + 1));
            let actual = ((bits + 0x017f_fffe) >> 24) as i32 - 64;
            assert_eq!(actual, reference, "square {bits:08x}");
            let unrounded = ((bits + 0x017f_ffff) >> 24) as i32 - 64;
            wrong += i32::from(unrounded != reference);
        }
    }
    assert_eq!(wrong, 127);
}
