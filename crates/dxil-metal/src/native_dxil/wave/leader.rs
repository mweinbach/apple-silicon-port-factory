//! DXC often emits a phi with an undefined nonleader input after a single
//! lane reserves space with an atomic. Only the first active lane supplies
//! WaveReadLaneFirst's value. Prove that lane executed the defining arm and
//! that every use is the immediate, reconverged broadcast.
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
    if arm == 0 || arm == join || arm == from || !first_takes(ir, defs, from, cond, arm == yes) {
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
        || ir
            .blocks
            .iter()
            .enumerate()
            .any(|(b, block)| b != from && block.exit.targets().contains(&arm))
    {
        return false;
    }
    // Reject a use after a branch, even another broadcast. The first active
    // lane there might have changed. Include terminators and other phi edges.
    let id = phi.result.unwrap();
    ir.blocks.iter().enumerate().all(|(b, block)| {
        block.exit.operand() != Some(id)
            && block.code.iter().all(|i| {
                !i.args.contains(&id)
                    || (b == join && matches!(i.op, Op::Dx { opcode: 118, .. }) && i.args == [id])
            })
    })
}
