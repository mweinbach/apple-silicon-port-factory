//! Common facts for optional compute arguments checked at an executed SSA site.
use super::{
    bindings::{Plan, ResourceAccess},
    ir::{Id, Inst, Op, Shader},
    memory::Access,
};

pub(super) fn singleton(a: &ResourceAccess) -> bool {
    a.count == Some(1) && a.index_value.is_none() && a.root_index.is_none() && !a.nonuniform
}

/// The same fixed word of a legacy four-lane load. Callers check the
/// scalar type, binding form, extent and synchronization contract.
pub(super) fn legacy_word<'a>(
    ir: &Shader,
    plan: &'a Plan,
    defs: &[Option<&Inst>],
    id: Id,
) -> Option<(&'a ResourceAccess, u32)> {
    let extract = defs[id]?;
    let Op::Extract(lane @ 0..=3) = extract.op else {
        return None;
    };
    let load = defs[extract.args[0]]?;
    if !matches!(load.op, Op::Dx { opcode: 59, .. }) {
        return None;
    }
    let source = &plan.access[*plan.handles.get(&load.args[0])?];
    let word = ir
        .uint(load.args[1])
        .ok()?
        .checked_mul(4)?
        .checked_add(lane)?;
    Some((source, word))
}

/// Stop each path at the first executed check. Before it, and all the way
/// to exit on paths that skip it, exclude effects and rendezvous. Otherwise
/// one peer could write or wait at a barrier when another returns on fault.
/// Never hoist a conditional load or assume a loop executes even once.
pub(super) fn before_effects(ir: &Shader, plan: &Plan, stop: impl Fn(&Inst) -> bool) -> bool {
    // The structured emitter can widen a masked barrier to lanes that
    // bypass it in DXIL. A walk of source edges alone would miss that
    // rendezvous on the path of a peer that skips the checked sample.
    if plan.memory.masked_sync.is_some() {
        return false;
    }
    let mut todo = vec![0];
    let mut seen = vec![false; ir.blocks.len()];
    let mut found = false;
    'path: while let Some(b) = todo.pop() {
        if std::mem::replace(&mut seen[b], true) {
            continue;
        }
        for i in &ir.blocks[b].code {
            if i.result
                .is_some_and(|id| plan.load_lanes.get(&id) == Some(&0))
            {
                continue; // omitted by the emitter
            }
            if stop(i) {
                found = true;
                continue 'path;
            }
            match i.op {
                Op::Binary { .. } | Op::Cast(_) | Op::Extract(_) | Op::Compare { .. }
                | Op::Select | Op::Phi(_)
                | Op::Memory(Access::Alloca { .. } | Access::Offset { .. } | Access::Bitcast | Access::Lifetime)
                // Handle construction, legacy CBV reads and thread IDs.
                | Op::Dx { opcode: 57 | 59 | 93..=96 | 216..=218, .. } => {}
                _ => return false,
            }
        }
        todo.extend(ir.blocks[b].exit.targets());
    }
    found
}
