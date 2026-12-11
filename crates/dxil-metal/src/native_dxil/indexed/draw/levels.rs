//! Reuse an explicit level across adjacent components of one read-only
//! texture. Recognize the quotient in the verified integer IR. Do not
//! infer repeating coordinates from a capture or compare floating values.
use super::{Plan, Shader, ShaderStage};
use crate::native_dxil::{
    cfg, emit, indexed,
    ir::{Id, Inst, Op, Scalar, Ty, UINT},
    optimize, Binding, Optimization, ResourceKind,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

mod advance;

#[derive(Default)]
pub(in crate::native_dxil) struct LevelRuns {
    samples: BTreeMap<Id, Guard>,
    advances: BTreeMap<Id, advance::Advance>,
}

struct Guard {
    iteration: Id,
    ordinal: Id,
    mask: u32,
}

struct Loop<'a> {
    ir: &'a Shader,
    plan: &'a Plan,
    defs: &'a [Option<(usize, &'a Inst)>],
    header: usize,
    members: &'a BTreeSet<usize>,
}

impl Loop<'_> {
    fn live_in(&self, id: Id) -> bool {
        self.defs[id].map_or_else(
            || optimize::bits(&self.ir.values, id).is_some(),
            |(block, _)| !self.members.contains(&block),
        )
    }

    // The front end can rematerialize an invariant base inside the
    // header. Bound the walk and admit only pure integer expressions.
    fn fixed(&self, id: Id, depth: usize) -> bool {
        if self.ir.values[id].ty != UINT {
            return false;
        }
        if self.live_in(id) {
            return true;
        }
        if depth == 0 {
            return false;
        }
        let Some((_, i)) = self.defs[id] else {
            return false;
        };
        match i.op {
            Op::Binary {
                code: 0 | 1 | 10..=12,
                ..
            } => i.args.iter().all(|&arg| self.fixed(arg, depth - 1)),
            Op::Binary { code: 7 | 8, .. } => {
                self.fixed(i.args[0], depth - 1) && self.ir.uint(i.args[1]).is_ok_and(|k| k < 32)
            }
            Op::Extract(_) => {
                let Some((_, cb)) = self.defs[i.args[0]] else {
                    return false;
                };
                matches!(cb.op, Op::Dx { opcode: 59, .. })
                    && self.ir.uint(cb.args[1]).is_ok()
                    && self.plan.handles.get(&cb.args[0]).is_some_and(|&row| {
                        matches!(self.plan.access[row].binding, Binding::Constants { .. })
                    })
            }
            _ => false,
        }
    }

    fn increasing(&self, id: Id) -> bool {
        let Some((block, i)) = self.defs[id] else {
            return false;
        };
        let Op::Phi(from) = &i.op else {
            return false;
        };
        if block != self.header || from.len() != 2 || self.ir.values[id].ty != UINT {
            return false;
        }
        let mut carried = 0;
        for (&p, &arg) in from.iter().zip(&i.args) {
            if !self.members.contains(&p) {
                if self.ir.uint(arg).ok() != Some(0) {
                    return false;
                }
                continue;
            }
            carried += 1;
            let Some((_, step)) = self.defs[arg] else {
                return false;
            };
            if !matches!(step.op, Op::Binary { code: 0, .. })
                || step.args[0] != id
                || self.ir.uint(step.args[1]).ok() != Some(1)
            {
                return false;
            }
        }
        carried == 1
    }

    fn guard(&self, mut id: Id) -> Option<Guard> {
        // Accept [base +] ((start - iteration) >> k), plus an optional
        // fixed register offset added by CreateHandleFromBinding.
        for _ in 0..2 {
            let (_, i) = self.defs[id]?;
            if !matches!(i.op, Op::Binary { code: 0, .. }) {
                break;
            }
            id = if self.fixed(i.args[1], 4) {
                i.args[0]
            } else if self.fixed(i.args[0], 4) {
                i.args[1]
            } else {
                return None;
            };
        }
        let (_, shift) = self.defs[id]?;
        if !matches!(shift.op, Op::Binary { code: 8, .. }) {
            return None;
        }
        let k = self.ir.uint(shift.args[1]).ok()?;
        if !(1..=4).contains(&k) {
            return None;
        }
        let ordinal = shift.args[0];
        let (_, seq) = self.defs[ordinal]?;
        let iteration = match seq.op {
            Op::Binary { code: 1, .. } if self.fixed(seq.args[0], 4) => seq.args[1],
            // start + ~i is (start - 1) - i in unsigned arithmetic.
            Op::Binary { code: 0, .. } if self.fixed(seq.args[0], 4) => {
                let (_, inv) = self.defs[seq.args[1]]?;
                if !matches!(inv.op, Op::Binary { code: 12, .. })
                    || self.ir.uint(inv.args[1]).ok() != Some(u32::MAX)
                {
                    return None;
                }
                inv.args[0]
            }
            _ => return None,
        };
        self.increasing(iteration).then_some(Guard {
            iteration,
            ordinal,
            mask: (1 << k) - 1,
        })
    }
}

