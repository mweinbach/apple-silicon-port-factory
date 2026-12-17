//! A packed half word is an integer in 0..=65535 even for NaN and infinity.
//! Use this bound only through exact casts, selects and one subtraction.
use super::{bindings::Plan, ir::*, Optimization};
use std::collections::BTreeSet;

// Both differences are exact signed integers of magnitude at most 65535.
// With e = 2^-24 the initial relative error is at most (1+2e)(1+e)-1.
// The residual FMA and reciprocal multiply that bound by itself before
// the final rounding. This is below the relative midpoint separation
// 1/(2^26 * 65535) for a nonzero ratio of two such integers.
fn detect(ir: &Shader, plan: &Plan, uses: &[u8], diff: &[bool], seq: &[Inst]) -> Option<Id> {
    let [div, mul, add, low, high, cast] = seq else {
        return None;
    };
    for (i, next) in seq.iter().zip(&seq[1..]) {
        let id = i.result?;
        if ir.ty(id).ok()? != FLOAT
            || uses[id] != 1
            || next.args.first() != Some(&id)
            || plan.fusions.contains_key(&id)
            || plan.memory.omitted_value(id)
            || plan.load_lanes.get(&id) == Some(&0)
            || ir.refined.contains_key(&id)
        {
            return None;
        }
    }
    let id = div.result?;
    let [x, y] = div.args[..] else { return None };
    if !matches!(div.op, Op::Binary { code: 4, flags } if super::refactor::fast(flags))
        || !diff[x]
        || !diff[y]
        || plan.reciprocals.contains(&id)
        || !matches!(mul.op, Op::Binary { code: 2, flags } if super::refactor::fast(flags))
        || !matches!(add.op, Op::Binary { code: 0, flags } if super::refactor::fast(flags))
        || !matches!(low.op, Op::Dx { opcode: 35, .. })
        || !matches!(high.op, Op::Dx { opcode: 36, .. })
        || !matches!(cast.op, Op::Cast(3))
        || ir.ty(cast.result?).ok()? != UINT
    {
        return None;
    }
    let literal = |i: &Inst| {
        let v = *i.args.get(1)?;
        if ir.ty(v).ok()? != FLOAT || ir.refined.contains_key(&v) {
            return None;
        }
        Some(f32::from_bits(ir.uint(v).ok()?))
    };
    let (scale, offset, cap) = (literal(mul)?, literal(add)?, literal(high)?);
    // A zero difference is +0. Dividing by +1 instead of +0 yields
    // the same integer after the clamp for positive and negative
    // numerators. 0/0 produces the numeric lower bound, as does truncating
    // the bias. No intermediate may be observed outside this chain.
    if !(1.0..=65535.0).contains(&scale)
        || !(0.0..1.0).contains(&offset)
        || literal(low)?.to_bits() != 0
        || !(1.0..=65535.0).contains(&cap)
        || f64::from(scale) + f64::from(offset) < f64::from(cap)
    {
        return None;
    }
    Some(id)
}

