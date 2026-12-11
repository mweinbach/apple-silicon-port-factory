use super::*;

pub(super) const DIRECT: &[u8] = include_bytes!("../fixtures/direct_edges.dxil");

#[test]
fn direct_edges_preserve_loop_carried_values_and_conditional_stores() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |direct_phi_edges| {
            inspect(
                &CompileRequest::new(DIRECT, Some(&rs), &opts),
                Passes {
                    direct_phi_edges,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(false);
        let b = lower(true);
        let edits = b
            .translation
            .optimizations
            .iter()
            .filter(|o| o.pass == "direct_phi_edges")
            .count();
        assert!(edits >= 1);
        assert_eq!(a.input_ir, b.input_ir);
        assert_eq!(
            a.output_ir.matches("Jump(").count(),
            b.output_ir.matches("Jump(").count() + edits
        );
        for op in ["Branch {", "Phi(", "Dx { opcode: 140,"] {
            let count = |s: &str| s.matches(op).count();
            assert!(count(&a.output_ir) > 0);
            assert_eq!(count(&a.output_ir), count(&b.output_ir));
        }
    }
}

pub(super) const ADJACENT: &[u8] = include_bytes!("../fixtures/adjacent_tests.dxil");

#[test]
fn combine_only_pure_conditions_with_matching_exit_values() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], adjacent_tests| {
            inspect(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    adjacent_tests,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(ADJACENT, false);
        let b = lower(ADJACENT, true);
        assert_eq!(
            b.translation
                .optimizations
                .iter()
                .filter(|o| o.pass == "adjacent_tests")
                .count(),
            1
        );
        assert_eq!(a.input_ir, b.input_ir);
        assert_eq!(a.output_ir.matches("Branch {").count(), 6);
        assert_eq!(b.output_ir.matches("Branch {").count(), 5);
        for op in ["Compare {", "Dx { opcode: 139,", "Dx { opcode: 140,"] {
            let n = a.output_ir.matches(op).count();
            assert!(n > 0);
            assert_eq!(b.output_ir.matches(op).count(), n);
        }
        for code in [JOINED, ROOTS, SAT, COMPARE, PRECISE] {
            assert_eq!(lower(code, true), lower(code, false));
        }
    }
}

pub(super) const JOINED: &[u8] = include_bytes!("../fixtures/joined_arithmetic.dxil");

#[test]
fn join_both_operand_orders_and_preserve_conditional_work() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], joined_arithmetic| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    joined_arithmetic,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(JOINED, false);
        let b = lower(JOINED, true);
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "joined_arithmetic")
                .count(),
            2
        );
        let count = |s: &str, op: &str| {
            s.lines()
                .filter(|l| l.contains(" = (v") && l.contains(op))
                .count()
        };
        assert_eq!(count(&a.msl, " - "), count(&b.msl, " - ") + 2);
        for msl in [&a.msl, &b.msl] {
            assert_eq!(count(msl, " / "), 2);
        }
        for code in [COMPARE, ROOTS, SAT, PRECISE, CLAMPS] {
            assert_eq!(lower(code, true), lower(code, false));
        }
    }
}

pub(super) const ROOTS: &[u8] = include_bytes!("../fixtures/guarded_roots.dxil");

#[test]
fn predicate_only_single_square_roots_with_a_positive_zero_bypass() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], guarded_roots| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    guarded_roots,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(ROOTS, false);
        let b = lower(ROOTS, true);
        let count = |s: &str| s.matches("precise::sqrt(").count();
        assert_eq!(count(&a.msl), 4);
        assert_eq!(count(&b.msl), 4);
        assert_eq!(
            b.optimizations
                .iter()
                .filter(|o| o.pass == "guarded_roots")
                .count(),
            2
        );
        assert_eq!(
            b.msl
                .lines()
                .filter(|s| s.contains(" ? ") && s.contains("as_type<float>(0x00000000u)"))
                .count(),
            2
        );
        assert!(b.msl.contains("as_type<float>(0x80000000u)"));
        for code in [COMPARE, SAT, PRECISE, CLAMPS] {
            assert_eq!(lower(code, true), lower(code, false));
        }
    }
}

pub(super) const COMPARE: &[u8] = include_bytes!("../fixtures/compare_order.dxil");

