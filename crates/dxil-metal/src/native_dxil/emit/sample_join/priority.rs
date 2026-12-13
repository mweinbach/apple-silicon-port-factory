//! Replace an ordered chain of comparisons with a lane-local priority mask.
//! Work exclusively on the arms already proved safe by SampleJoins. No new
//! resource is made reachable and the existing join still owns the sample.
use super::{flow, SampleJoins};
use crate::native_dxil::{cfg, ir::*, Optimization, Result};
use std::{collections::BTreeSet, fmt::Write};

#[derive(Debug)]
pub(in crate::native_dxil::emit) struct Priority {
    // Source decision order, independent of block numbering and table order.
    steps: Vec<(usize, usize)>,
    base: u32,
    pub(in crate::native_dxil::emit) to: usize,
}

impl SampleJoins {
    pub(super) fn prioritize(
        &mut self,
        ir: &Shader,
        uses: &[usize],
        changes: &mut Vec<Optimization>,
    ) {
        if self.representative.is_empty() {
            return;
        }
        let Ok(pred) = cfg::predecessors(&ir.blocks) else {
            return;
        };
        for &to in self.representative.keys() {
            let Some(p) = self.chain(ir, uses, &pred, to) else {
                continue;
            };
            let head = p.steps[0].0;
            let cmp = ir.blocks[head].code.last().unwrap();
            changes.push(Optimization {
                pass: "sample_priority",
                block: cmp.loc.block,
                instruction: Some(cmp.loc.instruction),
                value: cmp.result,
                reason: format!("plan first-match selection of {} SampleLevel arms at {to} for contiguous schedules",p.steps.len()),
            });
            self.priorities.insert(head, p);
        }
    }

    fn chain(
        &self,
        ir: &Shader,
        uses: &[usize],
        pred: &[Vec<usize>],
        to: usize,
    ) -> Option<Priority> {
        // Exactly one ordinary edge, the final miss. Walk from it towards
        // the head, proving single entry for every arm and interior test.
        let count = pred[to].len().checked_sub(1)?;
        if !(3..=16).contains(&count) {
            return None;
        }
        let mut ordinary = pred[to].iter().filter(|b| !self.skip_arm(**b));
        let mut test = *ordinary.next()?;
        if ordinary.next().is_some() {
            return None;
        }
        let mut next = to;
        let mut seen = BTreeSet::from([to]);
        let mut steps = Vec::with_capacity(count);
        let mut tail_inputs = BTreeSet::<Id>::new();
        for i in 0..count {
            let b = &ir.blocks[test];
            let Exit::Branch { cond, yes, no } = b.exit else {
                return None;
            };
            if no != next
                || !seen.insert(test)
                || !seen.insert(yes)
                || pred[yes] != [test]
                || !matches!(ir.blocks[yes].exit,Exit::Jump(t) if t==to)
                || !self.skip_arm(yes)
            {
                return None;
            }
            let cmp = b.code.last()?;
            if uses[cond] != 1
                || cmp.result != Some(cond)
                || !matches!(cmp.op, Op::Compare { predicate: 1, .. })
            {
                return None;
            }
            steps.push((test, yes));
            if i + 1 == count {
                // Do not speculate a read on a path where a PHI may be
                // undefined. Both inputs to each lifted comparison must
                // already be read by the first comparison or an unconditional
                // min/max in the same block. Keep all original predicates.
                for inst in &b.code {
                    if inst.result == Some(cond)
                        || matches!(
                            inst.op,
                            Op::Dx {
                                opcode: 35 | 36,
                                ..
                            }
                        )
                    {
                        for id in &inst.args {
                            tail_inputs.remove(id);
                        }
                    }
                }
                if !tail_inputs.is_empty() {
                    return None;
                }
            } else {
                // No PHIs, handle operations, barriers or other instructions
                // on the miss path. In particular no conditional loads.
                if b.code.len() != 1 || pred[test].len() != 1 {
                    return None;
                }
                tail_inputs.extend(cmp.args.iter().copied());
                next = test;
                test = pred[test][0];
            }
        }
        steps.reverse();
        let base = self.arms[&steps[0].1];
        for (rank, &(_, arm)) in steps.iter().enumerate() {
            if base.checked_add(rank as u32)? != self.arms[&arm] {
                return None;
            }
        }
        Some(Priority { steps, base, to })
    }
}

impl Priority {
    pub(in crate::native_dxil::emit) fn members(&self) -> impl Iterator<Item = usize> + '_ {
        self.steps.iter().flat_map(|&(a, b)| [a, b])
    }

    pub(in crate::native_dxil::emit) fn span(&self, order: &[usize]) -> Option<usize> {
        let n = 2 * self.steps.len();
        if order.get(n) != Some(&self.to) || !self.members().all(|b| order[..n].contains(&b)) {
            return None;
        }
        Some(n)
    }

    /// The caller emitted the first block, including its comparison.
    /// The mask chooses a descriptor only when at least one bit is set.
    /// Its zero path copies the exact original fallback PHIs in parallel.
    pub(in crate::native_dxil::emit) fn select(
        &self,
        out: &mut String,
        ir: &Shader,
        blocks: &[String],
        depth: usize,
    ) -> Result<()> {
        let to = self.to;
        let mut code = String::new();
        let mut terms = Vec::with_capacity(self.steps.len());
        for (bit, &(test, _)) in self.steps.iter().enumerate() {
            if bit != 0 {
                code.push_str(&blocks[test]);
            }
            let cond = ir.blocks[test].exit.operand().unwrap();
            terms.push(format!("(uint(v{cond}) << {bit}u)"));
        }
        writeln!(code, "const uint pf_match{to} = {};", terms.join(" | ")).unwrap();
        writeln!(code, "pf_pending{to} = pf_match{to} != 0u;").unwrap();
        writeln!(code, "if (pf_pending{to}) {{").unwrap();
        writeln!(code, "  pf_slot{to} = {}u + ctz(pf_match{to});", self.base).unwrap();
        code.push_str("} else {\n");
        let mut miss = String::new();
        flow::copy_values(&mut miss, ir, self.steps.last().unwrap().0, to)?;
        flow::indented(&mut code, &miss, 1);
        code.push_str("}\n");
        flow::indented(out, &code, depth);
        Ok(())
    }
}
