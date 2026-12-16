use super::*;
pub(super) const CODE: &[u8] = include_bytes!("../fixtures/shared_zero.dxil");
pub(super) const ARRAY: &[u8] = include_bytes!("../fixtures/array_zero.dxil");
pub(super) const ACTIVE: &[u8] = include_bytes!("../fixtures/active_array.dxil");

pub(super) fn active_layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![
            range(Class::Srv, 0, 1, 0),
            range(Class::Uav, 0, 1, 1),
            range(Class::Cbv, 0, 1, 2),
        ]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 1, 0)]),
    ])
}

#[test]
fn active_array_preserves_exclusion_and_requires_permission() {
    let rs = active_layout();
    for (hardware_zero_lod, veto) in [(true, false), (false, false), (true, true)] {
        let opts = CompileOptions {
            compatibility_flags: if veto {
                crate::compat::DISABLE_NAN_INF_OPTIMIZATION
            } else {
                0
            },
            ..Default::default()
        };
        let req = CompileRequest::new(ACTIVE, Some(&rs), &opts);
        let run = |active_array_zero| {
            translate_with_passes(
                &req,
                Passes {
                    array_zero_runs: true,
                    active_array_zero,
                    hardware_zero_lod,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = run(false);
        let mut after = run(true);
        if hardware_zero_lod && !veto {
            let (prefix, rest) = after.msl.split_once("pf_array_fast = true;").unwrap();
            assert!(prefix.contains("if (!valid) return;"));
            assert!(prefix.contains("pf_exclude0 ?"));
            assert!(prefix.contains("!pf_exclude0 && !is_null_texture(t.tex)"));
            assert!(prefix.contains("(smp.spatial & 255ul) == 1ul"));
            let (fast, slow) = rest.split_once("if (!pf_array_fast)").unwrap();
            assert_eq!(fast.matches("t.tex.get_array_size()").count(), 1);
            assert_eq!(fast.matches("pf_slice, level(0.0f)").count(), 4);
            assert_eq!(slow.matches("pf_args[0].unused").count(), 4);
            assert_eq!(prefix.matches("float4 pf_array_slow").count(), 1);
            assert_eq!(slow.matches(" = pf_array_slow").count(), 4);
            assert!(!slow.contains("pf_packed_filter("));
            after
                .optimizations
                .retain(|c| c.pass != "active_array_zero");
            after.msl.clone_from(&before.msl);
        }
        assert_eq!(after, before);
    }
}

#[test]
fn active_array_rejects_a_different_layer() {
    let rs = active_layout();
    let mut ir = imported(ACTIVE);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    link_access(&mut ir, Some(&rs), &mut plan, Some(Passes::NONE)).unwrap();
    compute_guards(&ir, &mut plan);
    let mut changes = Vec::new();
    emit::ArrayLevels::derive(&ir, &plan, false, &mut changes);
    assert!(changes.is_empty());
    emit::ArrayLevels::derive(&ir, &plan, true, &mut changes);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].pass, "active_array_zero");
    let sample = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .filter(|i| matches!(i.op, ir::Op::Dx { opcode: 62, .. }))
        .nth(1)
        .unwrap();
    sample.args[4] = sample.args[2];
    changes.clear();
    emit::ArrayLevels::derive(&ir, &plan, true, &mut changes);
    assert!(changes.is_empty());
}

#[test]
fn array_zero_runs_preserve_layers_offsets_and_fallback() {
    let root = sample_run::layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(ARRAY, Some(&root), &opts);
    let tr = |array_zero_runs| {
        translate_with_passes(
            &req,
            Passes {
                array_zero_runs,
                ..Passes::NONE
            },
        )
        .unwrap()
    };
    let before = tr(false);
    let mut after = tr(true);
    let (prefix, rest) = after.msl.split_once("pf_array_fast = true;").unwrap();
    let (fast, slow) = rest.split_once("if (!pf_array_fast)").unwrap();
    assert!(prefix.contains("!is_null_texture(t.tex) && t.meta == 0ul"));
    assert_eq!(fast.matches("t.tex.sample(").count(), 4);
    assert_eq!(fast.matches("t.tex.get_array_size()").count(), 4);
    assert!(fast.contains("level(0.0f), int2(-1, 1)"));
    assert!(fast.contains("level(0.0f), int2(1, 0)"));
    assert_eq!(slow.matches(" dx.op 62").count(), 5);
    assert!(slow.contains("level(as_type<float>(0x3f800000u) + pf_bias)"));
    after.optimizations.retain(|c| c.pass != "array_zero_runs");
    after.msl.clone_from(&before.msl);
    assert_eq!(after, before);
}

#[test]
fn array_zero_runs_stop_at_stores_and_nonzero_levels() {
    let root = sample_run::layout();
    let mut ir = imported(ARRAY);
    let mut plan = verify::prepare(&mut ir, Some(&root)).unwrap();
    link_access(&mut ir, Some(&root), &mut plan, Some(Passes::NONE)).unwrap();
    compute_guards(&ir, &mut plan);
    let mut changes = Vec::new();
    emit::ArrayLevels::derive(&ir, &plan, false, &mut changes);
    assert_eq!(changes.len(), 1);
    changes.clear();
    let code = &mut ir.blocks[0].code;
    let samples: Vec<_> = code
        .iter()
        .enumerate()
        .filter_map(|(j, i)| matches!(i.op, ir::Op::Dx { opcode: 62, .. }).then_some(j))
        .collect();
    let zero = code[samples[2]].args[9];
    code[samples[2]].args[9] = code[samples[4]].args[9];
    emit::ArrayLevels::derive(&ir, &plan, false, &mut changes);
    assert!(changes.is_empty());
    let code = &mut ir.blocks[0].code;
    code[samples[2]].args[9] = zero;
    let store = code
        .iter()
        .position(|i| matches!(i.op, ir::Op::Dx { opcode: 140, .. }))
        .unwrap();
    let effect = code.remove(store);
    code.insert(samples[2], effect);
    emit::ArrayLevels::derive(&ir, &plan, false, &mut changes);
    assert!(changes.is_empty());
}

pub(super) const PAIRED: &[u8] = include_bytes!("../fixtures/paired_zero.dxil");
pub(super) const LOOP: &[u8] = include_bytes!("../fixtures/sample_loop.dxil");
pub(super) const WEIGHTS: &[u8] = include_bytes!("../fixtures/paired_weights.dxil");
pub(super) fn paired_layout() -> std::sync::Arc<RootSignature> {
    root(vec![
        Param::DescriptorTable(vec![range(Class::Srv, 0, 2, 0), range(Class::Uav, 0, 1, 2)]),
        Param::DescriptorTable(vec![range(Class::Sampler, 0, 2, 0)]),
    ])
}

#[test]
fn paired_weights_keep_the_checked_branch() {
    let rs = paired_layout();
    for (code, veto, unit_ratio) in [
        (PAIRED, false, true),
        (WEIGHTS, true, true),
        (WEIGHTS, false, false),
        (WEIGHTS, false, true),
    ] {
        let opts = CompileOptions {
            compatibility_flags: if veto {
                crate::compat::DISABLE_NAN_INF_OPTIMIZATION
            } else {
                0
            },
            ..Default::default()
        };
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let run = |paired_floor| {
            translate_with_passes(
                &req,
                Passes {
                    paired_floor,
                    reciprocal: true,
                    unit_ratio,
                    paired_zero: true,
                    share_zero_lod: true,
                    hardware_zero_lod: true,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = run(false);
        let mut trial = run(true);
        if veto || code == PAIRED || !unit_ratio {
            assert_eq!(trial, before);
            continue;
        }
        let (_, body) = trial.msl.split_once("if (pf_pair) {").unwrap();
        let (hot, cold) = body.split_once("} else {").unwrap();
        assert_eq!(
            cold,
            before
                .msl
                .split_once("if (pf_pair) {")
                .unwrap()
                .1
                .split_once("} else {")
                .unwrap()
                .1
        );
        assert_eq!(hot.matches(" = t.tex.sample(").count(), 20);
        assert_eq!(hot.matches(" = t.tex.read(").count(), 20);
        assert_eq!(hot.matches("pf_rcp(min(").count(), 20);
        assert_eq!(hot.matches(" = metal::fmax(").count(), 20);
        assert_eq!(trial.msl.matches("pf_pair && (as_type<uint>(").count(), 1);
        let count = trial.optimizations.len();
        trial.optimizations.retain(|o| o.pass != "paired_floor");
        assert_eq!(count - trial.optimizations.len(), 1);
        trial.msl.clone_from(&before.msl);
        assert_eq!(trial, before);
    }
}

#[test]
fn rebuild_only_repeated_paired_samples() {
    let rs = paired_layout();
    let opts = CompileOptions::default();
    for (code, paired_zero) in [(PAIRED, true), (LOOP, false), (LOOP, true)] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        let tr = |sample_loop| {
            translate_with_passes(
                &req,
                Passes {
                    sample_loop,
                    paired_zero,
                    share_zero_lod: true,
                    hardware_zero_lod: true,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = tr(false);
        let mut after = tr(true);
        if !paired_zero || code == PAIRED {
            assert_eq!(after, before);
            continue;
        }
        assert_eq!(after.msl.matches("for (uint pf_base").count(), 2);
        assert!(after.msl.len() < before.msl.len());
        after.optimizations.retain(|o| o.pass != "sample_loop");
        after.msl.clone_from(&before.msl);
        assert_eq!(before, after);
    }
}

#[test]
fn paired_zero_requires_both_permissions() {
    let rs = paired_layout();
    for (share_zero_lod, hardware_zero_lod, veto) in [
        (false, true, false),
        (true, false, false),
        (true, true, true),
        (true, true, false),
    ] {
        let opts = CompileOptions {
            compatibility_flags: if veto {
                crate::compat::DISABLE_NAN_INF_OPTIMIZATION
            } else {
                0
            },
            ..Default::default()
        };
        let req = CompileRequest::new(PAIRED, Some(&rs), &opts);
        let tr = |paired_zero| {
            translate_with_passes(
                &req,
                Passes {
                    paired_zero,
                    share_zero_lod,
                    hardware_zero_lod,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = tr(false);
        let mut after = tr(true);
        if !share_zero_lod || !hardware_zero_lod || veto {
            assert_eq!(after, before);
            continue;
        }
        let count = after.optimizations.len();
        after.optimizations.retain(|o| o.pass != "paired_zero");
        assert_eq!(count - after.optimizations.len(), 1);
        assert_eq!(after.msl.matches("if (pf_pair)").count(), 1);
        assert_eq!(
            after.msl.matches("= t.tex.read(pf_snapped_point(").count(),
            4
        );
        assert_eq!(after.msl.matches("if (!is_null_texture(t.tex))").count(), 8);
        after.msl.clone_from(&before.msl);
        assert_eq!(after, before);
    }
}

#[test]
fn hardware_zero_requires_permission_to_refactor() {
    let root = sample_run::layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&root)).unwrap();
    link_access(&mut ir, Some(&root), &mut plan, Some(Passes::NONE)).unwrap();
    compute_guards(&ir, &mut plan);
    for (disabled, allowed) in [(true, true), (false, false), (false, true)] {
        ir.disable_optimizations = disabled;
        ir.can_refactor_float = allowed;
        let mut changes = Vec::new();
        let passes = Passes {
            hardware_zero_lod: true,
            ..Passes::NONE
        };
        optimize::hardware_zero_lod(&ir, &mut plan, &passes, &mut changes);
        let count = if !disabled && allowed { 5 } else { 0 };
        assert_eq!(changes.len(), count);
        assert_eq!(plan.hardware_zero_lod.len(), count);
    }
}

#[test]
fn hardware_zero_only_affects_explicit_zero_planes() {
    let opts = CompileOptions::default();
    let protected = CompileOptions {
        compatibility_flags: crate::compat::DISABLE_NAN_INF_OPTIMIZATION,
        ..Default::default()
    };
    let root = sample_run::layout();
    for share_zero_lod in [false, true] {
        let translate = |options: &CompileOptions, hardware_zero_lod| {
            let req = CompileRequest::new(CODE, Some(&root), options);
            translate_with_passes(
                &req,
                Passes {
                    hardware_zero_lod,
                    share_zero_lod,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        assert_eq!(translate(&protected, false), translate(&protected, true));
        let original = translate(&opts, false);
        let mut tr = translate(&opts, true);
        let before = tr.optimizations.len();
        tr.optimizations.retain(|o| o.pass != "hardware_zero_lod");
        assert_eq!(before - tr.optimizations.len(), 5);
        assert_eq!(
            tr.msl.matches("(smp.meta >> 56) == 0xa1ul").count(),
            if share_zero_lod { 2 } else { 5 }
        );
        assert_eq!(tr.msl.matches("if (!is_null_texture(t.tex))").count(), 6);
        assert!(tr.msl.contains("int2(1, -1)"));
        assert!(tr
            .msl
            .contains("level(as_type<float>(0x3f800000u) + pf_bias)"));
        tr.msl.clone_from(&original.msl);
        assert_eq!(tr, original);
    }
}

#[test]
fn packed_endpoint_requires_both_shared_calls_and_exact_planes() {
    let opts = CompileOptions::default();
    let root = sample_run::layout();
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    for (share_zero_lod, plane_fma) in [(false, true), (true, false), (true, true)] {
        let tr = |packed_zero_lod| {
            translate_with_passes(
                &req,
                Passes {
                    share_zero_lod,
                    plane_fma,
                    rgb_words: true,
                    packed_zero_lod,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let original = tr(false);
        let mut after = tr(true);
        if !share_zero_lod || !plane_fma {
            assert_eq!(after, original);
            continue;
        }
        let src = &after.msl;
        assert_eq!(src.matches("(smp.spatial & 255ul) == 1ul").count(), 1);
        assert!(src.contains("word != 0u && (word >> 24) != 0x4eu"));
        assert!(src.contains("uint(t.meta >> 32) != 0u && uint(t.meta) == 0u"));
        assert_eq!(src.matches("if (!is_null_texture(t.tex))").count(), 6);
        assert_eq!(
            src.matches("pf_packed_filter(").count(),
            original.msl.matches("pf_packed_filter(").count()
        );
        let before = after.optimizations.len();
        after.optimizations.retain(|c| c.pass != "packed_zero_lod");
        assert_eq!(before - after.optimizations.len(), 4);
        after.msl = original.msl.clone();
        assert_eq!(after, original);
    }
}

#[test]
fn inline_zero_view_keeps_filter_permissions_and_fallback() {
    let root = sample_run::layout();
    for veto in [false, true] {
        let mut opts = CompileOptions::default();
        if veto {
            opts.compatibility_flags = crate::compat::DISABLE_NAN_INF_OPTIMIZATION;
        }
        let req = CompileRequest::new(CODE, Some(&root), &opts);
        for (share_zero_lod, hardware_zero_lod) in [(false, true), (true, false), (true, true)] {
            let translate = |inline_zero_view| {
                translate_with_passes(
                    &req,
                    Passes {
                        share_zero_lod,
                        hardware_zero_lod,
                        inline_zero_view,
                        ..Passes::NONE
                    },
                )
                .unwrap()
            };
            let before = translate(false);
            let mut after = translate(true);
            if !share_zero_lod {
                assert_eq!(before, after);
                continue;
            }
            let (fallback, rest) = after
                .msl
                .split_once("float4 pf_zero_view_fallback(")
                .unwrap();
            assert!(fallback.ends_with("static __attribute__((noinline)) "));
            let (body, wrapper) = rest
                .split_once("static __attribute__((always_inline)) float4 pf_zero_view(")
                .unwrap();
            assert!(body.contains("pf_max(as_type<float>(uint(t.meta))"));
            let (direct, _) = wrapper.split_once("return pf_zero_view_fallback(").unwrap();
            assert!(direct.contains("if (t.meta == 0ul &&"));
            assert_eq!(
                direct.contains("(smp.meta >> 56) == 0xa1ul"),
                hardware_zero_lod && !veto
            );
            assert_eq!(after.msl.matches("= pf_zero_view(").count(), 4);
            assert_eq!(after.optimizations.len(), before.optimizations.len() + 4);
            after.optimizations.retain(|o| o.pass != "inline_zero_view");
            after.msl.clone_from(&before.msl);
            assert_eq!(before, after);
        }
    }
}

#[test]
fn share_four_lookups_and_preserve_offsets_levels_and_guards() {
    let opts = CompileOptions::default();
    let root = sample_run::layout();
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    for base in [Passes::NONE, Passes::default()] {
        for rgb_words in [false, true] {
            let tr = |share_zero_lod| {
                translate_with_passes(
                    &req,
                    Passes {
                        share_zero_lod,
                        level_calls: false,
                        inline_zero_view: false,
                        rgb_words,
                        ..base
                    },
                )
                .unwrap()
            };
            let original = tr(false);
            let mut after = tr(true);
            assert_eq!(after, tr(true));
            let src = &after.msl;
            assert_eq!(src.matches("float4 pf_zero_view(").count(), 1);
            assert_eq!(src.matches("= pf_zero_view(t, smp, ").count(), 4);
            assert_eq!(src.matches(" dx.op 62").count(), 6);
            assert_eq!(src.matches("if (!is_null_texture(t.tex))").count(), 6);
            assert!(src.contains("if (t.meta == 0ul && (smp.meta & ((1ul << 44) - 1ul)) == 0ul)"));
            assert!(src.contains("int2(1, -1)"));
            assert!(src.contains("level(as_type<float>(0x3f800000u) + pf_bias)"));
            assert!(
                src.contains("pf_max(as_type<float>(uint(t.meta)), pf_min(pf_hi, pf_requested))")
            );
            assert_eq!(
                after
                    .optimizations
                    .iter()
                    .filter(|c| c.pass == "share_zero_lod")
                    .count(),
                4
            );
            after.optimizations.retain(|c| c.pass != "share_zero_lod");
            after.msl = original.msl.clone();
            assert_eq!(after, original);
        }
    }
    assert_eq!(
        translate(&req).unwrap().msl.contains("= pf_zero_view("),
        cfg!(feature = "experimental-shared-zero-lod")
    );
}

#[test]
fn separate_floor_contracts_and_keep_short_groups_inline() {
    let root = sample_run::layout();
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&root)).unwrap();
    link_access(&mut ir, Some(&root), &mut plan, Some(Passes::NONE)).unwrap();
    compute_guards(&ir, &mut plan);
    let mut rows: Vec<_> = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter(|i| optimize::zero_lod_shape(&ir, &plan, i) == Some(true))
        .map(|i| plan.handles[&i.args[0]])
        .collect();
    rows.sort();
    rows.dedup();
    assert_eq!(rows.len(), 4);
    let mut changes = Vec::new();
    ir.disable_optimizations = true;
    optimize::share_zero_lod(&ir, &mut plan, &mut changes);
    assert!(changes.is_empty());
    ir.disable_optimizations = false;
    // A single unlinked image splits the eligible calls into groups of
    // three and one. Neither reaches the static call threshold.
    plan.access[rows[0]].heap_lod_samplers = Box::default();
    optimize::share_zero_lod(&ir, &mut plan, &mut changes);
    assert!(changes.is_empty());
    assert!(plan.shared_zero_lod.is_empty());
    for row in &rows {
        plan.access[*row].heap_lod_samplers = Box::default();
    }
    optimize::share_zero_lod(&ir, &mut plan, &mut changes);
    assert_eq!(changes.len(), 4);
    assert!(plan.shared_zero_lod.values().all(|v| !v));
    let source = emit::source(&ir, &plan, "planes").unwrap();
    assert_eq!(source.matches("= pf_zero_plane(t, smp, ").count(), 4);
    assert!(!source.contains("pf_zero_view("));
    // A stale plan must be rejected before emitting an incompatible body.
    plan.access[rows[0]].globally_coherent = true;
    assert!(emit::source(&ir, &plan, "planes").is_err());
}

#[test]
fn view_runs_require_fixed_reads_and_separate_filter_permission() {
    let rs = paired_layout();
    for (hardware_zero_lod, inline_zero_view, paired_zero, veto) in [
        (true, true, false, false),
        (false, true, false, false),
        (true, false, false, false),
        (true, true, true, false),
        (true, true, false, true),
    ] {
        let opts = CompileOptions {
            compatibility_flags: if veto {
                crate::compat::DISABLE_NAN_INF_OPTIMIZATION
            } else {
                0
            },
            ..Default::default()
        };
        let req = CompileRequest::new(PAIRED, Some(&rs), &opts);
        let run = |view_runs| {
            translate_with_passes(
                &req,
                Passes {
                    view_runs,
                    hardware_zero_lod,
                    inline_zero_view,
                    paired_zero,
                    share_zero_lod: true,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = run(false);
        let mut trial = run(true);
        if hardware_zero_lod && inline_zero_view && !paired_zero && !veto {
            assert_eq!(trial.msl.matches("bool direct = false;").count(), 4);
            assert_eq!(trial.msl.matches("= pf_zero_view(t, smp,").count(), 8);
            assert_eq!(
                trial
                    .msl
                    .matches("direct = pf_direct_view(t, smp);")
                    .count(),
                4
            );
            assert!(trial.msl.contains("word & 0xfd000000u"));
            trial.optimizations.retain(|o| o.pass != "view_runs");
            trial.msl.clone_from(&before.msl);
        }
        assert_eq!(trial, before);
    }
}