#[test]
fn complement_only_the_four_unordered_inequalities() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], complement_comparisons| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    complement_comparisons,
                    ..base
                },
            )
            .unwrap()
        };
        let a = lower(COMPARE, false);
        let mut b = lower(COMPARE, true);
        assert_eq!(a.msl.matches(" = ((isnan(").count(), 4);
        assert_eq!(b.msl.matches(" = ((isnan(").count(), 0);
        let tests: Vec<_> = b.msl.lines().filter(|l| l.contains(" = !(")).collect();
        assert_eq!(tests.len(), 4);
        for op in [" <= ", " < ", " >= ", " > "] {
            assert_eq!(tests.iter().filter(|l| l.contains(op)).count(), 1);
        }
        let pass = "complement_comparisons";
        assert_eq!(b.optimizations.iter().filter(|o| o.pass == pass).count(), 4);
        b.optimizations.retain(|o| o.pass != pass);
        b.msl.clone_from(&a.msl);
        assert_eq!(a, b);
        for code in [SAT, PRECISE, CLAMPS] {
            assert_eq!(lower(code, true), lower(code, false));
        }
    }
}

pub(super) const CLAMPS: &[u8] = include_bytes!("../fixtures/ordered_clamps.dxil");

pub(super) const SAT: &[u8] = include_bytes!("../fixtures/saturate.dxil");
pub(super) const PRECISE: &[u8] = include_bytes!("../fixtures/saturate.precise.dxil");

#[test]
fn retain_inputs_stores_and_one_saturation_per_component() {
    let opts = CompileOptions::default();
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    for code in [SAT, PRECISE] {
        for base in [Passes::NONE, Passes::default()] {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            let lower = |scalar_identities| {
                translate_with_passes(
                    &req,
                    Passes {
                        scalar_identities,
                        native_saturate: false,
                        ordered_saturate: false,
                        ..base
                    },
                )
                .unwrap()
            };
            let direct = lower(false);
            let mut simple = lower(true);
            let prefix = "pf_min(1.0f, pf_max(0.0f, ";
            assert_eq!(direct.msl.matches(prefix).count(), 5);
            assert_eq!(simple.msl.matches(prefix).count(), 4);
            assert_eq!(direct.msl.matches(" = fabs(").count(), 1);
            assert!(!simple.msl.contains(" = fabs("));
            assert_eq!(
                simple
                    .optimizations
                    .iter()
                    .filter(|o| o.pass == "scalar_identities")
                    .count(),
                2
            );
            simple
                .optimizations
                .retain(|o| o.pass != "scalar_identities");
            simple.msl = direct.msl.clone();
            assert_eq!(simple, direct);
        }
    }
}

#[test]
fn narrow_only_saturate_to_the_precise_metal_operation() {
    let opts = CompileOptions::default();
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    for code in [SAT, PRECISE] {
        for scalar_identities in [false, true] {
            let req = CompileRequest::new(code, Some(&rs), &opts);
            let lower = |native_saturate| {
                translate_with_passes(
                    &req,
                    Passes {
                        scalar_identities,
                        native_saturate,
                        ordered_saturate: false,
                        ..Passes::default()
                    },
                )
                .unwrap()
            };
            let control = lower(false);
            let mut scoped = lower(true);
            let count = if scalar_identities { 4 } else { 5 };
            assert_eq!(
                scoped
                    .optimizations
                    .iter()
                    .filter(|x| x.pass == "native_saturate")
                    .count(),
                count
            );
            assert_eq!(
                scoped.msl.matches("metal::precise::saturate(").count(),
                count
            );
            assert!(!scoped.msl.contains("fast::saturate"));
            assert!(!scoped.msl.contains("pf_min(1.0f, pf_max(0.0f, "));
            scoped.optimizations.retain(|x| x.pass != "native_saturate");
            scoped.msl = control.msl.clone();
            assert_eq!(control, scoped);
        }
    }
}

