//! A true edge can prove the current texture is non-null. Keep the proof
//! tied to a checked mip-zero query and to the selected slot it came from.
use super::{indexed, LoadGroups, Optimization, Plan, Shader};
use crate::native_dxil::{cfg, ir::*};

struct Facts<'a> {
    ir: &'a Shader,
    defs: Vec<Option<&'a Inst>>,
}

impl<'a> Facts<'a> {
    fn new(ir: &'a Shader) -> Self {
        let mut facts = Facts {
            ir,
            defs: vec![None; ir.values.len()],
        };
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if let Some(id) = i.result {
                facts.defs[id] = Some(i);
            }
        }
        facts
    }

    fn word(&self, id: Id) -> Option<&Inst> {
        if self.ir.values[id].ty == UINT {
            self.defs[id]
        } else {
            None
        }
    }

    fn other(&self, i: &Inst, constant: u32) -> Option<Id> {
        let [a, b] = i.args[..] else { return None };
        if self.ir.uint(b).ok() == Some(constant) {
            Some(a)
        } else {
            (self.ir.uint(a).ok() == Some(constant)).then_some(b)
        }
    }

    // Null gives N = 0, so signed max(N - 1, 0) is zero. Subtracting
    // one without the signed clamp would instead produce UINT_MAX.
    fn levels(&self, cap: Id) -> Option<Id> {
        let limit = self.word(cap)?;
        if !matches!(limit.op, Op::Dx { opcode: 37, .. }) {
            return None;
        }
        let sub = self.word(self.other(limit, 0)?)?;
        let n = match sub.op {
            Op::Binary { code: 0, .. } => self.other(sub, u32::MAX)?,
            Op::Binary { code: 1, .. } if self.ir.uint(sub.args[1]).ok() == Some(1) => sub.args[0],
            _ => return None,
        };
        let count = self.word(n)?;
        if !matches!(count.op, Op::Extract(3)) {
            return None;
        }
        Some(count.args[0])
    }

    // If umin(x, cap) and umin(y, cap) differ, their common unsigned
    // upper bound cannot be zero. No assumption about x or y is needed.
    fn distinct(&self, id: Id) -> Option<Id> {
        let test = self.defs[id]?;
        if !matches!(
            test.op,
            Op::Compare {
                predicate: 33,
                flags: 0
            }
        ) {
            return None;
        }
        let left = self.word(test.args[0])?;
        let right = self.word(test.args[1])?;
        if ![left, right]
            .iter()
            .all(|i| matches!(i.op, Op::Dx { opcode: 40, .. }))
        {
            return None;
        }
        left.args.iter().find_map(|&arg| {
            if right.args.contains(&arg) {
                self.levels(arg)
            } else {
                None
            }
        })
    }

    fn taken(&self, from: usize, dest: usize) -> Option<Id> {
        let Exit::Branch { cond, yes, no } = self.ir.blocks[from].exit else {
            return None;
        };
        if yes != dest || no == dest || from == dest || dest == 0 {
            return None;
        }
        let test = self.defs[cond]?;
        if matches!(test.op, Op::Binary { code: 10, .. }) && self.ir.values[cond].ty == BOOL {
            test.args.iter().find_map(|&arg| self.distinct(arg))
        } else {
            self.distinct(cond)
        }
    }
}

/// A null view yields zero levels and zero base dimensions. For a live
/// view, unsigned min with max(int(levels) - 1, 0) picks an existing
/// level. Require the same SSA query that supplied the checked extent.
pub(in crate::native_dxil) fn capped_mips(
    ir: &Shader,
    plan: &mut Plan,
    changes: &mut Vec<Optimization>,
) {
    if ir.disable_optimizations || plan.mip_extents.is_empty() {
        return;
    }
    let facts = Facts::new(ir);
    for (&id, &base) in &plan.mip_extents {
        let Some(query) = facts.defs[id] else {
            continue;
        };
        let Some(mip) = facts.word(query.args[1]) else {
            continue;
        };
        if matches!(mip.op, Op::Dx { opcode: 40, .. })
            && mip.args.iter().any(|&arg| facts.levels(arg) == Some(base))
        {
            plan.capped_mips.insert(id);
            changes.push(Optimization::inst(
                "capped_mips",
                query,
                "the requested mip is capped by the same checked view",
            ));
        }
    }
}

impl LoadGroups {
    pub(super) fn prove_nonnull(
        &mut self,
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) {
        if self.at.is_empty() || plan.mip_extents.is_empty() {
            return;
        }
        let Ok(pred) = cfg::predecessors(&ir.blocks) else {
            return;
        };
        let facts = Facts::new(ir);
        for (b, block) in ir.blocks.iter().enumerate() {
            let [from] = pred[b][..] else { continue };
            let Some(base) = facts.taken(from, b) else {
                continue;
            };
            // mip_extents already proves mip zero dominates the later
            // GetDimensions on the same selected slot on every path.
            // Require that later query in this arm. Stop at any rebind.
            let mut selected = None;
            for i in &block.code {
                if !indexed::selection(plan, i).is_some_and(|r| r.guarded_texture) {
                    continue;
                }
                let Some(id) = i.result else { break };
                if !plan.reused_texture_slots.contains(&id) {
                    break;
                }
                let view = plan.handles[&i.args[0]];
                if plan.mip_extents.get(&id) == Some(&base) {
                    selected = Some(view);
                }
                if selected == Some(view) && self.at.get(&id).is_some_and(|group| !group.is_empty())
                {
                    self.nonnull.insert(id);
                    changes.push(Optimization {
                        pass: "distinct_mips",
                        block: b,
                        instruction: Some(i.loc.instruction),
                        value: Some(id),
                        reason: "distinct clamped levels prove the checked texture is non-null"
                            .into(),
                    });
                }
            }
        }
    }
}
