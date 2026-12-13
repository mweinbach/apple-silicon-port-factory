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

    /// Move the fallback copies only across the selected sample. Every test
    /// has already executed. Require actual constants, and exclude even a
    /// hypothetical sample that consumes an old join destination.
    fn literal_miss(&self, ir: &Shader) -> bool {
        let from = self.steps.last().unwrap().0;
        let mut found = false;
        for inst in &ir.blocks[self.to].code {
            let Op::Phi(pred) = &inst.op else { break };
            let Some(index) = pred.iter().position(|&b| b == from) else {
                return false;
            };
            let Some((&input, id)) = inst.args.get(index).zip(inst.result) else {
                return false;
            };
            if ir.bits(input).is_err()
                || ir.refined.contains_key(&input)
                || self
                    .steps
                    .iter()
                    .any(|&(_, b)| ir.blocks[b].code.iter().any(|i| i.args.contains(&id)))
            {
                return false;
            }
            found = true;
        }
        found
    }

    /// The caller emitted the first block, including its comparison.
    /// The pending flag enables a sample only when a mask bit is set.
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
        let mut miss = String::new();
        flow::copy_values(&mut miss, ir, self.steps.last().unwrap().0, to)?;
        if self.literal_miss(ir) {
            // For a hit, setting the last valid bit never changes the first
            // set bit. A miss still gets an in-range slot, but the original
            // pending guard at the join prevents any descriptor access.
            let last = 1u32 << (self.steps.len() - 1);
            writeln!(
                code,
                "pf_slot{to} = {}u + ctz(pf_match{to} | {last}u);",
                self.base
            )
            .unwrap();
            code.push_str(&miss);
        } else {
            writeln!(code, "if (pf_pending{to}) {{").unwrap();
            writeln!(code, "  pf_slot{to} = {}u + ctz(pf_match{to});", self.base).unwrap();
            code.push_str("} else {\n");
            flow::indented(&mut code, &miss, 1);
            code.push_str("}\n");
        }
        flow::indented(out, &code, depth);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_seed_literal_misses_unused_by_any_sample() {
        let p = Priority {
            steps: vec![(0, 1), (2, 3), (4, 5)],
            base: 2,
            to: 6,
        };
        let mut ir = Shader {
            blocks: (0..=6).map(|_| Block::default()).collect(),
            values: [Data::Zero, Data::Result, Data::Undef, Data::Result]
                .into_iter()
                .map(|data| Value { ty: FLOAT, data })
                .collect(),
            ..Shader::default()
        };
        let inst = |block, result, op, args| Inst {
            loc: Location {
                block,
                instruction: 0,
            },
            result,
            op,
            args,
        };
        ir.blocks[6].code.push(inst(
            6,
            Some(3),
            Op::Phi(vec![1, 3, 4, 5]),
            vec![1, 1, 0, 1],
        ));
        assert!(p.literal_miss(&ir));
        for v in [1, 2, 3] {
            ir.blocks[6].code[0].args[2] = v;
            assert!(!p.literal_miss(&ir));
        }
        // A runtime fallback is read only on the actual miss. The
        // selected rank is also guarded when no sentinel is available.
        ir.blocks[6].code[0].args[2] = 1;
        for &(from, yes) in &p.steps {
            let cond = ir.values.len();
            ir.values.push(Value {
                ty: BOOL,
                data: Data::Result,
            });
            ir.blocks[from].exit = Exit::Branch {
                cond,
                yes,
                no: from + 2,
            };
        }
        let mut text = String::new();
        let blocks = vec![String::new(); ir.blocks.len()];
        p.select(&mut text, &ir, &blocks, 0).unwrap();
        let (prefix, branch) = text.split_once("if (pf_pending6) {").unwrap();
        let (hit, miss) = branch.split_once("} else {").unwrap();
        assert!(!prefix.contains("next3"));
        assert!(!hit.contains("next3"));
        assert!(hit.contains("pf_slot6 = 2u + ctz(pf_match6);"));
        assert!(miss.contains("const auto next3 = v1;"));
        assert!(miss.contains("v3 = next3;"));

        ir.blocks[6].code[0].args[2] = 0;
        ir.blocks[5]
            .code
            .push(inst(5, Some(1), Op::Extract(0), vec![3]));
        assert!(!p.literal_miss(&ir));
    }
}
