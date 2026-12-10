//! Keep last iteration's join values out of a nested loop's fault exits.
//! Seed a join only with the guest literals from its zero-trip edge.
//! A nonempty execution still performs the original parallel edge copies.
use super::{cfg, single_latch_and_exit, MaskedSchedule, Shader};
use crate::native_dxil::ir::{Exit, Id, Op};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::native_dxil::emit::flow) fn literal_pairs(
    ir: &Shader,
    branch: usize,
    join: usize,
) -> Option<Vec<(Id, Id)>> {
    let mut pairs = Vec::new();
    for inst in &ir.blocks[join].code {
        let Op::Phi(pred) = &inst.op else { break };
        let i = pred.iter().position(|&p| p == branch)?;
        if pred.len() != 2
            || inst.args.len() != 2
            || ir.bits(inst.args[i]).is_err()
            || inst
                .args
                .iter()
                .any(|&v| ir.undef(v) || ir.refined.contains_key(&v))
        {
            return None;
        }
        pairs.push((inst.result?, inst.args[i]));
    }
    (!pairs.is_empty()).then_some(pairs)
}

impl MaskedSchedule {
    pub(in crate::native_dxil::emit) fn loop_defaults(
        &self,
        ir: &Shader,
        tail: &BTreeSet<usize>,
    ) -> BTreeMap<usize, usize> {
        let mut defaults = BTreeMap::new();
        let (Ok(order), Ok(pred)) = (cfg::order(&ir.blocks), cfg::predecessors(&ir.blocks)) else {
            return defaults;
        };
        let dom = cfg::dominators(&order, &pred);
        let mut nested = vec![false; ir.blocks.len()];
        for &b in self.loops.values().flatten() {
            nested[b] = true;
        }
        for &b in tail {
            let Exit::Branch { yes, no, .. } = ir.blocks[b].exit else {
                continue;
            };
            let Some(join) = self.joins[b] else { continue };
            // This is the whole if/loop region. The bypass must dominate
            // the join and the join must postdominate the bypass. In SSA,
            // the old destination cannot have a use on either incoming path.
            if !nested[b]
                || yes == no
                || b == join
                || !tail.contains(&join)
                || (join != yes && join != no)
                || pred[join].len() != 2
                || self.loops.contains_key(&join)
                || !cfg::dominates(&dom, b, join)
            {
                continue;
            }
            let arm = if join == yes { no } else { yes };
            let header = match ir.blocks[arm].exit {
                Exit::Jump(h) if pred[arm] == [b] && !self.loops.contains_key(&arm) => h,
                _ => arm,
            };
            let Some(body) = self.loops.get(&header) else {
                continue;
            };
            if body.contains(&b)
                || body.contains(&join)
                || !tail.contains(&arm)
                || !body.is_subset(tail)
                || !cfg::dominates(&dom, b, header)
                || !single_latch_and_exit(ir, header, body)
                || literal_pairs(ir, b, join).is_none()
            {
                continue;
            }
            defaults.insert(b, join);
        }
        defaults
    }
}
