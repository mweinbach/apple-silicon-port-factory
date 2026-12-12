use super::*;

const RGB: &[u8] = include_bytes!("../../../fixtures/indexed_draw.checked_triple.dxil");

fn flags() -> Passes {
    Passes {
        bounded_ellipse: true,
        shared_ellipse: true,
        prepared_squares: true,
        prepared_scales: true,
        prepared_isotropic: true,
        prepared_single_lines: true,
        prepared_channels: true,
        prepared_handles: true,
        ..passes()
    }
}

#[test]
fn only_reuse_an_isotropic_plan_with_the_original_null_and_sampler_checks() {
    let rs = dual_sampler_layout();
    let opts = options();
    for (code, ty) in [(FILTERS, "float4"), (RGB, "float3")] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let compile = |p| translate_with_passes(&req, p).unwrap();
        let planes = |p| Passes {
            prepared_planes: true,
            ..p
        };
        let zeros = |p| Passes {
            prepared_zeros: true,
            ..p
        };
        let quarters = |p| Passes {
            prepared_quarters: true,
            ..p
        };
        for disabled in [
            Passes {
                prepared_scales: false,
                ..flags()
            },
            Passes {
                prepared_squares: false,
                ..flags()
            },
            Passes {
                shared_ellipse: false,
                ..flags()
            },
            Passes {
                bounded_ellipse: false,
                ..flags()
            },
            Passes {
                prepared_gradients: false,
                ..flags()
            },
        ] {
            assert_eq!(compile(disabled), compile(planes(zeros(disabled))));
        }
        let off = Passes {
            prepared_isotropic: false,
            ..flags()
        };
        assert_eq!(compile(off), compile(planes(off)));
        let off = Passes {
            prepared_handles: false,
            ..flags()
        };
        assert_eq!(compile(off), compile(quarters(off)));
        for line_blends in [false, true] {
            for prepared_handles in [false, true] {
                let p = Passes {
                    line_blends,
                    prepared_handles,
                    ..flags()
                };
                let before = compile(p);
                let mut after = compile(planes(p));
                let split = "namespace pf_filtered {";
                let (head, prev) = before.msl.split_once(split).unwrap();
                let (unchanged, fast) = after.msl.split_once(split).unwrap();
                assert_eq!(head, unchanged);
                assert!(head.contains("mode != 0xa1u"));
                assert_eq!(prev.matches(" = pf_ready_grad_plane(").count(), 1);
                assert!(!fast.contains("pf_ready_grad_plane("));
                assert_eq!(fast.matches(" = pf_ready_planned(").count(), 4);
                let marker = ", PFSquarePlan{float2(0), 0.0f, 129, 128});";
                assert_eq!(fast.matches(marker).count(), 1);
                let original = prev
                    .lines()
                    .find(|l| l.contains(" = pf_ready_grad_plane("))
                    .unwrap();
                let expected = original
                    .strip_suffix(");")
                    .unwrap()
                    .replace("pf_ready_grad_plane", "pf_ready_planned");
                assert!(fast.contains(&format!("{expected}{marker}")));
                let name = format!("{ty} pf_ready_planned(");
                let (body, _) = fast.split_once(&name).unwrap().1.split_once("\n}").unwrap();
                assert!(prev.contains(body));
                let (guard, _) = body.split_once("t.tex.get_num_mip_levels()").unwrap();
                assert!(guard.contains("if (is_null_texture(t.tex)) return"));
                assert!(fast.contains("if (exponent > 128)\n        return {pf_line_lod("));
                for token in [
                    "if (denied)",
                    "pf_indexed_fault(",
                    "discard_fragment();",
                    "pf_square_plan(",
                    "dfdx(",
                    "dfdy(",
                ] {
                    assert_eq!(
                        prev.matches(token).count(),
                        fast.matches(token).count(),
                        "{token}"
                    );
                }
                let count = after.optimizations.len();
                after.optimizations.retain(|o| o.pass != "prepared_planes");
                assert_eq!(after.optimizations.len() + 1, count);
                after.msl.clone_from(&before.msl);
                assert_eq!(before, after);
            }
        }
    }
}

