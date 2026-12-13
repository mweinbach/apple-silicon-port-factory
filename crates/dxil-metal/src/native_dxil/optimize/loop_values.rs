//! Reuse a closed scalar expression on later visits to a loop block.
//! Do not speculate even the first evaluation. The original texel must
//! already be an ordinary SSA value defined outside every cycle.
use super::{cfg, invalid, repeated_texels, Optimization, Plan, Result};
use crate::native_dxil::{graphics, ir::*, wave};
use std::{collections::BTreeMap, fmt::Write};

#[derive(Debug, PartialEq, Eq)]
struct Run {
    start: usize,
    end: usize,
    texel: Id,
    first: Id,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(in crate::native_dxil) struct LoopValues(BTreeMap<usize, Run>);

fn pure(ir: &Shader, plan: &Plan, i: &Inst, id: Id) -> bool {
    if plan.fusions.contains_key(&id)
        || plan.reciprocals.contains(&id)
        || plan.guarded_floors.omit_mask(id)
        || plan.memory.omitted_value(id)
        || plan.load_lanes.get(&id) == Some(&0)
        || ir.refined.contains_key(&id)
        || !matches!(ir.values[id].data, Data::Result)
    {
        return false;
    }
    let ty = ir.values[id].ty;
    match i.op {
        Op::Extract(0..=3) => ty == FLOAT,
        Op::Cast(4) => ty == UINT,
        Op::Cast(5 | 6) => ty == FLOAT,
        Op::Binary { code: 0..=2, .. } => matches!(ty, FLOAT | UINT),
        Op::Binary { code: 4, .. } => ty == FLOAT,
        Op::Binary { code: 7..=9, .. } => ty == UINT && ir.uint(i.args[1]).is_ok_and(|k| k < 32),
        Op::Binary { code: 10..=12, .. } => ty == UINT,
        _ => false,
    }
}

// A short expression rarely pays for a first-use branch. Bound analysis
// and pressure by taking at most one long run and four live results per
// block. The map of local definitions is independent of value order.
fn candidate(
    ir: &Shader,
    plan: &Plan,
    code: &[Inst],
    start: usize,
    texel: Id,
    uses: &[usize],
) -> Option<Run> {
    let mut remaining = BTreeMap::<Id, usize>::new();
    let mut extracts = 0;
    let mut divisions = 0;
    for i in code[start..].iter().take(65) {
        let Some(id) = i.result else { break };
        if !pure(ir, plan, i, id) {
            break;
        }
        if matches!(i.op, Op::Extract(_)) {
            if i.args != [texel] || remaining.len() != extracts {
                break;
            }
            extracts += 1;
        } else {
            // No undef, foreign PHI, reloaded scalar or different texel.
            if !i.args.iter().any(|v| remaining.contains_key(v))
                || i.args.iter().any(|v| {
                    !remaining.contains_key(v)
                        && (ir.bits(*v).is_err() || ir.refined.contains_key(v))
                })
            {
                break;
            }
            for v in &i.args {
                if let Some(n) = remaining.get_mut(v) {
                    *n = n.checked_sub(1)?;
                }
            }
            divisions += usize::from(matches!(i.op, Op::Binary { code: 4, .. }));
        }
        remaining.insert(id, uses[id]);
    }
    let escapes = remaining.values().filter(|&&n| n > 0).count();
    if extracts < 2
        || divisions < 2
        || !(16..=64).contains(&remaining.len())
        || !(1..=4).contains(&escapes)
    {
        return None;
    }
    Some(Run {
        start,
        end: start + remaining.len() - 1,
        texel,
        first: code[start].result?,
    })
}

impl LoopValues {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut out = Self::default();
        if !wave::is_compute(ir)
            || ir.disable_optimizations
            || plan.memory.masked_sync.is_some()
            || !plan.inactive_tests.is_empty()
            || plan.access.iter().any(|r| r.guarded_index())
        {
            return out;
        }
        let (Ok(order), Ok(pred)) = (cfg::order(&ir.blocks), cfg::predecessors(&ir.blocks)) else {
            return out;
        };
        let Some(loops) = cfg::natural_loops(&ir.blocks, &order, &pred) else {
            return out;
        };
        if loops.is_empty() {
            return out;
        }
        let mut cyclic = vec![false; ir.blocks.len()];
        let mut sensitive = vec![false; ir.blocks.len()];
        for members in loops.values() {
            let collective = members.iter().any(|&b| {
                let block = &ir.blocks[b];
                wave::call_site(block).is_some()
                    || block.code.iter().any(|i| {
                        graphics::derivative(i)
                            || matches!(
                                i.op,
                                Op::Dx {
                                    opcode: 80 | 244..=246,
                                    ..
                                }
                            )
                    })
            });
            for &b in members {
                cyclic[b] = true;
                sensitive[b] |= collective;
            }
        }
        let dom = cfg::dominators(&order, &pred);
        let mut sources = BTreeMap::new();
        let mut uses = vec![0usize; ir.values.len()];
        for &b in &order {
            let block = &ir.blocks[b];
            for i in &block.code {
                for &arg in &i.args {
                    uses[arg] += 1;
                }
                if !cyclic[b] && repeated_texels::texel(ir, plan, i).is_some() {
                    if let Some(id) = i.result {
                        if ir.values[id].ty == Ty::Resource(Scalar::F32)
                            && !ir.refined.contains_key(&id)
                        {
                            sources.insert(id, b);
                        }
                    }
                }
            }
            if let Some(id) = block.exit.operand() {
                uses[id] += 1;
            }
        }
        for b in order {
            if !cyclic[b] || sensitive[b] {
                continue;
            }
            let code = &ir.blocks[b].code;
            for (start, i) in code.iter().enumerate() {
                let (Op::Extract(_), [src]) = (&i.op, i.args.as_slice()) else {
                    continue;
                };
                let Some(&origin) = sources.get(src) else {
                    continue;
                };
                if !cfg::dominates(&dom, origin, b) {
                    continue;
                }
                let Some(run) = candidate(ir, plan, code, start, *src, &uses) else {
                    continue;
                };
                changes.push(Optimization::inst(
                    "loop_values",
                    i,
                    format!(
                        "compute {} scalar instructions on first use of pre-loop texel %{}",
                        run.end - start + 1,
                        run.texel
                    ),
                ));
                out.0.insert(b, run);
                break;
            }
        }
        out
    }

    pub(in crate::native_dxil) fn declare(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        masked: bool,
    ) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        if masked || *self != Self::derive(ir, plan, &mut Vec::new()) {
            return Err(invalid("lost invariant loop value proof"));
        }
        for run in self.0.values() {
            writeln!(s, "  bool pf_ready{} = false;", run.first).unwrap();
        }
        Ok(())
    }

    // Scalar variables are already declared once per invocation outside
    // the control schedule. Their only assignments remain inside this
    // block. The ready flag is set after the final assignment, per lane.
    pub(in crate::native_dxil) fn open(
        &self,
        s: &mut String,
        block: usize,
        index: usize,
    ) -> Option<Id> {
        let run = self.0.get(&block)?;
        if !(run.start..=run.end).contains(&index) {
            return None;
        }
        if index == run.start {
            writeln!(s, "if (!pf_ready{}) {{", run.first).unwrap();
        }
        s.push_str("  ");
        (index == run.end).then_some(run.first)
    }
}
