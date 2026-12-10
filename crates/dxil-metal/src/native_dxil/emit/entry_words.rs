//! A legacy CBV load returns a four-word row. Keep repeated components of
//! an existing unconditional load instead of dropping and reloading them.
//! Never promote a dynamic row or create a load in a different block.
use super::super::{
    bindings::{Binding, Plan, ResourceKind as Kind},
    invalid,
    ir::{Id, Inst, Op, Scalar, Shader, Ty},
    Optimization, Result,
};
use std::collections::BTreeMap;

#[derive(Default, PartialEq)]
pub(in crate::native_dxil) struct EntryWords {
    // At the leader retain these components. Other sites copy only
    // the components already required at their original location.
    loads: BTreeMap<Id, u32>,
    copies: BTreeMap<Id, Id>,
}

fn site(ir: &Shader, plan: &Plan, i: &Inst) -> Option<(Id, u32, bool)> {
    if !matches!(i.op, Op::Dx { opcode: 59, .. }) {
        return None;
    }
    let id = i.result?;
    if !plan.constant_cbv.contains(&id)
        || plan.memory.omitted_value(id)
        || !matches!(plan.load_lanes.get(&id), Some(1..=15))
    {
        return None;
    }
    let handle = i.args[0];
    let r = &plan.access[plan.handles[&handle]];
    let (Binding::Root { .. }, Kind::ConstantBuffer { bytes }) = (r.binding, r.kind) else {
        return None;
    };
    let row = ir.uint(i.args[1]).ok()?;
    let Ty::CBuffer(scalar @ (Scalar::U32 | Scalar::F32)) = ir.values[id].ty else {
        return None;
    };
    // Leave even a partially present last row to word-level bounds checks.
    (row < bytes / 16).then_some((handle, row, scalar == Scalar::F32))
}

impl EntryWords {
    fn collect(ir: &Shader, plan: &Plan) -> Self {
        let mut out = Self::default();
        if ir.disable_optimizations
            || plan.constant_cbv.is_empty()
            || !plan.inactive_tests.is_empty()
            || plan
                .access
                .iter()
                .any(|r| r.write || r.atomic || r.globally_coherent || r.raster_ordered)
        {
            return out;
        }
        let mut rows = BTreeMap::new();
        for (block, b) in ir.blocks.iter().enumerate() {
            if ir.sample_joins.skip_arm(block) {
                continue;
            }
            for i in &b.code {
                let Some(key) = site(ir, plan, i) else {
                    continue;
                };
                let id = i.result.unwrap();
                if block == 0 {
                    rows.entry(key).or_insert_with(Vec::new);
                }
                if let Some(ids) = rows.get_mut(&key) {
                    ids.push((id, plan.load_lanes[&id]));
                }
            }
        }
        for ids in rows.values() {
            let (&(first, used), rest) = ids.split_first().unwrap();
            // A reused component must occur in at least two different loads.
            let mut keep = 15;
            let repeated = loop {
                // Mixed consumers can require a fourth, cold word. Exclude
                // these loads as a whole and converge before widening.
                let mut found = used;
                let mut shared = 0;
                for &(_, mask) in rest {
                    if mask & !keep == 0 {
                        shared |= found & mask;
                        found |= mask;
                    }
                }
                if keep == (used | shared) {
                    break shared;
                }
                keep = used | shared;
            };
            if keep == used || used & repeated == 0 {
                continue;
            }
            for &(id, mask) in rest {
                if mask & !keep == 0 {
                    out.loads.insert(first, keep);
                    out.copies.insert(id, first);
                }
            }
        }
        out
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let out = Self::collect(ir, plan);
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if i.result.is_some_and(|id| out.copies.contains_key(&id)) {
                changes.push(Optimization::inst(
                    "entry_words",
                    i,
                    "reuse checked components of the same immutable entry CBV row",
                ));
            }
        }
        out
    }

    pub(super) fn verify(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        if (!self.loads.is_empty() || !self.copies.is_empty()) && *self != Self::collect(ir, plan) {
            return Err(invalid("entry CBV words changed after verification"));
        }
        Ok(())
    }

    pub(super) fn source(&self, id: Id) -> Option<Id> {
        self.copies.get(&id).copied()
    }

    pub(super) fn mask(&self, id: Id, used: u32) -> u32 {
        self.loads.get(&id).copied().unwrap_or(used)
    }
}
