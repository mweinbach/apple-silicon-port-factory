//! A true edge can prove the current texture is non-null. Keep the proof
//! tied to a checked mip-zero query and to the selected slot it came from.
use super::{indexed, LoadGroups, Optimization, Plan, Shader};
use crate::native_dxil::{cfg, ir::*};

struct LastIndex {
    query: Id,
    lane: u32,
    operand: usize,
}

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

    // Match signed max(E - 1, 0), retaining the exact SSA producer
    // of the extracted component and the argument to keep.
    fn last_index(&self, cap: Id) -> Option<LastIndex> {
        let limit = self.word(cap)?;
        if !matches!(limit.op, Op::Dx { opcode: 37, .. }) {
            return None;
        }
        let predecessor = self.other(limit, 0)?;
        let sub = self.word(predecessor)?;
        let n = match sub.op {
            Op::Binary { code: 0, .. } => self.other(sub, u32::MAX)?,
            Op::Binary { code: 1, .. } if self.ir.uint(sub.args[1]).ok() == Some(1) => sub.args[0],
            _ => return None,
        };
        let field = self.word(n)?;
        let Op::Extract(lane) = field.op else {
            return None;
        };
        Some(LastIndex {
            query: field.args[0],
            lane,
            operand: usize::from(limit.args[0] != predecessor),
        })
    }

    // Null gives N = 0, so signed max(N - 1, 0) is zero. Subtracting
    // one without the signed clamp would instead produce UINT_MAX.
    fn levels(&self, cap: Id) -> Option<Id> {
        let last = self.last_index(cap)?;
        (last.lane == 3).then_some(last.query)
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

impl Plan {
    /// Only the checked fragment may use these extra coordinate facts.
    /// Its selector requires a live view at this exact base query. The
    /// square-chain check bounds levels by log2(width) + 1 and width by
    /// 32768. For a proved mip of that base, both shifted dimensions
    /// therefore stay in 1..=32768. The level count is in 1..=16.
    pub(in crate::native_dxil) fn prepare_last_indices(
        &mut self,
        ir: &Shader,
        changes: &mut Vec<Optimization>,
    ) -> Vec<Id> {
        let mut added = Vec::new();
        if ir.disable_optimizations || !self.prepared_spans || self.prepared_regions.is_empty() {
            return added;
        }
        let facts = Facts::new(ir);
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            let Some(id) = i.result else { continue };
            let Some(last) = facts.last_index(id) else {
                continue;
            };
            // Z is zero for a 2D view. An uncapped query can also
            // return zero for X and Y even when its base is live.
            if !matches!(last.lane, 0 | 1 | 3) {
                continue;
            }
            let base = if self.capped_mips.contains(&last.query) {
                let Some(&base) = self.mip_extents.get(&last.query) else {
                    continue;
                };
                base
            } else {
                last.query
            };
            if !self.mip_bases.contains(&base) || !self.prepared_regions.contains(&base) {
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(slot) =
                self.coordinate_clamps.entry(id)
            {
                slot.insert(last.operand);
                added.push(id);
                changes.push(Optimization::inst(
                    "prepared_last_indices",
                    i,
                    "the checked mip extent is positive and fits a signed word",
                ));
            }
        }
        added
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
