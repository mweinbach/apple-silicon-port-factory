//! Keep the exact lane set and instruction position of legacy compute
//! CBV reads. A null address selects the shared, constant-space zero
//! array before any index is applied. No thread or wave is predicated.
use super::*;
use crate::native_dxil::{bindings::ResourceAccess, optimize::constant_root};

// Cap the single zero backing per compute kernel at 2 KiB. A static
// reference outside this window keeps the original device bounds checks.
const COMPUTE_ROWS: u32 = 128;

fn compute_base(row: u32, bytes: u32, mask: u32) -> Option<u32> {
    if row >= COMPUTE_ROWS || !(1..=15).contains(&mask) {
        return None;
    }
    // A partial final row is legal only if each live word fits. The cap
    // is applied before multiplying, even for a DXIL row of UINT_MAX.
    let first = row * 4;
    let end = first + (u32::BITS - mask.leading_zeros());
    (end <= bytes / 4).then_some(first)
}

fn checked(ir: &Shader, plan: &Plan, i: &Inst, r: &ResourceAccess) -> Option<(Id, u32)> {
    let Kind::ConstantBuffer { bytes } = r.kind else {
        return None;
    };
    let id = i.result?;
    if !constant_root(plan, r)
        || !r.read
        || r.count != Some(1)
        || r.index_value.is_some()
        || r.root_index.is_some()
        || r.counter
        || r.guarded_raw
        || r.inactive.is_some()
        || !matches!(ir.values[id].ty, Ty::CBuffer(Scalar::U32 | Scalar::F32))
        || plan.memory.omitted_value(id)
        || plan.entry_words.source(id).is_some()
        || plan.prepared_reads.contains(&id)
    {
        return None;
    }
    let row = ir.uint(i.args[1]).ok()?;
    let mask = *plan.load_lanes.get(&id)?;
    compute_base(row, bytes, mask).map(|base| (id, base))
}

fn compute_bases(ir: &Shader, plan: &Plan) -> BTreeMap<Id, u32> {
    if ir.disable_optimizations || !plan.inactive_tests.is_empty() {
        return BTreeMap::new();
    }
    // Keep an entire root on the old path if any of its uses needs
    // dynamic addressing or a per-word guard. Never change its ABI.
    let mut roots = BTreeMap::new();
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if !matches!(i.op, Op::Dx { opcode: 59, .. })
            || i.result
                .is_some_and(|id| plan.load_lanes.get(&id) == Some(&0))
        {
            continue;
        }
        let r = &plan.access[plan.handles[&i.args[0]]];
        let Binding::Root { offset } = r.binding else {
            continue;
        };
        let group = roots.entry(offset).or_insert_with(|| Some(Vec::new()));
        if let Some(pair) = checked(ir, plan, i, r) {
            if let Some(sites) = group {
                sites.push(pair);
            }
        } else {
            *group = None;
        }
    }
    roots.into_values().flatten().flatten().collect()
}

impl ConstantRows {
    pub(in crate::native_dxil) fn plan_compute(
        ir: &Shader,
        plan: &mut Plan,
        changes: &mut Vec<Optimization>,
    ) {
        if !plan.constant_cbv.is_empty() {
            return;
        }
        let bases = compute_bases(ir, plan);
        if bases.is_empty() {
            return;
        }
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if i.result.is_some_and(|id| bases.contains_key(&id)) {
                changes.push(Optimization::inst(
                    "compute_root_rows",
                    i,
                    "select a bounded constant base for static compute root CBV words",
                ));
            }
        }
        plan.constant_cbv.extend(bases.keys().copied());
        plan.constant_rows = Self {
            bases,
            compute: true,
        };
    }

    pub(super) fn verify_compute(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        if !self.bases.keys().eq(plan.constant_cbv.iter()) || self.bases != compute_bases(ir, plan)
        {
            return Err(invalid("compute root CBV rows changed after verification"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bound_every_live_lane_against_each_allocation() {
        for row in [0, 1, 15, 16, 66, COMPUTE_ROWS - 1, COMPUTE_ROWS, u32::MAX] {
            for tail in 0..=17 {
                let bytes = row.saturating_mul(16).saturating_add(tail);
                for mask in 0u32..32 {
                    let legal = row < COMPUTE_ROWS
                        && (1..=15).contains(&mask)
                        && (0..4u32).all(|j| {
                            mask & (1 << j) == 0
                                || u64::from(row) * 16 + u64::from(j) * 4 + 4 <= u64::from(bytes)
                        });
                    let expected = legal.then(|| row * 4);
                    assert_eq!(compute_base(row, bytes, mask), expected);
                    if let Some(first) = expected {
                        assert!(first + 3 < COMPUTE_ROWS * 4);
                    }
                }
            }
        }
    }
}
