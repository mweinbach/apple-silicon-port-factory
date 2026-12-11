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

#[test]
fn simplify_only_fixed_and_interior_line_blends() {
    let rs = layout();
    let opts = CompileOptions::default();
    let lower = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    let helpers = include_str!("../../../texture/line_blends.metal");
    let enable = |p| Passes {
        line_blends: true,
        ..p
    };
    for base in [Passes::NONE, Passes::default()] {
        let control = Passes {
            share_gradients: true,
            short_gradient_lines: true,
            primary_mip: true,
            shared_sample_guards: true,
            linear_mip_pairs: true,
            shared_footprints: true,
            footprint_edges: true,
            line_blends: false,
            ..base
        };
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
                assert_eq!(after.msl.matches(helpers).count(), 1);
                let mut body = after.msl.replace(helpers, "");
                let n = if code == APART && !shared_line_samples {
                    2
                } else {
                    1
                };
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
                after.msl = body.replace(
                    "pf_between(a, at(base + 1.0f), l - base)",
                    "pf_weighted(a, at(base + 1.0f), l - base)",
                );
                let count = after.optimizations.len();
                after.optimizations.retain(|o| o.pass != "line_blends");
                assert_eq!(after.optimizations.len() + 1, count);
                assert_eq!(before, after);
            }
        }
    }
}
