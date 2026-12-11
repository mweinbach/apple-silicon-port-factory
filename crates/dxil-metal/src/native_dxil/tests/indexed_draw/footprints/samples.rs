use super::*;

#[test]
fn share_samples_only_with_both_checked_wrappers() {
    let rs = layout();
    let opts = CompileOptions::default();
    let lower = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    let signature = "static __attribute__((noinline)) float4 pf_short_apply(";
    let call =
        "  return pf_short_apply(t, smp, as_type<float>(uint(smp.meta)), pf_pos, fp, last);\n}\n";
    for base in [Passes::NONE, Passes::default()] {
        let control = Passes {
            share_gradients: true,
            short_gradient_lines: true,
            primary_mip: true,
            shared_sample_guards: true,
            linear_mip_pairs: true,
            shared_footprints: true,
            footprint_edges: true,
            shared_line_samples: false,
            line_blends: false,
            ..base
        };
        let enable = |passes| Passes {
            shared_line_samples: true,
            ..passes
        };
        // Every sample planned, none planned or no valid candidate.
        for code in [TWO_LINES, PAIRED, CHAIN, LINES, packed_taps::PLANE, MS, VS] {
            assert_eq!(lower(code, control), lower(code, enable(control)));
        }
        for off in [
            Passes {
                footprint_edges: false,
                ..control
            },
            Passes {
                linear_mip_pairs: false,
                ..control
            },
            Passes {
                shared_sample_guards: false,
                ..control
            },
        ] {
            assert_eq!(lower(APART, off), lower(APART, enable(off)));
        }
        let before = lower(APART, control);
        let mut after = lower(APART, enable(control));
        assert_eq!(after.msl.matches(signature).count(), 1);
        assert_eq!(after.msl.matches(call).count(), 2);
        assert_eq!(after.msl.matches(" = pf_grad_plane(").count(), 2);
        assert_eq!(after.msl.matches(" = pf_planned(").count(), 2);
        let start = after.msl.find(signature).unwrap();
        let end = after.msl[start..].find("\n}\n").unwrap() + start + 3;
        let body = after.msl[start..end]
            .split_once(") {\n")
            .unwrap()
            .1
            .to_owned();
        assert!(body.contains("float lod = fp.lod + bias;"));
        assert!(!body.contains("smp.meta"));
        let body = body.replace(" + bias;", " + as_type<float>(uint(smp.meta));");
        assert_eq!(before.msl.matches(&body).count(), 2);
        assert!(body.contains("if (one) return a;"));
        assert!(body.contains("if (l == base) return a;"));
        assert_eq!(body.matches("t.tex.sample(").count(), 1);
        after.msl.replace_range(start..end, "");
        after.msl = after.msl.replace(call, &body);
        let count = after.optimizations.len();
        after
            .optimizations
            .retain(|o| o.pass != "shared_line_samples");
        assert_eq!(after.optimizations.len() + 1, count);
        assert_eq!(after, before);
    }
}

fn check_line_transform(
    pass: &str,
    toggle: impl Fn(Passes, bool) -> Passes,
    restore: impl Fn(&str, usize) -> String,
) {
    let rs = layout();
    let opts = CompileOptions::default();
    let lower = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    let enable = |p| toggle(p, true);
    for base in [Passes::NONE, Passes::default()] {
        let control = toggle(
            Passes {
                share_gradients: true,
                short_gradient_lines: true,
                primary_mip: true,
                shared_sample_guards: true,
                linear_mip_pairs: true,
                shared_footprints: true,
                footprint_edges: true,
                ..base
            },
            false,
        );
        for code in [LEVELS, MS, VS] {
            assert_eq!(lower(code, control), lower(code, enable(control)));
        }
        for off in [
            Passes {
                linear_mip_pairs: false,
                ..control
            },
            Passes {
                short_gradient_lines: false,
                ..control
            },
            Passes {
                primary_mip: false,
                ..control
            },
            Passes {
                shared_sample_guards: false,
                ..control
            },
        ] {
            assert_eq!(lower(APART, off), lower(APART, enable(off)));
        }
        for code in [TWO_LINES, APART, LINES, packed_taps::PLANE] {
            for shared_line_samples in [false, true] {
                let passes = Passes {
                    shared_line_samples,
                    ..control
                };
                let before = lower(code, passes);
                let mut after = lower(code, enable(passes));
                let n = if code == APART && !shared_line_samples {
                    2
                } else {
                    1
                };
                after.msl = restore(&after.msl, n);
                let count = after.optimizations.len();
                after.optimizations.retain(|o| o.pass != pass);
                assert_eq!(after.optimizations.len() + 1, count);
                assert_eq!(before, after);
            }
        }
    }
}

#[test]
fn simplify_only_fixed_and_interior_line_blends() {
    check_line_transform(
        "line_blends",
        |p, line_blends| Passes { line_blends, ..p },
        |msl, n| {
            let helpers = include_str!("../../../texture/line_blends.metal");
            assert_eq!(msl.matches(helpers).count(), 1);
            let mut body = msl.replace(helpers, "");
            assert_eq!(body.matches("return pf_between(").count(), n);
            assert_eq!(body.matches("return pf_midpoint(").count(), n + 1);
            assert_eq!(
                body.matches("if (l == base) return a;\n  return pf_between(")
                    .count(),
                n
            );
            body = body.replace(
                "pf_midpoint(pf_tap(pf_pos - delta, l), pf_tap(pf_pos + delta, l))",
                "pf_weighted(pf_tap(pf_pos - delta, l), pf_tap(pf_pos + delta, l), 0.5f)",
            );
            body = body.replace(
                "pf_midpoint(a, sample_at(second, m))",
                "pf_weighted(a, sample_at(second, m), 0.5f)",
            );
            body.replace(
                "pf_between(a, at(base + 1.0f), l - base)",
                "pf_weighted(a, at(base + 1.0f), l - base)",
            )
        },
    );
}

#[test]
fn cap_short_line_lods_before_taking_the_numeric_lower_bound() {
    check_line_transform(
        "line_extrema",
        |p, line_extrema| Passes { line_extrema, ..p },
        |msl, n| {
            let old = "float l = min(last, pf_max(0.0f, pf_min(last, lod)));";
            let new = "float l = metal::fmax(0.0f, metal::fmin(last, lod));";
            assert_eq!(msl.matches(new).count(), n);
            assert!(!msl.contains(old));
            msl.replace(new, old)
        },
    );
}
