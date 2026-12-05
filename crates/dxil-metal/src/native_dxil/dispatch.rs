//! Lower bounds on SV_DispatchThreadID at every use of a fixed table slot.
//! No shader changes or serialized hints. Rebuild from the original compute
//! request, including when the library came from a portable cache.
use super::{
    bindings::Plan,
    guarded::singleton,
    ir::{Block, Exit, Id, Op, Shader, Ty},
    Binding, Passes, ResourceAccess, Result,
};
use crate::{bitcode::FUNCTION_BLOCK, RootSignature, ShaderStage};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, BinaryHeap, HashMap},
};

/// Source proof for one native compute pipeline. A result concerns a logical
/// table entry only. Other parameters and direct heaps can independently
/// reach the same physical slot. Callers must still check those accesses.
pub struct DispatchUses {
    threads: [u32; 3],
    bindings: Vec<ResourceAccess>,
    lower: Vec<(usize, [u32; 3])>,
}

impl DispatchUses {
    /// Verify the source and the default native pass graph. Handle creation
    /// and annotation are symbolic in this emitter. All consuming instructions
    /// count, including repeated queries and reads whose results may be dead.
    pub fn from_dxil(dxil: &[u8], root: &RootSignature) -> Result<Option<Self>> {
        let (c, profile, _, _, module) = super::checked_module(dxil, Some(ShaderStage::Compute))?;
        // FUNC_CODE_INST_SWITCH. A negative fast path only. Never infer any
        // reachable or unreachable entry from unchecked bitcode records.
        if !module
            .children(FUNCTION_BLOCK)
            .any(|b| b.records.iter().any(|r| r.code == 12))
        {
            return Ok(None);
        }
        let mut ir = super::decode::import(&module, &c, profile)?;
        let mut plan = super::verify::prepare(&mut ir, Some(root))?;
        let original: Vec<_> = bounds(&ir, &plan)?
            .into_iter()
            .map(|(n, low)| (plan.access[n].clone(), low))
            .collect();
        if original.is_empty() {
            return Ok(None);
        }
        super::link_access(&mut ir, Some(root), &mut plan, Some(Passes::default()))?;
        super::compute_guards(&ir, &mut plan);
        let mut lower = Vec::new();
        for (row, after) in bounds(&ir, &plan)? {
            let a = &plan.access[row];
            // Optimization can change row numbers or eliminate a use.
            // Require the same fixed binding to be excluded in BOTH graphs.
            if let Some((_, before)) = original.iter().find(|(b, _)| {
                a.binding == b.binding
                    && a.class == b.class
                    && a.kind == b.kind
                    && a.space == b.space
                    && a.register == b.register
            }) {
                let limit = std::array::from_fn(|i| before[i].min(after[i]));
                if limit != [0; 3] {
                    lower.push((row, limit));
                }
            }
        }
        Ok((!lower.is_empty()).then_some(Self {
            threads: ir.threads,
            bindings: plan.access,
            lower,
        }))
    }

    /// Require the complete compiled stage plan to agree before applying row
    /// indices to a native library. No binding fact travels separately on disk.
    pub fn bindings(&self) -> &[ResourceAccess] {
        &self.bindings
    }

    /// Retain row ordinals only when the actual library has the same
    /// complete access plan. Never upgrade its filter permissions.
    pub fn for_library(mut self, rows: &[ResourceAccess]) -> Option<Self> {
        super::packed_filter::match_consumers(&mut self.bindings, rows).then_some(self)
    }

    /// Use only the actual group counts of a direct dispatch and the actual
    /// threads per group. An absent row carries no permission to omit a check.
    pub fn unused(
        &self,
        threads: [u32; 3],
        groups: [u32; 3],
    ) -> impl Iterator<Item = (usize, &ResourceAccess)> {
        let valid = self.threads == threads
            && (0..3).all(|i| {
                (1..=65535).contains(&groups[i]) && groups[i].checked_mul(threads[i]).is_some()
            });
        self.lower.iter().filter_map(move |&(row, min)| {
            (valid && (0..3).any(|i| min[i] >= groups[i] * threads[i]))
                .then_some((row, &self.bindings[row]))
        })
    }
}

