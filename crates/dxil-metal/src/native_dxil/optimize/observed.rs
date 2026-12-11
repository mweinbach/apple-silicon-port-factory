//! Two local ways to avoid ordered selects in verified binary32 code.
//!
//! A numeric min/max can choose a different sign for a tied zero, or a
//! different NaN when both operands are NaN. Follow every use until those
//! differences cease to be observable. Never infer a property of a resource
//! from the values seen on a particular draw.
use super::*;

#[derive(Clone, Copy, Default)]
struct Uses {
    sensitive: bool,
    root: bool,
    other: bool,
}

// Operations which preserve equivalence modulo zero sign and NaN bits.
// A divisor, for instance, is not eligible: 1 / -0 and 1 / +0 differ.
// The operands of a phi are deliberately opaque, including back edges.
fn propagates(i: &Inst) -> bool {
    matches!(
        i.op,
        Op::Binary { code: 0..=2, .. }
            | Op::Dx {
                opcode: 24 | 35 | 36,
                ..
            }
    )
}

fn observes_number(ir: &Shader, i: &Inst, plan: &Plan) -> bool {
    match i.op {
        Op::Compare {
            predicate: 0..=15, ..
        } => true,
        // Ordered saturation maps both zeros and every NaN to +0.
        Op::Dx { opcode: 7, .. } => plan.ordered_saturate && plan.native_saturates.is_none(),
        // A finite positive floor or a finite negative ceiling also
        // removes the distinction before the result reaches any user.
        Op::Dx {
            opcode: op @ (35 | 36),
            ..
        } => i
            .args
            .iter()
            .any(|&v| bits(&ir.values, v).is_some_and(|word| identities::normal_bound(op, word))),
        _ => false,
    }
}

pub(super) fn derive(
    ir: &Shader,
    plan: &mut Plan,
    passes: Passes,
    changes: &mut Vec<Optimization>,
) -> Result<()> {
    let order = cfg::order(&ir.blocks)?;
    let mut uses = vec![Uses::default(); ir.values.len()];
    // Classify *all* escaping edges before walking backwards. Block numbers
    // need not follow dominance order. An unknown user is an escape.
    for block in &ir.blocks {
        for i in &block.code {
            let sink = observes_number(ir, i, plan);
            let root = matches!(i.op, Op::Dx { opcode: 24, .. });
            let transparent = i.result.is_some_and(|id| ir.values[id].ty == FLOAT) && propagates(i);
            for &v in &i.args {
                uses[v].sensitive |= !sink && !transparent;
                uses[v].root |= root;
                uses[v].other |= !root;
            }
        }
        if let Some(id) = block.exit.operand() {
            uses[id].sensitive = true;
            uses[id].other = true;
        }
    }
    // Every transparent edge is an ordinary SSA use dominated by its
    // definition. No iteration, recursive walks or per-use lists needed.
    for &b in order.iter().rev() {
        for i in ir.blocks[b].code.iter().rev() {
            let Some(id) = i.result else { continue };
            if uses[id].sensitive && propagates(i) && !observes_number(ir, i, plan) {
                for &v in &i.args {
                    uses[v].sensitive = true;
                }
            }
        }
    }
    // Only feed numeric extrema values already rounded by float arithmetic
    // in this shader. Never feed a raw loaded subnormal to the replacement.
    let mut rounded = vec![false; ir.values.len()];
    let mut positive = vec![
        None;
        if passes.positive_roots {
            ir.values.len()
        } else {
            0
        }
    ];
    for b in order {
        for i in &ir.blocks[b].code {
            let Some(id) = i.result else { continue };
            if passes.positive_roots {
                if let (Op::Compare { predicate: 2, .. }, &[x, z]) = (&i.op, i.args.as_slice()) {
                    if rounded[x] && bits(&ir.values, z) == Some(0) {
                        positive[id] = Some(x);
                    }
                }
            }
            if ir.values[id].ty != FLOAT {
                continue;
            }
            match (&i.op, i.args.as_slice()) {
                (
                    Op::Binary { code: 0..=2, .. }
                    | Op::Dx {
                        opcode: 24 | 54..=56,
                        ..
                    },
                    _,
                ) => {
                    rounded[id] = true;
                }
                (
                    Op::Dx {
                        opcode: 35 | 36, ..
                    },
                    &[a, b],
                ) if rounded[a] && rounded[b] => {
                    rounded[id] = true;
                    if passes.observed_extrema
                        && !uses[id].sensitive
                        && plan.numeric_extrema.insert(id)
                    {
                        changes.push(Optimization::inst(
                            "observed_extrema",
                            i,
                            "every use discards the zero sign and NaN payload",
                        ));
                    }
                }
                (Op::Select, &[cond, value, fallback])
                    if passes.positive_roots
                        && uses[id].root
                        && !uses[id].other
                        && positive[cond] == Some(value)
                        && bits(&ir.values, fallback) == Some(0) =>
                {
                    plan.positive_roots.insert(id);
                    changes.push(Optimization::inst(
                        "positive_roots",
                        i,
                        "floor a rounded positive-only root argument at positive zero",
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(())
}
