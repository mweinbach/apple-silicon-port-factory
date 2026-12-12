//! Run one structured iteration per active lane, then reconverge the quad.
//! A denied lookup stops its lane before any use of the slot. Other lanes
//! may only finish independent reads. The original masked schedule still
//! determines which diagnostic wins, including a miss in a helper lane.
use super::{cfg, graphics, indented, masked_schedule, single_latch_and_exit, Regions};
use crate::native_dxil::{
    bindings::{Binding, Plan},
    indexed, invalid,
    ir::*,
    math, Optimization, Result,
};
use crate::{DescriptorRangeType, ShaderStage};
use std::collections::{BTreeMap, BTreeSet};

mod latch;

#[derive(Default)]
pub(in crate::native_dxil) struct QuadReadLoops {
    latches: BTreeMap<usize, latch::Latch>,
    prepared: BTreeMap<usize, Id>,
    members: BTreeSet<usize>,
    // Selection result -> (site rank, loop header).
    ranks: BTreeMap<Id, (u32, usize)>,
    iteration_vote: bool,
}

fn independent(ir: &Shader, i: &Inst) -> bool {
    match i.op {
        Op::Binary { code: 3..=6, .. } => i.result.is_some_and(|v| ir.values[v].ty == FLOAT),
        Op::Binary { code: 7..=9, .. } => ir.uint(i.args[1]).is_ok_and(|n| n < 32),
        Op::Binary { .. }
        | Op::Cast(_)
        | Op::Extract(_)
        | Op::Compare { .. }
        | Op::Select
        | Op::Phi(_) => true,
        // Handles, constant buffers, explicit texture reads, dimensions
        // and raw/structured loads. No implicit gradients, discard, waves,
        // synchronization, local memory, writes or unknown opcodes.
        Op::Dx { opcode, .. } => {
            matches!(opcode, 57 | 59 | 62 | 63 | 66 | 72 | 139 | 216 | 217)
                || math::signature(opcode).is_some()
        }
        _ => false,
    }
}

fn step(
    ir: &Shader,
    blocks: &[String],
    joins: &[Option<usize>],
    loops: &cfg::Loops,
    head: usize,
    latch: Option<&(usize, String)>,
) -> Option<String> {
    let pair = loops.get_key_value(&head)?;
    let mut r = Regions::new(ir, blocks, "", joins, [pair])?;
    r.single_step = true;
    r.latch = latch;
    let scope = Some((head, r.loops[&head]));
    let next = r.block(head, scope, 0)?;
    r.region(next, blocks.len(), scope, 0)?;
    (r.emitted == *pair.1).then_some(r.text)
}

