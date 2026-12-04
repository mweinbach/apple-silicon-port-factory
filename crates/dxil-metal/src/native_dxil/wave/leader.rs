//! DXC often emits a phi with an undefined nonleader input after a single
//! lane reserves space with an atomic. Only the first active lane supplies
//! WaveReadLaneFirst's value. Prove that every use is the immediate,
//! reconverged broadcast and that an observable result has a defined source.
use super::*;

// The lowest active lane takes this edge. A zero exclusive bit count holds
// for that lane even if the predicate is false. It need not elect uniquely.
fn first_takes(
    ir: &Shader,
    defs: &[Option<(usize, &Inst)>],
    block: usize,
    cond: Id,
    taken: bool,
) -> bool {
    let local = |id: Id| defs[id].filter(|(b, _)| *b == block).map(|(_, i)| i);
    let Some(test) = local(cond) else {
        return false;
    };
    match test.op {
        Op::Dx { opcode: 110, .. } => taken,
        Op::Compare {
            predicate: p @ (32 | 33),
            ..
        } if taken == (p == 32) => {
            let [x, y] = test.args[..] else { return false };
            [(x, y), (y, x)].into_iter().any(|(v, zero)| {
                ir.uint(zero).ok() == Some(0)
                    && local(v).is_some_and(|i| matches!(i.op, Op::Dx { opcode: 136, .. }))
            })
        }
        _ => false,
    }
}

// A common compaction skips the reservation when nobody wants an item.
// Recover the predicate in first && (WaveActiveCountBits(keep) != 0).
// Require the election and count in the same uninterrupted active set.
fn nonempty_election(
    ir: &Shader,
    defs: &[Option<(usize, &Inst)>],
    from: usize,
    cond: Id,
) -> Option<Id> {
    let local = |id: Id| defs[id].filter(|(b, _)| *b == from).map(|(_, i)| i);
    let and = local(cond)?;
    if !matches!(and.op, Op::Binary { code: 10, .. }) {
        return None;
    }
    let [x, y] = and.args[..] else { return None };
    let first = |id| local(id).is_some_and(|i| matches!(i.op, Op::Dx { opcode: 110, .. }));
    let test = local(if first(x) {
        y
    } else if first(y) {
        x
    } else {
        return None;
    })?;
    if !matches!(test.op, Op::Compare { predicate: 33, .. }) {
        return None;
    }
    let [x, y] = test.args[..] else { return None };
    let count = local(if ir.uint(x).ok() == Some(0) {
        y
    } else if ir.uint(y).ok() == Some(0) {
        x
    } else {
        return None;
    })?;
    match (&count.op, &count.args[..]) {
        (Op::Dx { opcode: 135, .. }, &[keep]) => Some(keep),
        _ => None,
    }
}

fn only_selected(ir: &Shader, join: usize, phi: Id, keep: Id) -> bool {
    let Exit::Branch { cond, yes, no } = ir.blocks[join].exit else {
        return false;
    };
    if cond != keep || yes == 0 || yes == no || yes == join || !only_from(ir, yes, join) {
        return false;
    }
    // An empty vote leaves the broadcast undefined, but no lane then takes
    // the true edge. Allow a wrapping index add before that edge. It has no
    // side effects or undefined Metal behavior for any initialized input.
    let mut guarded = vec![false; ir.values.len()];
    for i in &ir.blocks[join].code {
        if let Some(id) = i.result {
            guarded[id] = (matches!(i.op, Op::Dx { opcode: 118, .. }) && i.args == [phi])
                || (matches!(i.op, Op::Binary { code: 0, .. })
                    && ir.values[id].ty == UINT
                    && i.args.iter().any(|&v| guarded[v]));
        }
    }
    // Check all uses separately, including phi inputs on back edges.
    ir.blocks.iter().enumerate().all(|(b, block)| {
        b == yes
            || (!block.exit.operand().is_some_and(|v| guarded[v])
                && block.code.iter().all(|i| {
                    !i.args.iter().any(|&v| guarded[v])
                        || (b == join
                            && matches!(i.op, Op::Binary { code: 0, .. })
                            && i.result.is_some_and(|v| guarded[v]))
                }))
    })
}

fn only_from(ir: &Shader, target: usize, from: usize) -> bool {
    ir.blocks
        .iter()
        .enumerate()
        .all(|(b, block)| b == from || !block.exit.targets().contains(&target))
}

pub(in super::super) fn leader_input(
    ir: &Shader,
    defs: &[Option<(usize, &Inst)>],
    from: usize,
    join: usize,
    phi: &Inst,
) -> bool {
    // No discard or change to helper status between election and read.
    if !ir.wave.profile.is_some_and(|p| group_stage(p.kind)) || from == join {
        return false;
    }
    let Exit::Branch { cond, yes, no } = ir.blocks[from].exit else {
        return false;
    };
    let arm = if no == join {
        yes
    } else if yes == join {
        no
    } else {
        return false;
    };
    if arm == 0 || arm == join || arm == from {
        return false;
    }
    let Op::Phi(pred) = &phi.op else { return false };
    // The CFG verifier has already matched the phi's predecessor multiset.
    if pred.len() != 2
        || !pred
            .iter()
            .zip(&phi.args)
            .any(|(&p, &v)| p == arm && !ir.undef(v))
        || !matches!(ir.blocks[arm].exit, Exit::Jump(to) if to == join)
        || !only_from(ir, arm, from)
    {
        return false;
    }
    let id = phi.result.unwrap();
    let safe_source = first_takes(ir, defs, from, cond, arm == yes)
        || (arm == yes
            && nonempty_election(ir, defs, from, cond)
                .is_some_and(|keep| only_selected(ir, join, id, keep)));
    if !safe_source {
        return false;
    }
    // Reject a use after a branch, even another broadcast. The first active
    // lane there might have changed. Include terminators and other phi edges.
    ir.blocks.iter().enumerate().all(|(b, block)| {
        block.exit.operand() != Some(id)
            && block.code.iter().all(|i| {
                !i.args.contains(&id)
                    || (b == join && matches!(i.op, Op::Dx { opcode: 118, .. }) && i.args == [id])
            })
    })
}
