//! Skip a closed read-only fragment region after a checked *null* selection.
//! The live arm retains the original instructions, edges and simultaneous
//! copies. The other arm must produce the exact same single +0.0f result.
use super::{invalid, Exit, Id, Inst, Kind, Op, Plan, Result, Shader, Ty, FLOAT};
use crate::native_dxil::{cfg, indexed, texture, Optimization};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

mod mip_pair;
mod proof;
use proof::Fact;

#[derive(Default, Debug)]
pub(in crate::native_dxil) struct NullRegions {
    entries: BTreeMap<usize, Region>,
    pairs: BTreeMap<usize, mip_pair::Pair>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Region {
    query: Id,
    pub(super) end: usize,
    result: Id,
}

// Each interval is one or two single-arm conditionals. The join may
// only have the two original incoming transfers and one scalar phi.
fn diamond(ir: &Shader, pred: &[Vec<usize>], head: usize) -> Option<(usize, usize)> {
    let Exit::Branch { yes, no, .. } = ir.blocks[head].exit else {
        return None;
    };
    for (arm, join) in [(yes, no), (no, yes)] {
        if arm != 0
            && join != 0
            && arm != join
            && join != head
            && arm != head
            && pred[arm] == [head]
            && matches!(ir.blocks[arm].exit, Exit::Jump(to) if to == join)
            && pred[join].len() == 2
            && pred[join].contains(&head)
            && pred[join].contains(&arm)
            && !matches!(ir.blocks[arm].code.first()?.op, Op::Phi(_))
            && matches!(ir.blocks[join].code.first()?.op, Op::Phi(_))
            && !matches!(ir.blocks[join].code.get(1).map(|i| &i.op), Some(Op::Phi(_)))
        {
            return Some((arm, join));
        }
    }
    None
}

// A derived mip extent has an extra dependency absent from source SSA.
// Account for that use just like an explicit value operand.
fn operands<'a>(i: &'a Inst, plan: &'a Plan) -> impl Iterator<Item = Id> + 'a {
    i.args
        .iter()
        .copied()
        .chain(i.result.and_then(|id| plan.mip_extents.get(&id).copied()))
}

fn prove(
    ir: &Shader,
    plan: &Plan,
    uses: &[usize],
    members: &[usize],
    start: usize,
    end: usize,
) -> Option<Region> {
    let first = &ir.blocks[members[0]].code[start];
    let query = first.result?;
    let handle = first.args[0];
    let view = indexed::selection(plan, first)?;
    if !view.guarded_texture
        || view.kind != (Kind::Texture2d { component: 9 })
        || view.guarded_heap()
        || view.comparison
        || view.atomic
        || view.write
        || view.globally_coherent
        || view.raster_ordered
        || view.mip_guard.is_some()
        || plan.reused_texture_slots.contains(&query)
        || !plan.mip_bases.contains(&query)
        || ir.uint(first.args[1]).ok()? != 0
    {
        return None;
    }

    let tail = plan.fragment_tail.blocks.contains(&members[0]);
    let mut facts = BTreeMap::new();
    let mut local = BTreeMap::<Id, usize>::new();
    let mut loads = 0;
    for &b in members.iter().chain([&end]) {
        if ir.sample_joins.skip_arm(b)
            || if tail {
                !plan.fragment_tail.blocks.contains(&b)
            } else {
                !plan.quad_read_loops.contains(b)
            }
        {
            return None;
        }
        let block = &ir.blocks[b];
        let code = if b == end {
            &block.code[..1]
        } else if b == members[0] {
            &block.code[start..]
        } else {
            &block.code[..]
        };
        for i in code {
            let id = i.result?;
            if plan.fusions.contains_key(&id) {
                return None;
            }
            match i.op {
                Op::Dx {
                    opcode: op @ (66 | 72),
                    ..
                } => {
                    if i.args[0] != handle
                        || plan.load_lanes.get(&id) == Some(&0)
                        || (id != query && !plan.reused_texture_slots.contains(&id))
                        || (op == 72 && id != query && plan.mip_extents.get(&id) != Some(&query))
                    {
                        return None;
                    }
                    loads += usize::from(op == 66);
                }
                Op::Binary {
                    code: 0..=2 | 10 | 11,
                    ..
                }
                | Op::Compare { .. }
                | Op::Cast(3 | 5)
                | Op::Extract(0..=3)
                | Op::Phi(_)
                | Op::Dx {
                    opcode: 7 | 22..=24 | 35..=40 | 54,
                    ..
                } => {}
                // No side effects, descriptor changes or lane operations.
                _ => return None,
            }
            let fact = proof::value(ir, plan, &facts, i, id);
            facts.insert(id, fact);
            for arg in operands(i, plan) {
                *local.entry(arg).or_default() += 1;
            }
        }
        if b != end {
            if let Some(arg) = block.exit.operand() {
                *local.entry(arg).or_default() += 1;
            }
        }
    }
    let result = ir.blocks[end].code[0].result?;
    if loads < 2
        || facts.remove(&result) != Some(Fact::PositiveZero)
        || facts
            .keys()
            .any(|&id| uses[id] != local.get(&id).copied().unwrap_or(0))
    {
        return None;
    }
    Some(Region { query, end, result })
}

impl NullRegions {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        mip_pairs: bool,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut out = Self::default();
        if ir.disable_optimizations
            || plan.mip_bases.is_empty()
            || plan.indexed_draw() != Some(crate::ShaderStage::Fragment)
        {
            return out;
        }
        let Ok(pred) = cfg::predecessors(&ir.blocks) else {
            return out;
        };
        let mut uses = vec![0; ir.values.len()];
        for block in &ir.blocks {
            for arg in block
                .code
                .iter()
                .flat_map(|i| operands(i, plan))
                .chain(block.exit.operand())
            {
                uses[arg] += 1;
            }
        }
        let mut occupied = BTreeSet::new();
        for (head, block) in ir.blocks.iter().enumerate() {
            let Some(start) = block.code.iter().rposition(|i| {
                matches!(i.op, Op::Dx { opcode: 72, .. })
                    && i.result.is_some_and(|id| plan.mip_bases.contains(&id))
            }) else {
                continue;
            };
            let Some((arm, join)) = diamond(ir, &pred, head) else {
                continue;
            };
            let single = [head, arm];
            let candidate = |members: &[usize], end| {
                if members.iter().any(|b| occupied.contains(b)) {
                    return None;
                }
                prove(ir, plan, &uses, members, start, end)
            };
            // A second edge pair may belong to an unrelated operation.
            // Prefer the largest independently proven closed interval.
            let double = if plan.quad_read_loops.contains(head) {
                diamond(ir, &pred, join).and_then(|(second, last)| {
                    if single.contains(&second) || single.contains(&last) {
                        return None;
                    }
                    candidate(&[head, arm, join, second], last).map(|r| (r, second))
                })
            } else {
                None
            };
            let region = if let Some((region, second)) = double {
                if mip_pairs {
                    if let Some(pair) =
                        mip_pair::Pair::derive(ir, plan, region, head, [arm, join, second])
                    {
                        out.pairs.insert(head, pair);
                        changes.push(Optimization::inst(
                            "mip_pairs",
                            &block.code[start],
                            "read the first required mip and branch only for a second neighborhood",
                        ));
                    }
                }
                occupied.extend([join, second]);
                region
            } else if let Some(region) = candidate(&single, join) {
                region
            } else {
                continue;
            };
            occupied.extend(single);
            out.entries.insert(head, region);
            changes.push(Optimization::inst(
                "null_regions",
                &block.code[start],
                "bypass pure reads with one exact positive-zero result on a checked null view",
            ));
        }
        out
    }

