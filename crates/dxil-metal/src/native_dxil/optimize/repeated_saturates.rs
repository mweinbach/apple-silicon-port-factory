//! Reuse an adjacent scalar diamond's selected result. Both true arms
//! compute saturate(x - y) and both bypasses supply the same SSA value.
//! The second decision has no effect, even inside a varying loop.
use super::*;
use crate::native_dxil::{graphics, wave};

#[cfg(test)]
mod tests;

#[derive(PartialEq, Eq)]
struct Decision {
    cond: Id,
    lhs: Id,
    rhs: Id,
    flags: u32,
    callee: Id,
    bypass: Id,
}

struct Diamond {
    arm: usize,
    join: usize,
    incoming: usize,
    selected: Id,
    key: Decision,
}

fn diamond(ir: &Shader, pred: &[Vec<usize>], from: usize) -> Option<Diamond> {
    let Exit::Branch {
        cond,
        yes: arm,
        no: join,
    } = ir.blocks[from].exit
    else {
        return None;
    };
    if arm == 0
        || join == 0
        || from == arm
        || from == join
        || arm == join
        || pred[arm] != [from]
        || pred[join].len() != 2
        || !matches!(ir.values[cond].data, Data::Result)
        || !matches!(ir.blocks[arm].exit, Exit::Jump(to) if to == join)
    {
        return None;
    }
    let [sub, sat] = ir.blocks[arm].code.as_slice() else {
        return None;
    };
    let Op::Binary { code: 1, flags } = sub.op else {
        return None;
    };
    let Op::Dx { opcode: 7, callee } = sat.op else {
        return None;
    };
    let [lhs, rhs] = sub.args[..] else {
        return None;
    };
    if sat.args != [sub.result?]
        || ir.values[sub.result?].ty != FLOAT
        || ir.values[sat.result?].ty != FLOAT
        || ir.undef(lhs)
        || ir.undef(rhs)
    {
        return None;
    }
    let (phi, rest) = ir.blocks[join].code.split_first()?;
    let Op::Phi(edges) = &phi.op else { return None };
    let incoming = edges.iter().position(|&p| p == from)?;
    if rest.first().is_some_and(|i| matches!(i.op, Op::Phi(_)))
        || edges.len() != 2
        || edges[1 - incoming] != arm
        || phi.args[1 - incoming] != sat.result?
        || ir.undef(phi.args[incoming])
    {
        return None;
    }
    Some(Diamond {
        arm,
        join,
        incoming,
        selected: phi.result?,
        key: Decision {
            cond,
            lhs,
            rhs,
            flags,
            callee,
            bypass: phi.args[incoming],
        },
    })
}

// Admit only tails from which no convergence-sensitive site is reachable,
// including via another iteration. Prefix barriers remain in the same order.
fn sensitive(ir: &Shader, pred: &[Vec<usize>]) -> Vec<bool> {
    let mut stack = Vec::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        if block.code.iter().any(|i| {
            matches!(i.op, Op::Dx { opcode, .. } if graphics::derivative(i)
                || wave::is_opcode(opcode) || matches!(opcode, 80 | 244..=246))
        }) {
            stack.push(b);
        }
    }
    let mut blocked = vec![false; ir.blocks.len()];
    while let Some(b) = stack.pop() {
        if !std::mem::replace(&mut blocked[b], true) {
            stack.extend_from_slice(&pred[b]);
        }
    }
    blocked
}

pub(super) fn fold(ir: &mut Shader, changes: &mut Vec<Optimization>) -> Result<bool> {
    if ir.disable_optimizations || !wave::is_compute(ir) || !ir.refined.is_empty() {
        return Ok(false);
    }
    // Avoid CFG analysis when no pair could possibly match.
    if !ir.blocks.iter().any(|b| {
        matches!(b.exit, Exit::Branch { cond, no, .. }
            if matches!(ir.blocks[no].exit, Exit::Branch { cond: c, .. } if c == cond))
    }) {
        return Ok(false);
    }
    let order = cfg::order(&ir.blocks)?;
    let pred = cfg::predecessors(&ir.blocks)?;
    let Some(loops) = cfg::natural_loops(&ir.blocks, &order, &pred) else {
        return Ok(false);
    };
    let blocked = sensitive(ir, &pred);
    let mut edits = Vec::new();
    for from in order {
        let Some(first) = diamond(ir, &pred, from) else {
            continue;
        };
        let next = first.join;
        let Some(second) = diamond(ir, &pred, next) else {
            continue;
        };
        let nodes = [from, first.arm, next, second.arm, second.join];
        if first.key != second.key
            || blocked[from]
            || !ir.blocks[next].code.iter().all(pure)
            || nodes
                .iter()
                .enumerate()
                .any(|(n, b)| nodes[..n].contains(b) || loops.contains_key(b))
            || loops.values().any(|members| {
                nodes
                    .iter()
                    .any(|b| members.contains(b) != members.contains(&from))
            })
        {
            continue;
        }
        // The first phi is evaluated on every entry to 'next'. Neither arm
        // can have a side entry and all operands dominate the first test.
        edits.push((next, second.join, second.incoming, first.selected));
    }
    // A chain can use another rewritten phi. Keep each original result ID,
    // with the new single input. The normal prune removes its obsolete edge.
    for &(from, to, incoming, selected) in &edits {
        let phi = &mut ir.blocks[to].code[0];
        changes.push(Optimization::inst(
            "repeated_saturates",
            phi,
            "reuse the adjacent conditional saturated difference",
        ));
        phi.args[incoming] = selected;
        ir.blocks[from].exit = Exit::Jump(to);
    }
    Ok(!edits.is_empty())
}