impl QuadReadLoops {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
        iteration_vote: bool,
        latch_copies: bool,
    ) -> Self {
        let mut out = Self {
            iteration_vote,
            ..Self::default()
        };
        if ir.disable_optimizations
            || plan.indexed_draw() != Some(ShaderStage::Fragment)
            || !graphics::uses_derivatives(ir)
            || plan.access.iter().any(|r| {
                // A lengthless root SRV proves only its first element on
                // the host. Never run another lane ahead through that read.
                matches!(r.binding, Binding::Root { .. }) && r.class != DescriptorRangeType::Cbv
                    || r.class == DescriptorRangeType::Uav
                    || r.write
                    || r.atomic
                    || r.guarded_raw
                    || r.guarded_heap()
                    || r.counter
                    || r.globally_coherent
                    || r.raster_ordered
            })
        {
            return out;
        }
        let Ok(schedule) = masked_schedule(ir) else {
            return out;
        };
        if schedule.loops.is_empty() {
            return out;
        }
        let Some(last) = schedule
            .order
            .iter()
            .rposition(|&b| ir.blocks[b].code.iter().any(graphics::derivative))
        else {
            return out;
        };
        let uses = latch_copies.then(|| latch::uses(ir, plan));
        let blank = vec![String::new(); ir.blocks.len()];
        let mut pos = 0;
        while pos < last {
            let start = pos;
            let head = schedule.order[start];
            let Some(members) = schedule.loops.get(&head) else {
                pos += 1;
                continue;
            };
            // Never descend into a nested loop. A latch, a loop exit or
            // a denied lookup must always target this iteration's do/while.
            pos += members.len();
            if pos > last
                || !single_latch_and_exit(ir, head, members)
                || members.iter().any(|&b| {
                    let block = &ir.blocks[b];
                    (b != head && schedule.loops.contains_key(&b))
                        || !matches!(block.exit, Exit::Branch { .. } | Exit::Jump(_))
                        || !block.code.iter().all(|i| independent(ir, i))
                })
            {
                continue;
            }
            let sites: Vec<_> = schedule.order[start..pos]
                .iter()
                .flat_map(|&b| &ir.blocks[b].code)
                .filter_map(|i| {
                    let id = i.result?;
                    (plan.load_lanes.get(&id) != Some(&0)
                        && !plan.reused_texture_slots.contains(&id)
                        && indexed::selection(plan, i)?.guarded_texture)
                        .then_some(id)
                })
                .collect();
            if sites.len() < 2
                || sites.len() >= u32::MAX as usize
                || step(ir, &blank, &schedule.joins, &schedule.loops, head, None).is_none()
            {
                continue;
            }
            if iteration_vote {
                // Rank values stop at UINT_MAX - 2. Two sentinels are
                // available because sites.len() is strictly below UINT_MAX.
                changes.push(Optimization {
                    pass: "iteration_vote",
                    block: head,
                    instruction: None,
                    value: None,
                    reason: "arbitrate a fault, continuation or exit with one quad reduction"
                        .into(),
                });
            }
            if let Some(update) = uses
                .as_deref()
                .and_then(|counts| latch::derive(ir, plan, head, members, counts))
            {
                out.latches.insert(head, update);
                changes.push(Optimization {
                    pass: "latch_copies",
                    block: head,
                    instruction: None,
                    value: None,
                    reason: "share the parallel snapshot at a quad loop's only exit and back edge"
                        .into(),
                });
            }
            out.members.extend(members);
            out.ranks.extend(
                sites
                    .iter()
                    .enumerate()
                    .map(|(n, &v)| (v, (n as u32, head))),
            );
            changes.push(Optimization {
                pass: "quad_read_loops",
                block: head,
                instruction: None,
                value: None,
                reason: format!(
                    "preserve {} ordered texture checks with one rejection vote per iteration",
                    sites.len()
                ),
            });
        }
        out
    }

    pub(in crate::native_dxil) fn contains(&self, block: usize) -> bool {
        self.members.contains(&block)
    }

    /// A preflight count bounds how far a lane can run beyond another
    /// lane's failed lookup. Require the independent read proof and a
    /// latch that takes all its parallel copies after the last check.
    pub(in crate::native_dxil) fn prepare(
        &mut self,
        counters: BTreeMap<usize, Id>,
        changes: &mut Vec<Optimization>,
    ) {
        if self.iteration_vote || self.ranks.values().any(|&(n, _)| n > u16::MAX as u32) {
            return;
        }
        for (head, id) in counters {
            if self.latches.contains_key(&head) {
                self.prepared.insert(head, id);
                changes.push(Optimization {
                    pass: "prepared_loops",
                    block: head,
                    instruction: None,
                    value: Some(id),
                    reason:
                        "reconverge at the end of a bounded read loop and vote in iteration order"
                            .into(),
                });
            }
        }
    }

    pub(in crate::native_dxil) fn clear_prepared(&mut self) {
        self.prepared.clear();
    }

    pub(in crate::native_dxil) fn rank(&self, id: Id) -> Option<(u32, Option<Id>)> {
        let &(rank, head) = self.ranks.get(&id)?;
        Some((rank, self.prepared.get(&head).copied()))
    }

    pub(super) fn write(
        &self,
        out: &mut String,
        ir: &Shader,
        blocks: &[String],
        joins: &[Option<usize>],
        loops: &cfg::Loops,
        head: usize,
    ) -> Result<()> {
        let local = self.prepared.contains_key(&head);
        let latch = self.latches.get(&head).map(|l| l.emit(local));
        let body = step(ir, blocks, joins, loops, head, latch.as_ref())
            .ok_or_else(|| invalid("inconsistent quad read loop"))?;
        let g = ir
            .graphics
            .as_ref()
            .ok_or_else(|| invalid("quad read loop outside graphics"))?;
        if local {
            indented(out, "{", 1);
            indented(out, "uint pf_order = ~0u, pf_failed = 0u;", 2);
            indented(out, &format!("while (block_id == {head}u) {{"), 2);
            indented(out, &body, 3);
            indented(out, "}", 2);
        } else {
            if self.iteration_vote {
                indented(out, "while (true) {", 1);
            } else {
                indented(out, &format!("while (quad_any(block_id == {head}u)) {{"), 1);
            }
            indented(out, "uint pf_order = ~0u, pf_failed = 0u;", 2);
            indented(out, &format!("if (block_id == {head}u) {{"), 2);
            indented(out, "do {", 3);
            indented(out, &body, 4);
            indented(out, "} while (false);", 3);
            indented(out, "}", 2);
        }
        // Keep every parked lane at the vote, including helpers. A fault
        // outranks continuation, which outranks exit. Only an actual fault
        // reaches the ballot that breaks ties by lowest lane.
        if self.iteration_vote {
            indented(out, &format!("const uint first = quad_min(min(pf_order, select(~0u, ~1u, block_id == {head}u)));"), 2);
            indented(out, "if (first == ~1u) continue;", 2);
            indented(out, "if (first == ~0u) break;", 2);
            indented(out, "{", 2);
        } else if local {
            // All participating lanes reconverge here. Each successful
            // lane has the sentinel, and every packed fault sorts before
            // it. The same minimum detects a fault and names its rank.
            indented(out, "const uint first = quad_min(pf_order);", 2);
            indented(out, "if (first != ~0u) {", 2);
        } else {
            indented(out, "if (quad_any(pf_order != ~0u)) {", 2);
            indented(out, "uint first = quad_min(pf_order);", 3);
        }
        indented(
            out,
            "ushort bad = ushort(ctz(uint(ushort(quad_ballot(pf_order == first))) & 15u));",
            3,
        );
        indented(
            out,
            "pf_indexed_fault(pf_textures, quad_broadcast(pf_failed, bad));",
            3,
        );
        indented(out, g.rejected_pixel(), 3);
        indented(out, "}", 2);
        indented(out, "}", 1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn packed_faults_vote_by_trip_then_site_then_lane() {
        let states = [
            None,
            Some((0u32, 0u32)),
            Some((0, 65535)),
            Some((1, 0)),
            Some((1, 1)),
            Some((1023, 0)),
            Some((1023, 65535)),
        ];
        for mut index in 0..states.len().pow(4) {
            let lanes: [_; 4] = std::array::from_fn(|_| {
                let state = states[index % states.len()];
                index /= states.len();
                state
            });
            let keys = lanes.map(|s| s.map_or(u32::MAX, |(i, site)| (i << 16) | site));
            // Cover partial quads too. An inactive lane may carry a
            // smaller rank, or tie with an active lane on the same site.
            for mask in 1..16 {
                let active = |lane: usize| mask & (1 << lane) != 0;
                let expected = lanes
                    .iter()
                    .enumerate()
                    .filter(|&(lane, _)| active(lane))
                    .filter_map(|(lane, &fault)| fault.map(|(i, site)| (i, site, lane)))
                    .min();
                let first = (0..4)
                    .filter(|&i| active(i))
                    .map(|i| keys[i])
                    .min()
                    .unwrap();
                let actual = (first != u32::MAX).then(|| {
                    let lane = (0..4).find(|&i| active(i) && keys[i] == first).unwrap();
                    (first >> 16, first & 65535, lane)
                });
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn combined_vote_preserves_continuation_and_first_fault() {
        const DONE: u32 = u32::MAX;
        const AGAIN: u32 = DONE - 1;
        // Parked, continuing, or denied at the first, second or largest
        // allowed rank. A denied lane can still have the header block id.
        let states = [
            (DONE, false),
            (DONE, true),
            (0, false),
            (0, true),
            (1, true),
            (AGAIN - 1, true),
        ];
        for mut index in 0..states.len().pow(4) {
            let lanes: [_; 4] = std::array::from_fn(|_| {
                let pair = states[index % states.len()];
                index /= states.len();
                pair
            });
            let winner = lanes
                .iter()
                .enumerate()
                .filter(|(_, p)| p.0 != DONE)
                .map(|(n, p)| (p.0, n))
                .min();
            let again = lanes.iter().any(|p| p.1);
            let first = lanes
                .iter()
                .map(|&(rank, live)| rank.min(if live { AGAIN } else { DONE }))
                .min()
                .unwrap();
            let ballot = lanes.iter().position(|p| p.0 == first);
            assert_eq!(first == DONE, winner.is_none() && !again);
            assert_eq!(first == AGAIN, winner.is_none() && again);
            assert_eq!((first < AGAIN).then(|| (first, ballot.unwrap())), winner);
        }
    }
}
