use super::*;

#[test]
fn linear_mips_and_endpoints_require_their_own_shared_guard() {
    let rs = layout();
    let opts = CompileOptions::default();
    let translate = |code: &[u8], passes| {
        translate_with_passes(&CompileRequest::new(code, Some(&rs), &opts), passes).unwrap()
    };
    for base in [Passes::NONE, Passes::default()] {
        let enabled = Passes {
            share_gradients: true,
            short_gradient_lines: true,
            share_filters: true,
            share_levels: true,
            level_endpoints: false,
            shared_sample_guards: true,
            primary_mip: true,
            linear_mip_pairs: true,
            // The clamp has its own pass record and a dedicated differential test.
            line_extrema: false,
            compact_footprints: false,
            shared_ellipse: false,
            shared_line_samples: false,
            line_blends: false,
            guarded_endpoints: true,
            ..base
        };
        let off = |p| Passes {
            linear_mip_pairs: false,
            guarded_endpoints: false,
            ..p
        };
        for code in [MS, VS, FILTERED, REPEATED, INDEPENDENT] {
            assert_eq!(translate(code, enabled), translate(code, off(enabled)));
        }
        for p in [
            Passes {
                shared_sample_guards: false,
                ..enabled
            },
            Passes {
                primary_mip: false,
                ..enabled
            },
            Passes {
                level_endpoints: true,
                short_gradient_lines: false,
                ..enabled
            },
            Passes {
                share_gradients: false,
                share_levels: false,
                ..enabled
            },
        ] {
            assert_eq!(
                translate(packed_taps::PLANE, p),
                translate(packed_taps::PLANE, off(p))
            );
        }
        for (code, pairs, endpoints) in [
            (GRADIENTS, true, false),
            (LINES, true, false),
            (LEVELS, false, true),
            (packed_taps::PLANE, true, true),
            (packed_taps::SHIFTED, true, true),
        ] {
            let control = translate(code, off(enabled));
            for (linear_mip_pairs, guarded_endpoints) in
                [(true, false), (false, true), (true, true)]
            {
                let mut candidate = translate(
                    code,
                    Passes {
                        linear_mip_pairs,
                        guarded_endpoints,
                        ..enabled
                    },
                );
                // Three sites in GRADIENTS share positive axes. The
                // reversed site still uses the ordinary short-line helper.
                let grouped = code == GRADIENTS && linear_mip_pairs && enabled.shared_footprints;
                let extra = usize::from(grouped);
                assert_eq!(candidate.msl.matches(" = pf_plan(").count(), extra);
                assert_eq!(candidate.msl.matches(" = pf_planned(").count(), 3 * extra);
                assert_eq!(
                    candidate
                        .optimizations
                        .iter()
                        .filter(|o| o.pass == "shared_footprints")
                        .count(),
                    2 * extra
                );
                for (name, slow, pass, expected) in [
                    (
                        "pf_grad_plane",
                        "pf_grad_other",
                        "linear_mip_pairs",
                        pairs && linear_mip_pairs,
                    ),
                    (
                        "pf_shared_level",
                        "pf_other_level",
                        "guarded_endpoints",
                        endpoints && guarded_endpoints,
                    ),
                ] {
                    let count = usize::from(expected);
                    assert_eq!(
                        candidate
                            .optimizations
                            .iter()
                            .filter(|o| o.pass == pass)
                            .count(),
                        count
                    );
                    assert_eq!(
                        candidate.msl.matches(&format!("{slow}(")).count(),
                        2 * count + usize::from(grouped && pass == "linear_mip_pairs")
                    );
                    if expected {
                        let body = candidate
                            .msl
                            .split_once(&format!("float4 {name}("))
                            .unwrap()
                            .1
                            .split_once("\n}")
                            .unwrap()
                            .0;
                        let null = body.find("is_null_texture(t.tex)").unwrap();
                        let sampler = body.find("->slots[pf_slot]").unwrap();
                        assert!(null < sampler && sampler < body.find("smp.meta").unwrap());
                        assert!(sampler < body.find("get_num_mip_levels").unwrap());
                        assert!(body.contains(&format!("return {slow}(t, smp,")));
                        if pass == "linear_mip_pairs" {
                            assert!(body.contains("pf_last_lod(pf_limits, last) != last"));
                            assert!(
                                body.find("if (l == base) return a;").unwrap()
                                    < body.find("at(base + 1.0f)").unwrap()
                            );
                        }
                    }
                }
                for needle in [
                    "is_null_texture(",
                    "pf_indexed_fault(",
                    " = pf_shared_level(",
                    " = pf_grad_plane(",
                    "pf_primary_mip(",
                    "int2(1, 0)",
                ] {
                    let delta = match needle {
                        "is_null_texture(" => extra as isize,
                        " = pf_grad_plane(" => -3 * extra as isize,
                        _ => 0,
                    };
                    assert_eq!(
                        candidate.msl.matches(needle).count() as isize,
                        control.msl.matches(needle).count() as isize + delta,
                        "{needle}"
                    );
                }
                candidate.optimizations.retain(|o| {
                    !matches!(
                        o.pass,
                        "linear_mip_pairs" | "guarded_endpoints" | "shared_footprints"
                    )
                });
                if (pairs && linear_mip_pairs) || (endpoints && guarded_endpoints) {
                    candidate.msl.clone_from(&control.msl);
                }
                assert_eq!(candidate, control);
            }
        }
    }
}