#[test]
fn ordered_saturation_proves_the_bound_without_changing_binary_min_max() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for code in [SAT, PRECISE, CLAMPS] {
        for base in [Passes::NONE, Passes::default()] {
            let lower = |ordered_saturate, native_saturate| {
                translate_with_passes(
                    &CompileRequest::new(code, Some(&rs), &opts),
                    Passes {
                        ordered_saturate,
                        native_saturate,
                        numeric_saturate: false,
                        ..base
                    },
                )
                .unwrap()
            };
            let a = lower(false, false);
            let mut b = lower(true, false);
            // The older hardware experiment never grants a coordinate
            // proof, including when both options are requested.
            assert_eq!(lower(false, true), lower(true, true));
            if code == CLAMPS {
                assert_eq!(a, b);
                assert_eq!(a.msl.matches(" = pf_max(").count(), 2);
                assert_eq!(a.msl.matches(" = pf_min(").count(), 2);
                continue;
            }
            let n = a.msl.matches("pf_min(1.0f, pf_max(0.0f, ").count();
            assert!(n >= 4);
            assert_eq!(b.msl.matches(" = select(0.0f, min(1.0f, ").count(), n);
            assert_eq!(
                b.optimizations
                    .iter()
                    .filter(|o| o.pass == "ordered_saturate")
                    .count(),
                n
            );
            b.optimizations.retain(|o| o.pass != "ordered_saturate");
            b.msl.clone_from(&a.msl);
            assert_eq!(a, b);
        }
    }
}

pub(super) const BOUNDED: &[u8] = include_bytes!("../fixtures/bounded_saturates.dxil");
pub(super) const BOUNDED_PRECISE: &[u8] =
    include_bytes!("../fixtures/bounded_saturates.precise.dxil");

#[test]
fn do_not_fold_a_saturate_across_a_subtraction() {
    let opts = CompileOptions::default();
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    for code in [BOUNDED, BOUNDED_PRECISE] {
        let tr = translate_with_passes(
            &CompileRequest::new(code, Some(&rs), &opts),
            Passes {
                native_saturate: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(tr.msl.matches("metal::precise::saturate(").count(), 4);
        assert_eq!(tr.msl.matches("pf_min(1.0f, pf_max(0.0f, ").count(), 1);
        assert_eq!(
            tr.optimizations
                .iter()
                .filter(|o| o.pass == "native_saturate")
                .count(),
            4
        );
        let (inner, _) = tr
            .msl
            .lines()
            .find_map(|line| line.trim().split_once(" = pf_min(1.0f, pf_max(0.0f, "))
            .unwrap();
        assert!(tr.msl.contains(&format!(" - {inner});")));
    }
}

#[test]
fn bounded_saturates_keep_the_ordered_zero_guard_and_validate_new_ssa() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |bounded_saturates, falling_ramps, ordered_saturate, native_saturate| {
            translate_with_passes(
                &CompileRequest::new(BOUNDED, Some(&rs), &opts),
                Passes {
                    bounded_saturates,
                    falling_ramps,
                    ordered_saturate,
                    native_saturate,
                    numeric_saturate: false,
                    ..base
                },
            )
            .unwrap()
        };
        for (ordered, native) in [(false, false), (false, true), (true, true)] {
            assert_eq!(
                lower(false, false, ordered, native),
                lower(true, true, ordered, native)
            );
        }
        for (edge, ramp) in [(false, false), (true, false), (false, true), (true, true)] {
            let t = lower(edge, ramp, true, false);
            let count = |name: &str| t.optimizations.iter().filter(|o| o.pass == name).count();
            assert_eq!(count("bounded_saturates"), 2 * usize::from(edge));
            assert_eq!(count("falling_ramps"), usize::from(ramp));
            assert_eq!(
                t.msl.matches(" = select(0.0f, min(1.0f, ").count(),
                5 - 2 * usize::from(edge) - 2 * usize::from(ramp)
            );
            assert_eq!(
                t.msl.matches(" = select(0.0f, v").count(),
                2 * usize::from(edge)
            );
            assert_eq!(
                t.msl.matches(" * as_type<float>(0x40000000u)").count(),
                if ramp { 1 } else { 2 }
            );
            assert_eq!(t.msl.contains(" + as_type<float>(0xbf000000u)"), !ramp);
        }
    }
}

pub(super) const NORMAL_BOUNDS: &[u8] = include_bytes!("../fixtures/normal_bounds.dxil");

#[test]
fn normal_bounds_keep_zero_ties_and_unbounded_extrema_on_the_checked_path() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        let lower = |code: &[u8], normal_bounds| {
            translate_with_passes(
                &CompileRequest::new(code, Some(&rs), &opts),
                Passes {
                    normal_bounds,
                    ..base
                },
            )
            .unwrap()
        };
        // A positive minimum and a zero lower bound still use the original helpers.
        assert_eq!(lower(CLAMPS, false), lower(CLAMPS, true));
        let control = lower(NORMAL_BOUNDS, false);
        let mut fast = lower(NORMAL_BOUNDS, true);
        assert_eq!(fast.msl.matches(" = metal::fmax(").count(), 2);
        assert_eq!(fast.msl.matches(" = metal::fmin(").count(), 2);
        let n = fast.optimizations.len();
        fast.optimizations
            .retain(|item| item.pass != "normal_bounds");
        assert_eq!(fast.optimizations.len() + 4, n);
        fast.msl = fast
            .msl
            .replace(" = metal::fmax(", " = pf_max(")
            .replace(" = metal::fmin(", " = pf_min(");
        assert_eq!(control, fast);
    }
}

