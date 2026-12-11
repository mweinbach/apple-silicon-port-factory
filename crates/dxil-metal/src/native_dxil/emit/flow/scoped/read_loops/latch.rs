//! Join the back-edge and exit copies of a checked, single-step quad loop.
//! Both arms use the same computed answers. The lane is either active
//! and overwrites its exit scratch on the next trip, or parks immediately.
//! A denied selector bypasses the latch and votes exactly as before.
use super::{BTreeMap, BTreeSet, Plan};
use crate::native_dxil::{emit::value, ir::*};
use std::fmt::Write;

fn operands<'a>(b: &'a Block, plan: &'a Plan) -> impl Iterator<Item = Id> + 'a {
    b.code
        .iter()
        .flat_map(|i| {
            i.args
                .iter()
                .copied()
                .chain(i.result.and_then(|v| plan.mip_extents.get(&v).copied()))
        })
        .chain(b.exit.operand())
}

pub(super) fn uses(ir: &Shader, plan: &Plan) -> Vec<usize> {
    let mut uses = vec![0usize; ir.values.len()];
    for b in &ir.blocks {
        for arg in operands(b, plan) {
            uses[arg] += 1;
        }
    }
    // A handle can keep a scalar live at its eventual access, after the
    // handle definition has disappeared from the emitted Metal source.
    for r in &plan.access {
        if let Some(id) = r.index_value {
            uses[id as Id] += 1;
        }
    }
    uses
}

fn incoming(ir: &Shader, from: usize, to: usize) -> Option<Vec<(Id, Id)>> {
    let mut pairs = Vec::new();
    for i in &ir.blocks[to].code {
        let Op::Phi(pred) = &i.op else { break };
        let dst = i.result?;
        let src = i.args[pred.iter().position(|&b| b == from)?];
        if !matches!(ir.ty(dst).ok()?, UINT | FLOAT | BOOL)
            || ir.undef(src)
            || ir.refined.contains_key(&src)
        {
            return None;
        }
        pairs.push((dst, src));
    }
    (!pairs.is_empty()).then_some(pairs)
}

pub(super) struct Latch {
    from: usize,
    exit: usize,
    copies: String,
}

impl Latch {
    pub(super) fn emit(&self, local: bool) -> (usize, String) {
        let mut body = self.copies.clone();
        let exit = self.exit;
        if local {
            // The continue now targets the lane's loop. A denial in
            // its body breaks the loop before any of these copies.
            writeln!(body, "if (pf_again) continue;\nblock_id = {exit}u;").unwrap();
        } else {
            writeln!(body, "if (!pf_again) block_id = {exit}u;").unwrap();
        }
        body.push_str("break;\n}\n");
        (self.from, body)
    }
}

