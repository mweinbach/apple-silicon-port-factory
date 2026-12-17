use super::*;
use ir::{Op, Shader};

pub(super) const CODE: &[u8] = include_bytes!("../fixtures/observed_halves.dxil");

#[test]
fn draw_half_carry_preserves_escaping_payloads_and_the_stage_contract() {
    let code = include_bytes!("../fixtures/draw_half.dxil");
    let opts = CompileOptions::default();
    let rs = root(vec![]);
    let req = CompileRequest::new(code, Some(&rs), &opts);
    let run = |draw_half_carry| {
        inspect(
            &req,
            Passes {
                draw_half_carry,
                ..Passes::NONE
            },
        )
        .unwrap()
    };
    let control = run(false);
    let mut trial = run(true);
    let t = &mut trial.translation;
    assert_eq!(t.reflection.stage, ShaderStage::Fragment);
    assert!(t
        .msl
        .contains("as_type<uint>(finite_value) | (carry << 15)"));
    assert!(!t.msl.contains("pf_observed_half("));
    assert_eq!(t.optimizations.len(), 2);
    t.optimizations.retain(|o| o.pass != "draw_half_carry");
    let body = |s: &str| s.find("inline uint pf_first_hi(").unwrap();
    let original = &control.translation.msl;
    assert_eq!(&t.msl[body(&t.msl)..], &original[body(original)..]);
    t.msl.clone_from(original);
    assert_eq!(trial, control);
}