    /// Only the dimension query that opens a closed interval needs a
    /// live record. Identify it by SSA result in the fragment and by
    /// exact access row in the walk. Another handle with the very same
    /// register range must still be allowed to select an explicit null.
    pub(in crate::native_dxil) fn checked_views(
        &self,
        ir: &Shader,
        plan: &Plan,
    ) -> BTreeMap<Id, (usize, usize)> {
        self.entries
            .iter()
            .filter_map(|(&b, r)| {
                // Shared page runs have a different lookup and fault order.
                if plan.page_runs.participates(r.query)
                    || (!plan.fragment_tail.blocks.contains(&b)
                        && plan.quad_read_loops.rank(r.query).is_none())
                {
                    return None;
                }
                let i = ir.blocks[b]
                    .code
                    .iter()
                    .find(|i| i.result == Some(r.query))?;
                let row = *plan.handles.get(i.args.first()?)?;
                plan.access
                    .get(row)?
                    .guarded_texture
                    .then_some((r.query, (b, row)))
            })
            .collect()
    }

    pub(super) fn get(&self, b: usize) -> Option<Region> {
        self.entries.get(&b).copied()
    }

    // This must follow select_iteration / select. Missing, out-of-range
    // and failed page checks leave before the view can be inspected.
    pub(super) fn open(&self, s: &mut String, plan: &Plan, b: usize, i: &Inst) -> Result<()> {
        if self.get(b).is_some_and(|r| Some(r.query) == i.result) {
            let row =
                indexed::selection(plan, i).ok_or_else(|| invalid("missing selected texture"))?;
            let ty = texture::descriptor_type(row, false)?;
            writeln!(
                s,
                "if (!is_null_texture(reinterpret_cast<constant {ty}*>(pf_texture_slot)->tex)) {{"
            )
            .unwrap();
        }
        Ok(())
    }
}

impl Region {
    // The structured iteration resumes directly at the join. A scheduled
    // tail also tracks the destination of lanes that bypass the other arm.
    pub(super) fn finish(self, s: &mut String, depth: usize, tail: bool) {
        use super::flow::indented;
        indented(s, "} else {", depth);
        indented(s, &format!("v{} = 0.0f;", self.result), depth + 1);
        if tail {
            indented(s, &format!("block_id = {}u;", self.end), depth + 1);
        }
        indented(s, "}", depth);
    }
}