impl LevelRuns {
    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        inert: bool,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut out = Self::default();
        if ir.disable_optimizations
            || plan.indexed_draw() != Some(ShaderStage::Fragment)
            || plan
                .access
                .iter()
                .any(|r| r.write || r.atomic || r.raster_ordered || r.globally_coherent)
        {
            return out;
        }
        let (Ok(pred), Ok(order), Ok(helpers)) = (
            cfg::predecessors(&ir.blocks),
            cfg::order(&ir.blocks),
            emit::indexed_helpers(ir, plan),
        ) else {
            return out;
        };
        let Some(loops) = cfg::natural_loops(&ir.blocks, &order, &pred) else {
            return out;
        };
        if loops.is_empty() {
            return out;
        }
        let mut defs = vec![None; ir.values.len()];
        let mut uses = vec![0; plan.access.len()];
        for (b, block) in ir.blocks.iter().enumerate() {
            for i in &block.code {
                if let Some(id) = i.result {
                    defs[id] = Some((b, i));
                }
                if indexed::selection(plan, i).is_some() {
                    uses[plan.handles[&i.args[0]]] += 1;
                }
            }
        }
        for (header, members) in &loops {
            let proof = Loop {
                ir,
                plan,
                defs: &defs,
                header: *header,
                members,
            };
            for i in &ir.blocks[*header].code {
                let Some(id) = i.result else {
                    continue;
                };
                if !matches!(i.op, Op::Dx { opcode: 62, .. })
                    || ir.values[id].ty != Ty::Resource(Scalar::F32)
                    || helpers.as_ref().is_some_and(|h| h.contains(&id))
                    || plan.reused_texture_slots.contains(&id)
                    || plan.page_runs.participates(id)
                    || plan.quad_read_loops.rank(id).is_some()
                    || plan.load_lanes.get(&id) == Some(&0)
                {
                    continue;
                }
                let Some(r) = indexed::selection(plan, i) else {
                    continue;
                };
                let sampler = &plan.access[plan.handles[&i.args[1]]];
                // No other operation may consume the skipped update of
                // pf_texture_slot. Require a single use of this access row.
                if uses[plan.handles[&i.args[0]]] != 1
                    || !r.guarded_texture
                    || !matches!(r.kind, ResourceKind::Texture2d { component: 9 })
                    || !matches!(r.binding, Binding::Table { .. })
                    || r.mip_guard.is_some()
                    || r.comparison
                    || !r.heap_lod_samplers.is_empty()
                    || !matches!(
                        sampler.binding,
                        Binding::Table { .. } | Binding::StaticSampler { .. }
                    )
                    || sampler.index_value.is_some()
                    || sampler.comparison
                    || ![2, 3, 9].into_iter().all(|j| proof.live_in(i.args[j]))
                    || !i.args[6..9]
                        .iter()
                        .all(|&v| ir.undef(v) || ir.uint(v).ok() == Some(0))
                {
                    continue;
                }
                let Some(guard) = r.index_value.and_then(|v| proof.guard(v as Id)) else {
                    continue;
                };
                if inert {
                    if let Some((step, advance)) = proof.advance(id, &guard) {
                        out.advances.insert(step, advance);
                        changes.push(Optimization::inst(
                            "inert_channels",
                            i,
                            "advance over identity edges within one checked channel group",
                        ));
                    }
                }
                out.samples.insert(id, guard);
                changes.push(Optimization::inst("repeat_levels",i,"reuse this explicit sample only while all coordinates, sampler and texture are invariant"));
            }
        }
        out
    }

    pub(in crate::native_dxil) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        i: &Inst,
    ) -> super::Result<bool> {
        let Some(id) = i.result else {
            return Ok(false);
        };
        if let Some(advance) = self.advances.get(&id) {
            advance.emit(s, id);
            return Ok(true);
        }
        let Some(&Guard {
            iteration,
            ordinal,
            mask,
        }) = self.samples.get(&id)
        else {
            return Ok(false);
        };
        let row = indexed::selection(plan, i)
            .ok_or_else(|| super::invalid("missing explicit sample selection"))?;
        // A unit decrement borrows from the quotient exactly when the
        // new low bits are all ones, including zero wrapping to UINT_MAX.
        // The header always initializes the vector on this loop's first visit.
        writeln!(
            s,
            "if ((v{iteration} == 0u) | ((v{ordinal} & {mask}u) == {mask}u)) {{ // new sample run"
        )
        .unwrap();
        super::select(s, ir, plan, row, super::Selection::Lane(Some(id)))?;
        emit::instruction(s, ir, plan, i)?;
        s.push_str("}\n");
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_change_of_quotient_starts_a_new_run() {
        for k in 1..=4 {
            let mask = (1u32 << k) - 1;
            for start in (0..=33u32).chain([u32::MAX, u32::MAX - 1, 1 << 31]) {
                for i in (0..=65u32).chain([u32::MAX - 1, u32::MAX]) {
                    let j = start.wrapping_sub(i);
                    let previous = j.wrapping_add(1);
                    assert_eq!(
                        i == 0 || j & mask == mask,
                        i == 0 || j >> k != previous >> k
                    );
                }
            }
        }
    }
}
