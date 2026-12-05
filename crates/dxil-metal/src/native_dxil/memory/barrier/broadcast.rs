//! A plain shared word can also broadcast a value (including an arbitrary
//! atomic ticket). Only a direct load after a shared-memory rendezvous at
//! the join can use this fact. The caller checks that even a backedge
//! cannot revisit the store and that the rendezvous itself converges.
use super::*;
use crate::native_dxil::wave;

// Exactly one invocation per group satisfies the equality. A component
// alone cannot elect a writer in a multidimensional group.
fn elects_one(ir: &Shader, defs: &[Option<&Inst>], a: Id, b: Id) -> bool {
    let (Some(i), Ok(lane)) = (defs[a], ir.uint(b)) else {
        return false;
    };
    let width = match i.op {
        Op::Dx { opcode: 96, .. } => ir.threads.into_iter().try_fold(1, u32::checked_mul),
        Op::Dx { opcode: 95, .. } => {
            let Ok(axis) = ir.uint(i.args[0]) else {
                return false;
            };
            let axis = axis as usize;
            ir.threads
                .get(axis)
                .copied()
                .filter(|_| (0..3).all(|n| n == axis || ir.threads[n] == 1))
        }
        _ => None,
    };
    width.is_some_and(|n| lane < n)
}

pub(super) fn single_writers(
    ir: &Shader,
    plan: &Plan,
    pred: &[Vec<usize>],
) -> BTreeSet<(usize, Id)> {
    let mut proven = BTreeSet::new();
    if !wave::is_compute(ir) {
        return proven;
    }
    let mut defs = vec![None; ir.values.len()];
    let mut stores = BTreeMap::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            if let Some(id) = i.result {
                defs[id] = Some(i);
            }
            if !matches!(i.op, Op::Memory(Access::Store | Access::Atomic(_))) {
                continue;
            }
            // Count writes through *all* aliases, even on other paths.
            // Only a direct, full-word store can establish initialization.
            let ptr = i.args[0];
            let base = plan.memory.origins[&ptr];
            let direct = ptr == base
                && matches!(i.op, Op::Memory(Access::Store))
                && ir.values[i.args[1]].ty == UINT;
            stores
                .entry(base)
                .and_modify(|v| *v = None)
                .or_insert(direct.then_some(b));
        }
    }
    for (base, writer) in stores {
        let Some(writer) = writer else { continue };
        let Exit::Jump(join) = ir.blocks[writer].exit else {
            continue;
        };
        let &[guard] = pred[writer].as_slice() else {
            continue;
        };
        let Exit::Branch { cond, yes, no } = ir.blocks[guard].exit else {
            continue;
        };
        let Some(cmp) = defs[cond] else { continue };
        let arms = match cmp.op {
            Op::Compare { predicate: 32, .. } => (yes, no),
            Op::Compare { predicate: 33, .. } => (no, yes),
            _ => continue,
        };
        // Both arms lead straight to this join, with no bypass edge.
        // If the group reaches the checked rendezvous, its elected writer
        // has necessarily executed the store on the equality arm.
        if arms != (writer, join) || pred[join].len() != 2 {
            continue;
        }
        let (a, b) = (cmp.args[0], cmp.args[1]);
        if elects_one(ir, &defs, a, b) || elects_one(ir, &defs, b, a) {
            proven.insert((join, base));
        }
    }
    proven
}