// The caller already proved one entry, one latch, a single exit edge
// and no nested cycles. Require the latch to make the exit decision.
pub(super) fn derive(
    ir: &Shader,
    plan: &Plan,
    head: usize,
    members: &BTreeSet<usize>,
    uses: &[usize],
) -> Option<Latch> {
    let mut local = BTreeMap::<Id, usize>::new();
    let mut latch = None;
    for &n in members {
        let b = &ir.blocks[n];
        for arg in operands(b, plan) {
            *local.entry(arg).or_default() += 1;
        }
        if let Exit::Branch { cond, yes, no } = b.exit {
            if (yes == head && !members.contains(&no)) || (no == head && !members.contains(&yes)) {
                let back = yes == head;
                latch = Some((n, cond, back, if back { no } else { yes }));
            }
        }
    }
    let (from, cond, back, exit) = latch?;
    if ir.sample_joins.skip_arm(from) || ir.null_regions.get(from).is_some() {
        return None;
    }
    let carry = incoming(ir, from, head)?;
    let finish = incoming(ir, from, exit)?;
    let mut inputs = BTreeMap::new();
    for &(dst, src) in &carry {
        // Writing the next header on an exiting lane is legal only if
        // the old header cannot be read after the loop.
        if local.get(&dst).copied().unwrap_or(0) != uses[dst] {
            return None;
        }
        inputs.insert(src, dst);
    }
    let mut body = String::from("{ // parallel quad latch\n");
    let negation = if back { "" } else { "!" };
    writeln!(
        body,
        "const bool pf_again = {negation}({});",
        value(ir, cond).ok()?
    )
    .ok()?;
    // Preserve parallel-copy semantics for cycles and for the condition.
    for &(dst, src) in &carry {
        writeln!(body, "const auto next{dst} = {};", value(ir, src).ok()?).ok()?;
    }
    for (dst, src) in finish {
        if local.contains_key(&dst) {
            return None;
        }
        let next = inputs.get(&src)?;
        writeln!(body, "v{dst} = next{next};").ok()?;
    }
    for (dst, _) in carry {
        writeln!(body, "v{dst} = next{dst};").ok()?;
    }
    Some(Latch {
        from,
        exit,
        copies: body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_loop(invert: bool) -> Shader {
        // One latch doubling two independent scalars. Blocks are numbered
        // entry, loop header/latch, exit. The exit takes the updated pair.
        let mut ir = Shader::default();
        for (ty, data) in [
            (UINT, Data::Zero),
            (UINT, Data::Bits(1)),
            (BOOL, Data::Result),
            (UINT, Data::Result),
            (UINT, Data::Result),
            (UINT, Data::Result),
            (UINT, Data::Result),
            (UINT, Data::Result),
            (UINT, Data::Result),
        ] {
            ir.values.push(Value { ty, data });
        }
        let phi = |block, instruction, id, preds, args| Inst {
            loc: Location { block, instruction },
            result: Some(id),
            op: Op::Phi(preds),
            args,
        };
        let binary = |i, result, a| Inst {
            loc: Location {
                block: 1,
                instruction: i,
            },
            result: Some(result),
            op: Op::Binary { code: 0, flags: 0 },
            args: vec![a, a],
        };
        ir.blocks = vec![
            Block {
                code: vec![],
                exit: Exit::Jump(1),
            },
            Block {
                code: vec![
                    phi(1, 0, 3, vec![0, 1], vec![0, 5]),
                    phi(1, 1, 4, vec![1, 0], vec![6, 1]),
                    binary(2, 5, 3),
                    binary(3, 6, 4),
                    Inst {
                        loc: Location {
                            block: 1,
                            instruction: 4,
                        },
                        result: Some(2),
                        op: Op::Compare {
                            predicate: 36,
                            flags: 0,
                        },
                        args: vec![5, 6],
                    },
                ],
                exit: Exit::Branch {
                    cond: 2,
                    yes: if invert { 2 } else { 1 },
                    no: if invert { 1 } else { 2 },
                },
            },
            Block {
                code: vec![
                    phi(2, 0, 7, vec![1], vec![6]),
                    phi(2, 1, 8, vec![1], vec![5]),
                ],
                exit: Exit::Return,
            },
        ];
        ir
    }

    fn joined(ir: &Shader) -> Option<String> {
        let plan = Plan::new(&[], None, 0).unwrap();
        derive(ir, &plan, 1, &BTreeSet::from([1]), &uses(ir, &plan))
            .map(|latch| latch.emit(false).1)
    }

    #[test]
    fn copy_both_arms_from_the_same_snapshot() {
        for reverse in [false, true] {
            let text = joined(&test_loop(reverse)).unwrap();
            assert!(text.contains(if reverse {
                "pf_again = !(v2)"
            } else {
                "pf_again = (v2)"
            }));
            let mut offset = 0;
            for line in [
                "next3 = v5;",
                "next4 = v6;",
                "v7 = next4;",
                "v8 = next3;",
                "v3 = next3;",
                "v4 = next4;",
                "if (!pf_again) block_id = 2u;",
                "break;",
            ] {
                offset += text[offset..].find(line).unwrap() + line.len();
            }
        }
    }

    #[test]
    fn keep_live_outs_unrelated_incomings_and_undef_on_the_original_edges() {
        let mut ir = test_loop(false);
        ir.blocks[2].code.push(Inst {
            loc: Location {
                block: 2,
                instruction: 2,
            },
            result: None,
            op: Op::Dx {
                opcode: 5,
                callee: 0,
            },
            args: vec![3],
        });
        assert!(joined(&ir).is_none());
        let mut ir = test_loop(false);
        ir.blocks[2].code[1].args[0] = 1;
        assert!(joined(&ir).is_none());
        let mut ir = test_loop(false);
        ir.values[0].data = Data::Undef;
        ir.blocks[1].code[0].args[1] = 0;
        ir.blocks[2].code[1].args[0] = 0;
        assert!(joined(&ir).is_none());
    }
}