pub(super) fn derive(ir: &Shader, plan: &Plan, changes: &mut Vec<Optimization>) -> BTreeSet<Id> {
    let mut bins = BTreeSet::new();
    if ir.disable_optimizations || !ir.can_quantize {
        return bins;
    }
    let mut packed = vec![false; ir.values.len()];
    let mut word = packed.clone();
    let mut diff = packed.clone();
    let mut uses = vec![0u8; ir.values.len()];
    for b in &ir.blocks {
        for v in b
            .code
            .iter()
            .flat_map(|i| i.args.iter().copied())
            .chain(b.exit.operand())
        {
            uses[v] = uses[v].saturating_add(1);
        }
        for i in &b.code {
            let Some(id) = i.result else { continue };
            // A conversion to the packed format is bounded for any input.
            // Do not propagate ranges through PHIs, or use the bits selected
            // for a refined edge as a constant in this proof.
            if i.args.iter().any(|v| ir.refined.contains_key(v)) {
                continue;
            }
            match (&i.op, &i.args[..], ir.values[id].ty) {
                (Op::Dx { opcode: 130, .. }, [_], UINT) => packed[id] = true,
                (Op::Cast(5), [x], FLOAT) => word[id] = packed[*x],
                (Op::Select, [_, x, y], FLOAT) => word[id] = word[*x] && word[*y],
                (Op::Binary { code: 1, flags }, [x, y], FLOAT) if super::refactor::fast(*flags) => {
                    diff[id] = word[*x] && word[*y]
                }
                _ => {}
            }
        }
    }
    for b in &ir.blocks {
        for seq in b.code.windows(6) {
            if let Some(id) = detect(ir, plan, &uses, &diff, seq) {
                bins.insert(id);
                changes.push(Optimization::inst(
                    "quantized_divisions",
                    &seq[0],
                    "correct a rounded quotient of bounded integer differences before quantization",
                ));
            }
        }
    }
    bins
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_dxil::{fused, PhiRefinement};

    fn example() -> (Shader, Plan) {
        let mut ir = Shader {
            can_quantize: true,
            blocks: vec![Block::default()],
            ..Default::default()
        };
        for x in [14.93333f32, 0.53333, 0.0, 15.0, 1.25, 2.75] {
            ir.values.push(Value {
                ty: FLOAT,
                data: Data::Bits(x.to_bits().into()),
            });
        }
        ir.values.push(Value {
            ty: Ty::Scalar(Scalar::Bool),
            data: Data::Result,
        });
        let mut emit = |op, ty, args: &[Id]| {
            let result = ir.values.len();
            ir.values.push(Value {
                ty,
                data: Data::Result,
            });
            let code = &mut ir.blocks[0].code;
            code.push(Inst {
                op,
                args: args.to_vec(),
                result: Some(result),
                loc: Location {
                    block: 0,
                    instruction: code.len(),
                },
            });
            result
        };
        let dx = |opcode| Op::Dx { opcode, callee: 0 };
        let bin = |code| Op::Binary { code, flags: 31 };
        let a = emit(dx(130), UINT, &[4]);
        let b = emit(dx(130), UINT, &[5]);
        let u = emit(Op::Cast(5), FLOAT, &[a]);
        let v = emit(Op::Cast(5), FLOAT, &[b]);
        let w = emit(Op::Select, FLOAT, &[6, u, v]);
        let x = emit(bin(1), FLOAT, &[u, v]);
        let y = emit(bin(1), FLOAT, &[w, v]);
        let q = emit(bin(4), FLOAT, &[x, y]);
        let p = emit(bin(2), FLOAT, &[q, 0]);
        let r = emit(bin(0), FLOAT, &[p, 1]);
        let lo = emit(dx(35), FLOAT, &[r, 2]);
        let hi = emit(dx(36), FLOAT, &[lo, 3]);
        emit(Op::Cast(3), UINT, &[hi]);
        assert_eq!(q, 14);
        (ir, Plan::new(&[], None, 0).unwrap())
    }

    fn check(edit: impl FnOnce(&mut Shader, &mut Plan), expect: bool) {
        let (mut ir, mut plan) = example();
        edit(&mut ir, &mut plan);
        let mut report = Vec::new();
        let matches = derive(&ir, &plan, &mut report);
        assert_eq!(
            matches,
            if expect {
                BTreeSet::from([14])
            } else {
                BTreeSet::new()
            }
        );
        assert_eq!(report.len(), usize::from(expect));
    }

    #[test]
    fn rejects_escaping_results_and_conflicting_lowerings() {
        check(|_, _| {}, true);
        for id in 14..=18 {
            check(
                |ir, _| {
                    ir.blocks.push(Block {
                        code: vec![Inst {
                            op: Op::Cast(3),
                            args: vec![id],
                            result: Some(20),
                            loc: Location {
                                block: 1,
                                instruction: 0,
                            },
                        }],
                        ..Default::default()
                    });
                    ir.values.push(Value {
                        ty: UINT,
                        data: Data::Result,
                    });
                },
                false,
            );
            check(
                |_, p| {
                    p.fusions.insert(id, fused::Action::Product);
                },
                false,
            );
            check(
                |_, p| {
                    p.load_lanes.insert(id, 0);
                },
                false,
            );
        }
        check(
            |_, p| {
                p.reciprocals.insert(14);
            },
            false,
        );
        check(|ir, _| ir.disable_optimizations = true, false);
        check(|ir, _| ir.can_quantize = false, false);
        for idx in 5..=9 {
            check(
                |ir, _| {
                    let Op::Binary { flags, .. } = &mut ir.blocks[0].code[idx].op else {
                        panic!()
                    };
                    *flags = 0;
                },
                false,
            );
        }
    }

    #[test]
    fn proves_both_select_arms_and_rejects_refined_inputs() {
        for (i, k) in [
            (4, 1),
            (4, 2),
            (5, 0),
            (5, 1),
            (6, 0),
            (6, 1),
            (7, 0),
            (7, 1),
        ] {
            check(|ir, _| ir.blocks[0].code[i].args[k] = 4, false);
        }
        check(
            |ir, _| {
                let i = &mut ir.blocks[0].code[4];
                i.op = Op::Phi(vec![1, 2]);
                i.args.remove(0);
            },
            false,
        );
        for id in [0, 1, 2, 3, 4, 5, 6, 20] {
            check(
                |ir, _| {
                    ir.values.push(Value {
                        ty: FLOAT,
                        data: Data::Zero,
                    });
                    ir.refined.insert(
                        id,
                        PhiRefinement {
                            entry: String::new(),
                            block: 1,
                            instruction: 0,
                            phi: 21,
                            predecessor: 0,
                            ty: "float",
                            bits: 0,
                            reason: String::new(),
                        },
                    );
                },
                id == 20,
            );
        }
        check(|ir, _| ir.blocks[0].code[2].op = Op::Cast(4), false);
        check(|ir, _| ir.blocks[0].code[12].op = Op::Cast(4), false);
        check(|ir, _| ir.blocks[0].code[7].args[1] = 2, false);
        check(|ir, _| ir.blocks[0].code[6].args = vec![10, 10], true);
    }

    #[test]
    fn zero_denominator_requires_a_saturating_integer_observation() {
        for (id, x) in [
            (0, 14.0f32),
            (0, 65536.),
            (1, -0.01),
            (1, 1.),
            (2, -0.),
            (2, 1.),
            (3, 0.),
            (3, 16.),
            (3, 65536.),
        ] {
            check(
                |ir, _| ir.values[id].data = Data::Bits(x.to_bits().into()),
                false,
            );
        }
        for id in 0..4 {
            for x in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
                check(
                    |ir, _| ir.values[id].data = Data::Bits(x.to_bits().into()),
                    false,
                );
            }
            check(|ir, _| ir.values[id].data = Data::Undef, false);
        }
        check(
            |ir, _| {
                ir.values[0].data = Data::Bits(15f32.to_bits().into());
                ir.values[1].data = Data::Zero;
            },
            true,
        );
        check(|ir, _| ir.blocks[0].code[10].args.reverse(), false);
        check(|ir, _| ir.blocks[0].code.swap(10, 11), false);
    }
}