#[test]
fn quarter_offsets_and_zero_gradients_only_change_their_checked_expressions() {
    let rs = dual_sampler_layout();
    let opts = options();
    let old = include_str!(concat!(env!("OUT_DIR"), "/square_scaled.metal"));
    let new = include_str!(concat!(env!("OUT_DIR"), "/square_scaled_zero.metal"));
    assert!(new.contains("if (word - 1u >= 0x7f7fffffu)"));
    assert_eq!(
        new.split_once("int power = ilogb(size);").unwrap().1,
        old.split_once("int power = ilogb(size);").unwrap().1
    );
    for code in [FILTERS, RGB, MIXED] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for prepared_planes in [false, true] {
            let base = Passes {
                prepared_planes,
                ..flags()
            };
            let before = translate_with_passes(&req, base).unwrap();
            for (prepared_zeros, prepared_quarters) in [(true, false), (false, true), (true, true)]
            {
                let mut after = translate_with_passes(
                    &req,
                    Passes {
                        prepared_zeros,
                        prepared_quarters,
                        ..base
                    },
                )
                .unwrap();
                let split = "namespace pf_filtered {";
                let (head, fast) = before.msl.split_once(split).unwrap();
                let mut expected = fast.to_owned();
                if prepared_zeros {
                    assert_eq!(fast.matches(old).count(), 1);
                    expected = expected.replace(old, new);
                }
                if prepared_quarters {
                    let span = if fast.contains("auto fp = pf_square(line, pf_tex.get_width()") {
                        "fp.span"
                    } else {
                        "span"
                    };
                    let scale = format!("({span} / 2.0f) * 0.5f");
                    assert_eq!(fast.matches(&scale).count(), 1);
                    expected = expected.replace(&scale, &format!("{span} * 0.25f"));
                }
                assert_eq!(after.msl, format!("{head}{split}{expected}"));
                let count = after.optimizations.len();
                after
                    .optimizations
                    .retain(|o| !matches!(o.pass, "prepared_zeros" | "prepared_quarters"));
                assert_eq!(
                    after.optimizations.len()
                        + usize::from(prepared_zeros)
                        + usize::from(prepared_quarters),
                    count
                );
                after.msl.clone_from(&before.msl);
                assert_eq!(before, after);
            }
        }
    }
}

#[test]
fn scale_new_and_reused_squares_inside_one_checked_handle_filter() {
    let rs = dual_sampler_layout();
    let opts = options();
    let req = CompileRequest::new(MIXED, Some(&rs), &opts);
    for prepared_quarters in [false, true] {
        let p = Passes {
            prepared_planes: true,
            prepared_quarters,
            ..flags()
        };
        let old = translate_with_passes(
            &req,
            Passes {
                prepared_handles: false,
                ..p
            },
        )
        .unwrap();
        let new = translate_with_passes(&req, p).unwrap();
        assert_eq!(old.access, new.access);
        assert_eq!(old.reflection, new.reflection);
        assert_eq!(old.fragment_gradients, new.fragment_gradients);
        let marker = "namespace pf_filtered {";
        let (original, before) = old.msl.split_once(marker).unwrap();
        let (ordinary, after) = new.msl.split_once(marker).unwrap();
        assert_eq!(original, ordinary);
        assert_eq!(before.matches("auto fp = pf_square(").count(), 2);
        assert_eq!(after.matches("auto fp = pf_square(").count(), 1);
        assert!(after.contains("auto fp = pf_square(line, pf_tex.get_width(), pf_dx, pf_dy);"));
        assert_eq!(after.matches("pf_tex.get_num_mip_levels()").count(), 1);
        for (helper, plan) in [
            ("pf_ready_single_line", "pf_square_plan(pf_dx, pf_dy)"),
            ("pf_ready_planned", "line"),
        ] {
            let body = after
                .split_once(&format!(" {helper}("))
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            let null = body.find("if (is_null_texture(t.tex)) return ").unwrap();
            let slot = body.find("->slots[").unwrap();
            let sample = body
                .find(&format!(
                    "return pf_short_handle(t.tex, smp, pf_pos, pf_dx, pf_dy, {plan});"
                ))
                .unwrap();
            assert!(null < slot && slot < sample);
            assert!(!body.contains("get_width()") && !body.contains("get_num_mip_levels()"));
        }
        for guard in [
            "is_null_texture(",
            "pf_indexed_fault(",
            "discard_fragment();",
            "pf_square_plan(",
            "dfdx(",
            "dfdy(",
        ] {
            assert_eq!(
                after.matches(guard).count(),
                before.matches(guard).count(),
                "{guard}"
            );
        }

        // The RGBA record path calls the ordinary helper outside the
        // namespace. Compare the two actual filter bodies in their scopes.
        assert_eq!(before.matches("return pf_short_apply(t, smp,").count(), 2);
        for (scope, name) in [
            (original, "float4 pf_short_apply("),
            (after, "float4 pf_short_handle("),
        ] {
            let filter = scope
                .split_once(name)
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            assert_eq!(filter.matches("if (one) return a;").count(), 1);
            assert_eq!(filter.matches("if (l == base) return a;").count(), 1);
        }

        // An independent one-tap caller still uses the footprint interface.
        let separate = translate_with_passes(
            &req,
            Passes {
                prepared_planes: false,
                ..p
            },
        )
        .unwrap();
        let (_, fast) = separate.msl.split_once(marker).unwrap();
        assert!(fast.contains("float inputLod, float2 span, bool single, float last"));
        assert!(fast.contains("pf_ready_grad_plane("));
        assert!(!fast.contains("pf_tex.get_width()"));
    }
}