#[test]
fn numeric_saturate_replaces_only_the_ordered_clamp() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for base in [Passes::NONE, Passes::default()] {
        for code in [SAT, PRECISE, BOUNDED, BOUNDED_PRECISE, CLAMPS] {
            let lower = |numeric_saturate, ordered_saturate, native_saturate| {
                translate_with_passes(
                    &CompileRequest::new(code, Some(&rs), &opts),
                    Passes {
                        numeric_saturate,
                        ordered_saturate,
                        native_saturate,
                        bounded_saturates: true,
                        ..base
                    },
                )
                .unwrap()
            };
            for (ordered, native) in [(false, false), (false, true), (true, true)] {
                assert_eq!(lower(false, ordered, native), lower(true, ordered, native));
            }
            let mut before = lower(false, true, false);
            let mut after = lower(true, true, false);
            if code == CLAMPS {
                assert_eq!(before, after);
                continue;
            }
            let mut n = 0;
            let original = std::mem::take(&mut before.msl);
            for line in original.split_inclusive('\n') {
                let Some((prefix, inputs)) = line.split_once(" = select(0.0f, ") else {
                    before.msl.push_str(line);
                    continue;
                };
                let (positive, test) = inputs.rsplit_once(", ").unwrap();
                let operand = test.strip_suffix(" > 0.0f);\n").unwrap();
                let floor = format!("metal::fmax(0.0f, {operand})");
                let value = if positive == operand {
                    assert!(code == BOUNDED || code == BOUNDED_PRECISE);
                    floor
                } else {
                    assert_eq!(positive, format!("min(1.0f, {operand})"));
                    format!("as_type<float>(min(as_type<uint>({floor}), 0x3f800000u))")
                };
                before.msl.push_str(&format!("{prefix} = {value};\n"));
                n += 1;
            }
            assert!(n > 0);
            let count = after.optimizations.len();
            after.optimizations.retain(|o| o.pass != "numeric_saturate");
            assert_eq!(after.optimizations.len() + n, count);
            assert_eq!(after, before);
        }
    }
}

pub(super) const OBSERVED_EXTREMA: &[u8] = include_bytes!("../fixtures/observed_extrema.dxil");

#[test]
fn closed_extrema_and_positive_roots_are_independent() {
    let rs = waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    for observed_extrema in [false, true] {
        for positive_roots in [false, true] {
            let lower = |bytes: &[u8], saturate| {
                translate_with_passes(
                    &CompileRequest::new(bytes, Some(&rs), &opts),
                    Passes {
                        guarded_roots: true,
                        ordered_saturate: saturate,
                        observed_extrema,
                        positive_roots,
                        ..Passes::NONE
                    },
                )
                .unwrap()
            };
            let words = lower(
                include_bytes!("../fixtures/observed_extrema.words.dxil"),
                true,
            );
            assert!(!words
                .optimizations
                .iter()
                .any(|x| matches!(x.pass, "guarded_roots" | "positive_roots")));
            let a = lower(OBSERVED_EXTREMA, true);
            let changes = |name| a.optimizations.iter().filter(|x| x.pass == name).count();
            assert_eq!(
                changes("observed_extrema"),
                if observed_extrema { 3 } else { 0 }
            );
            assert_eq!(changes("positive_roots"), usize::from(positive_roots));
            assert_eq!(
                a.msl.matches(" = pf_min(").count(),
                if observed_extrema { 1 } else { 3 }
            );
            assert_eq!(
                a.msl.matches("abs(metal::fmax(0.0f, ").count(),
                usize::from(positive_roots)
            );
            // The raw load and the negative-zero bypass in ROOTS are ineligible.
            assert!(!lower(ROOTS, true).msl.contains("abs(metal::fmax(0.0f, "));
            assert!(!lower(OBSERVED_EXTREMA, false)
                .optimizations
                .iter()
                .any(|x| x.pass == "observed_extrema"));
        }
    }
}