#[test]
fn draw_half_pairs_require_the_original_word_and_logical_shift() {
    let code = include_bytes!("../fixtures/draw_half.dxil");
    let opts = CompileOptions::default();
    let req = CompileRequest::new(code, None, &opts);
    for draw_half_carry in [false, true] {
        let run = |draw_half_pairs| {
            inspect(
                &req,
                Passes {
                    draw_half_carry,
                    draw_half_pairs,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let before = run(false);
        let mut after = run(true);
        if draw_half_carry {
            let t = &mut after.translation;
            assert_eq!(t.msl.matches(" = pf_unpack_pair(").count(), 1);
            assert!(!t.msl.contains(" = pf_unpack_half("));
            t.optimizations.retain(|o| o.pass != "draw_half_pairs");
            t.msl.clone_from(&before.translation.msl);
        }
        assert_eq!(before, after);
    }

    let mut shader = imported(code);
    let mut plan = verify::prepare(&mut shader, None).unwrap();
    plan.half_widen = math::HalfWiden::Carry;
    let count = |shader: &Shader| {
        let mut changes = Vec::new();
        emit::HalfPairs::derive(shader, &plan, &mut changes);
        changes.len()
    };
    assert_eq!(count(&shader), 1);
    let shift = shader.blocks[0]
        .code
        .iter()
        .position(|i| matches!(i.op, Op::Binary { code: 8, .. }))
        .unwrap();
    let [word, bits] = shader.blocks[0].code[shift].args[..] else {
        unreachable!()
    };
    shader.blocks[0].code[shift].args[0] = bits;
    assert_eq!(count(&shader), 0);
    shader.blocks[0].code[shift].args[0] = word;
    shader.values[bits].data = ir::Data::Bits(15);
    assert_eq!(count(&shader), 0);
    shader.values[bits].data = ir::Data::Bits(16);
    shader.blocks[0].code[shift].op = Op::Binary { code: 9, flags: 0 };
    assert_eq!(count(&shader), 0);
}

#[test]
fn only_discard_unobservable_nan_payloads() {
    assert!(!Passes::NONE.observed_halves);
    assert_eq!(
        Passes::default().observed_halves,
        cfg!(feature = "experimental-observed-halves")
    );
    let opts = CompileOptions::default();
    for addresses in [false, true] {
        let rs = numeric_root(addresses);
        let req = CompileRequest::new(CODE, Some(&rs), &opts);
        for base in [Passes::NONE, Passes::default()] {
            let compile = |observed_halves| {
                inspect(
                    &req,
                    Passes {
                        observed_halves,
                        ..base
                    },
                )
                .unwrap()
            };
            let mut trial = compile(true);
            let control = compile(false);
            assert_eq!(
                trial
                    .translation
                    .msl
                    .matches(" = pf_observed_half(")
                    .count(),
                1
            );
            assert_eq!(
                trial.translation.msl.matches(" = pf_unpack_half(").count(),
                1
            );
            let proof: Vec<_> = trial
                .translation
                .optimizations
                .iter()
                .filter(|o| o.pass == "observed_halves")
                .collect();
            assert_eq!(proof.len(), 1);
            let id = proof[0].value.unwrap();
            let at = format!("v{id} = pf_observed_half(");
            assert_eq!(trial.translation.msl.matches(&at).count(), 1);
            trial.translation.msl = trial
                .translation
                .msl
                .replace(math::OBSERVED_HALF, "")
                .replace(&at, &format!("v{id} = pf_unpack_half("));
            trial
                .translation
                .optimizations
                .retain(|o| o.pass != "observed_halves");
            assert_eq!(trial, control);
        }
        let req = CompileRequest::new(NUMERIC, Some(&rs), &opts);
        assert_eq!(
            translate_unoptimized(&req).unwrap(),
            translate_with_passes(
                &req,
                Passes {
                    observed_halves: true,
                    ..Passes::NONE
                }
            )
            .unwrap()
        );
    }
}

fn alter(change: impl FnOnce(&mut Shader, &mut bindings::Plan)) {
    let rs = numeric_root(false);
    let mut ir = imported(CODE);
    let mut plan = verify::prepare(&mut ir, Some(&rs)).unwrap();
    link_access(&mut ir, Some(&rs), &mut plan, Some(Passes::NONE)).unwrap();
    compute_guards(&ir, &mut plan);
    let mut log = Vec::new();
    plan.observed_halves = optimize::ObservedHalves::derive(&ir, &plan, &mut log);
    assert_eq!(log.len(), 1);
    assert!(plan.observed_halves.verify(&ir, &plan).is_ok());
    change(&mut ir, &mut plan);
    assert!(!optimize::ObservedHalves::derive(&ir, &plan, &mut Vec::new()).active());
    assert!(plan.observed_halves.verify(&ir, &plan).is_err());
    assert!(emit::source(&ir, &plan, "changed").is_err());
}

#[test]
fn recheck_escaping_uses_and_ordered_half_sinks() {
    alter(|ir, _| ir.disable_optimizations = true);
    alter(|ir, _| {
        let op = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| {
                matches!(i.op, Op::Binary { code: 2, .. })
                    && ir.values[i.result.unwrap()].ty == ir::FLOAT
            })
            .unwrap();
        op.op = Op::Binary { code: 3, flags: 0 };
    });
    alter(|ir, _| {
        let mut maxima = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .filter(|i| matches!(i.op, Op::Dx { opcode: 35, .. }));
        let first = maxima.next().unwrap().args[0];
        maxima.next().unwrap().args[0] = first;
    });
    for mode in 0..3 {
        alter(|ir, plan| {
            let i = ir
                .blocks
                .iter_mut()
                .flat_map(|b| &mut b.code)
                .find(|i| matches!(i.op, Op::Dx { opcode: 35, .. }))
                .unwrap();
            let id = i.result.unwrap();
            match mode {
                0 => i.args.swap(0, 1),
                1 => {
                    plan.numeric_extrema.insert(id);
                }
                _ => {
                    plan.coordinate_clamps.insert(id, 0);
                }
            }
        });
    }
}

#[test]
fn quiet_bit_excludes_both_infinities_and_all_finite_halves() {
    let mut changes = 0;
    for h in 0..=u16::MAX as u32 {
        let quiet = ((h & 0x7fff) + 0x03ff) & 0x8000;
        let result = h | (quiet >> 6);
        if h & 0x7fff > 0x7c00 {
            assert_eq!(result, h | 0x200);
        } else {
            assert_eq!(result, h);
        }
        changes += usize::from(h != result);
    }
    assert_eq!(changes, 1022);
}

#[test]
fn quiet_pairs_need_two_unobservable_payloads() {
    let code = include_bytes!("../fixtures/quiet_pair.dxil");
    for (draw_half_pairs, veto) in [(true, false), (false, false), (true, true)] {
        let opts = CompileOptions {
            compatibility_flags: if veto {
                crate::compat::DISABLE_NAN_INF_OPTIMIZATION
            } else {
                0
            },
            ..Default::default()
        };
        let req = CompileRequest::new(code, None, &opts);
        let run = |quiet_draw_pairs| {
            inspect(
                &req,
                Passes {
                    draw_half_carry: true,
                    draw_half_pairs,
                    quiet_draw_pairs,
                    ..Passes::NONE
                },
            )
            .unwrap()
        };
        let mut control = run(false);
        let mut trial = run(true);
        if draw_half_pairs && !veto {
            let t = &mut trial.translation;
            assert_eq!(t.msl.matches(" = pf_quiet_pair(").count(), 1);
            assert_eq!(
                t.optimizations
                    .iter()
                    .filter(|o| o.pass == "quiet_draw_pair")
                    .count(),
                1
            );
            t.msl = t
                .msl
                .replace(include_str!("../emit/quiet_pair.metal"), "")
                .replace("pf_quiet_pair(", "pf_unpack_pair(");
            t.optimizations.retain(|o| o.pass != "quiet_draw_pair");
            control
                .translation
                .optimizations
                .retain(|o| o.pass != "draw_half_pairs");
        }
        assert_eq!(control, trial);
    }
    let mut ir = imported(code);
    let mut plan = verify::prepare(&mut ir, None).unwrap();
    plan.half_widen = math::HalfWiden::Carry;
    plan.quiet_pairs = true;
    let count = |shader: &Shader| {
        let mut log = Vec::new();
        emit::HalfPairs::derive(shader, &plan, &mut log);
        assert_eq!(log.len(), 1);
        log.iter().filter(|o| o.pass == "quiet_draw_pair").count()
    };
    assert_eq!(count(&ir), 1);
    let maxima: Vec<_> = ir.blocks[0]
        .code
        .iter()
        .enumerate()
        .filter_map(|(j, i)| matches!(i.op, Op::Dx { opcode: 35, .. }).then_some(j))
        .collect();
    assert_eq!(maxima.len(), 2);
    for j in maxima {
        ir.blocks[0].code[j].args.swap(0, 1);
        assert_eq!(count(&ir), 0);
        ir.blocks[0].code[j].args.swap(0, 1);
    }
    let lane = ir.blocks[0]
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Dx { opcode: 131, .. }))
        .unwrap()
        .result
        .unwrap();
    let cast = ir.blocks[0]
        .code
        .iter_mut()
        .find(|i| matches!(i.op, Op::Cast(11)))
        .unwrap();
    cast.args[0] = lane;
    assert_eq!(count(&ir), 0);
}