// For one axis an actual path's ID is at least the maximum of its edge
// bounds. Take the minimum over ALL paths, including back edges. Different
// axes and switches need not agree on a witness. This only weakens the bound.
fn minimum(blocks: &[Block], selectors: &HashMap<Id, usize>, axis: usize) -> Vec<Option<u32>> {
    let mut seen = vec![None; blocks.len()];
    let mut todo = BinaryHeap::from([Reverse((0, 0usize))]);
    while let Some(Reverse((low, b))) = todo.pop() {
        if seen[b].is_some() {
            continue;
        }
        seen[b] = Some(low);
        let mut edge = |to, at| todo.push(Reverse((low.max(at), to)));
        match &blocks[b].exit {
            Exit::Switch {
                selector,
                default,
                cases,
            } if selectors.get(selector) == Some(&axis) => {
                let mut labels = BTreeSet::new();
                for &(value, to) in cases {
                    labels.insert(value);
                    edge(to, value);
                }
                // The first missing unsigned value reaches default. A case
                // and default may share their destination.
                if let Some(gap) = (0..=u32::MAX).find(|n| !labels.contains(n)) {
                    edge(*default, gap);
                }
            }
            exit => {
                for to in exit.targets() {
                    edge(to, 0);
                }
            }
        }
    }
    seen
}

// Keep only unique fixed root-table entries. Another range in the same
// parameter, even one that could be narrowed later, prevents the proof.
fn exclusive(row: usize, rows: &[ResourceAccess]) -> bool {
    let a = &rows[row];
    let Binding::Table { offset, index } = a.binding else {
        return false;
    };
    singleton(a)
        && !rows.iter().enumerate().any(|(n, b)| {
            let Binding::Table {
                offset: other,
                index: start,
            } = b.binding
            else {
                return false;
            };
            n != row
                && offset == other
                && index >= start
                && b.count.is_none_or(|count| index - start < count)
        })
}

fn bounds(ir: &Shader, plan: &Plan) -> Result<Vec<(usize, [u32; 3])>> {
    let mut selectors = HashMap::new();
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let (Op::Dx { opcode: 93, .. }, Some(id)) = (&i.op, i.result) {
            selectors.insert(id, ir.uint(i.args[0])? as usize);
        }
    }
    let mut lower = vec![None::<[u32; 3]>; plan.access.len()];
    for axis in 0..3 {
        for (block, low) in ir.blocks.iter().zip(minimum(&ir.blocks, &selectors, axis)) {
            let Some(low) = low else { continue };
            for i in &block.code {
                if i.result.is_some_and(|v| ir.values[v].ty == Ty::Handle) {
                    continue;
                }
                for v in &i.args {
                    if let Some(&row) = plan.handles.get(v) {
                        let limit = lower[row].get_or_insert([u32::MAX; 3]);
                        limit[axis] = limit[axis].min(low);
                    }
                }
            }
        }
    }
    Ok(lower
        .into_iter()
        .enumerate()
        .filter_map(|(row, limit)| {
            let limit = limit?;
            (limit != [0; 3] && exclusive(row, &plan.access)).then_some((row, limit))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_shared_targets_cycles_and_unknown_selectors() {
        let block = |exit| Block { code: vec![], exit };
        let blocks = [
            block(Exit::Switch {
                selector: 7,
                default: 2,
                cases: vec![(4, 2), (0, 1), (1, 1), (u32::MAX, 3)],
            }),
            block(Exit::Jump(4)),
            block(Exit::Jump(0)),
            block(Exit::Return),
            block(Exit::Switch {
                selector: 8,
                default: 1,
                cases: vec![(12, 5)],
            }),
            block(Exit::Return),
        ];
        let selectors = HashMap::from([(7, 2)]);
        assert_eq!(
            minimum(&blocks, &selectors, 2),
            [Some(0), Some(0), Some(2), Some(u32::MAX), Some(0), Some(0)]
        );
        assert_eq!(minimum(&blocks, &selectors, 0), [Some(0); 6]);
    }
}
