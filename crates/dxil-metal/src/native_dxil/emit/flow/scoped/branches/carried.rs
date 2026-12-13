//! A loop can leave from its header with the current accumulators, or
//! from its latch with precisely the values for the next iteration.
//! In that case keep one set of accumulators and snapshot it once on
//! exit. Never speculate a body instruction or load on the early edge.
use super::{cfg, indented, Exit, Result, Schedule};
use crate::native_dxil::{
    bindings::Plan,
    emit::{flow::copy_values, value},
    ir::{Id, Op, Shader, FLOAT, UINT},
    optimize::independent_exits,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Carries {
    pub(super) exits: BTreeMap<usize, usize>,
    latches: BTreeMap<usize, usize>,
}

// Count PHI operands at their incoming edges. Any use in or beyond
// the exit block would observe the extra back-edge copy on the last trip.
// Descriptor indexing and shared extent queries can outlive their IR uses.
fn last_uses(ir: &Shader, plan: &Plan, pos: &[usize]) -> Vec<usize> {
    let mut last = vec![0; ir.values.len()];
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            for (k, &v) in i.args.iter().enumerate() {
                let from = if let Op::Phi(pred) = &i.op {
                    pred[k]
                } else {
                    b
                };
                last[v] = last[v].max(pos[from]);
            }
        }
        if let Some(v) = block.exit.operand() {
            last[v] = last[v].max(pos[b]);
        }
    }
    for r in &plan.access {
        if let Some(v) = r.index_value {
            last[v as Id] = usize::MAX;
        }
    }
    for &v in plan.mip_extents.values() {
        last[v] = usize::MAX;
    }
    last
}

fn matching_phis(
    ir: &Shader,
    head: usize,
    latch: usize,
    exit: usize,
    last: &[usize],
    end: usize,
) -> Option<()> {
    let mut carry = BTreeMap::new();
    for i in &ir.blocks[head].code {
        let Op::Phi(pred) = &i.op else { break };
        let dst = i.result?;
        if !matches!(ir.ty(dst).ok()?, UINT | FLOAT) || last[dst] >= end {
            return None;
        }
        carry.insert(dst, i.args[pred.iter().position(|&b| b == latch)?]);
    }
    let mut count = 0;
    for i in &ir.blocks[exit].code {
        let Op::Phi(pred) = &i.op else { break };
        let early = i.args[pred.iter().position(|&b| b == head)?];
        let late = i.args[pred.iter().position(|&b| b == latch)?];
        if *carry.get(&early)? != late {
            return None;
        }
        count += 1;
    }
    (count != 0).then_some(())
}

impl Carries {
    pub(super) fn derive(
        s: &Schedule<'_>,
        plan: &Plan,
        loops: &cfg::Loops,
        pos: &[usize],
    ) -> Result<Self> {
        let mut result = Self::default();
        let ir = s.ir;
        let pred = cfg::predecessors(&ir.blocks)?;
        let Some(eligible) = independent_exits(ir, loops, &cfg::order(&ir.blocks)?, &pred) else {
            return Ok(result);
        };
        let last = last_uses(ir, plan, pos);
        for (&head, body) in loops {
            let start = pos[head];
            let end = start + body.len();
            let Some(&exit) = s.order.get(end) else {
                continue;
            };
            let latch = s.order[end - 1];
            if head == latch
                || s.loop_end[start] != Some(end)
                || end > s.limit[start]
                || s.direct.headers.contains(&head)
                || pred[exit].len() != 2
                || !pred[exit].contains(&head)
                || !pred[exit].contains(&latch)
                || [head, latch].iter().any(|&b| {
                    ir.null_regions.get(b).is_some()
                        || ir.sample_joins.skip_arm(b)
                        || ir.sample_joins.priorities.contains_key(&b)
                        || s.nested.contains_key(&b)
                })
            {
                continue;
            }
            let Exit::Branch { yes, no, .. } = ir.blocks[head].exit else {
                continue;
            };
            if !((yes == exit && body.contains(&no)) || (no == exit && body.contains(&yes))) {
                continue;
            }
            let Exit::Branch { yes, no, .. } = ir.blocks[latch].exit else {
                continue;
            };
            if (yes, no) != (head, exit) && (yes, no) != (exit, head) {
                continue;
            }

            // The first block is unconditional inside this loop. The latch
            // is last, with no other path to the top or out of the loop.
            // A nested loop (including an attached exit) or a switch arm
            // reaching that last position could intercept its break.
            if body.iter().any(|&b| {
                let i = pos[b];
                let edge = &ir.blocks[b].exit;
                !eligible[b]
                    || matches!(edge, Exit::Return)
                    || (b != head
                        && (s.loop_end[i].is_some_and(|n| n >= end)
                            || pred[b].iter().any(|p| !body.contains(p))))
                    || (s.limit[i] >= end
                        && s.owner[i].is_some_and(|p| {
                            (start..i).contains(&p)
                                && matches!(ir.blocks[s.order[p]].exit, Exit::Switch { .. })
                        }))
                    || edge
                        .targets()
                        .into_iter()
                        .any(|to| (to == head && b != latch) || (!body.contains(&to) && to != exit))
            }) || matching_phis(ir, head, latch, exit, &last, end).is_none()
            {
                continue;
            }
            result.exits.insert(head, exit);
            result.latches.insert(latch, head);
        }
        Ok(result)
    }

    pub(super) fn latch(
        &self,
        out: &mut String,
        ir: &Shader,
        from: usize,
        depth: usize,
    ) -> Result<bool> {
        let Some(&head) = self.latches.get(&from) else {
            return Ok(false);
        };
        let Exit::Branch { cond, yes, .. } = ir.blocks[from].exit else {
            unreachable!()
        };
        let mut copies = String::new();
        copy_values(&mut copies, ir, from, head)?;
        indented(out, &copies, depth);
        // Only uint and float PHIs were assigned. The boolean condition
        // is still the one computed on the original latch.
        let invert = if yes == head { "!" } else { "" };
        indented(
            out,
            &format!("if ({invert}{}) break;", value(ir, cond)?),
            depth,
        );
        Ok(true)
    }

    pub(super) fn finish(
        &self,
        out: &mut String,
        ir: &Shader,
        head: usize,
        depth: usize,
    ) -> Result<()> {
        if let Some(&exit) = self.exits.get(&head) {
            let mut copies = String::new();
            copy_values(&mut copies, ir, head, exit)?;
            indented(out, &copies, depth);
            indented(out, &format!("block_id = {exit}u;"), depth);
        }
        Ok(())
    }
}
