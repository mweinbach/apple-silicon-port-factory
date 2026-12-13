//! Share the null-address selection across the live words of a static
//! legacy CBV row. Submission still proves the declared buffer range,
//! alignment, lifetime and aliases. This pass never widens a load.
use super::super::{
    bindings::{Binding, Plan, ResourceKind as Kind},
    invalid,
    ir::{Id, Inst, Op, Scalar, Shader, Ty},
    Optimization, Result,
};
use std::{collections::BTreeMap, fmt::Write};

mod compute;

// Cap the fragment zero backing at 256 bytes. Every admitted
// word has the same index in both buffers. That lets Metal reuse the base
// across separate rows of a root without speculating on a null address.
const MAX_ROWS: u32 = 16;

#[derive(Default, PartialEq)]
pub(in crate::native_dxil) struct ConstantRows {
    bases: BTreeMap<Id, u32>,
    compute: bool,
}

fn first_word(row: u32, bytes: u32, mask: u32) -> Option<u32> {
    if row >= MAX_ROWS || row >= bytes / 16 || mask > 15 || mask.count_ones() < 2 {
        return None;
    }
    Some(row * 4)
}

fn site(ir: &Shader, plan: &Plan, i: &Inst) -> Option<(Id, u32)> {
    if !matches!(i.op, Op::Dx { opcode: 59, .. }) {
        return None;
    }
    let id = i.result?;
    if !plan.constant_cbv.contains(&id)
        || plan.memory.omitted_value(id)
        || plan.entry_words.source(id).is_some()
        || !matches!(ir.values[id].ty, Ty::CBuffer(Scalar::U32 | Scalar::F32))
    {
        return None;
    }
    let r = &plan.access[plan.handles[&i.args[0]]];
    let (Binding::Root { .. }, Kind::ConstantBuffer { bytes }) = (r.binding, r.kind) else {
        return None;
    };
    let row = ir.uint(i.args[1]).ok()?;
    let mask = plan.entry_words.mask(id, *plan.load_lanes.get(&id)?);
    first_word(row, bytes, mask).map(|offset| (id, offset))
}

impl ConstantRows {
    fn collect(ir: &Shader, plan: &Plan) -> Self {
        if ir.disable_optimizations
            || plan.constant_cbv.is_empty()
            || !plan.inactive_tests.is_empty()
        {
            return Self::default();
        }
        Self {
            bases: ir
                .blocks
                .iter()
                .flat_map(|b| &b.code)
                .filter_map(|i| site(ir, plan, i))
                .collect(),
            compute: false,
        }
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let out = Self::collect(ir, plan);
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if i.result.is_some_and(|id| out.bases.contains_key(&id)) {
                changes.push(Optimization::inst(
                    "constant_rows",
                    i,
                    "select a shared base for the live words of a bounded root CBV row",
                ));
            }
        }
        out
    }

    pub(super) fn verify(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        if self.compute {
            return self.verify_compute(ir, plan);
        }
        if !self.bases.is_empty() && *self != Self::collect(ir, plan) {
            return Err(invalid("constant CBV rows changed after verification"));
        }
        Ok(())
    }

    pub(super) fn declare(&self, s: &mut String) {
        if let Some(&last) = self.bases.values().max() {
            writeln!(s, "constant uint pf_zero_root[{}] = {{}};", last + 4).unwrap();
        }
    }

    pub(super) fn base(&self, id: Id) -> Option<u32> {
        self.bases.get(&id).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_a_complete_row_and_two_live_words() {
        for row in 0..=MAX_ROWS {
            for size in [row * 16, row * 16 + 12, row * 16 + 15, row * 16 + 16, 65536] {
                for mask in 0u32..32 {
                    let legal = row < MAX_ROWS
                        && row * 16 + 16 <= size
                        && matches!(mask, 3 | 5..=7 | 9..=15);
                    assert_eq!(first_word(row, size, mask), legal.then_some(row * 4));
                }
            }
        }
        assert_eq!(first_word(u32::MAX, 65536, 15), None);
    }
}
