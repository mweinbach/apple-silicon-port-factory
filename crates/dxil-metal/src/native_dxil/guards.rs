//! DXC can leave a phi input undefined when every later use is guarded by
//! the opposite condition. Prove that the edge cannot reach a use before
//! omitting its parallel copy. Never invent a value for a live undef.
use super::{ir::*, unsupported, Result};
use std::collections::BTreeSet;

mod edge;

/// Return the leader-only phis that need initialized Metal storage for
/// nonparticipating source values passed by value to a broadcast.
pub(super) fn verify(ir: &Shader, order: &[usize]) -> Result<BTreeSet<Id>> {
    let mut leader_only = BTreeSet::new();
    let mut edges = vec![];
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            let Op::Phi(pred) = &i.op else { break };
            for (&p, &v) in pred.iter().zip(&i.args) {
                if ir.undef(v) {
                    edges.push((p, b, i));
                }
            }
        }
    }
    if edges.is_empty() {
        return Ok(leader_only);
    }
    // Each edge proof scans the function a bounded number of times.
    let work = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .fold(ir.values.len() + ir.blocks.len(), |n, i| {
            n.saturating_add(i.args.len() + 1)
        });
    if work.saturating_mul(edges.len()) > 16_000_000 {
        return Err(unsupported("guarded phi analysis budget"));
    }
    let mut defs = vec![None; ir.values.len()];
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            if let Some(id) = i.result {
                defs[id] = Some((b, i));
            }
        }
    }
    for (p, b, i) in edges {
        let id = i.result.unwrap();
        if super::wave::leader_input(ir, &defs, p, b, i) {
            leader_only.insert(id);
        } else if !unobserved(ir, order, &defs, p, b, id)
            && !edge::unobserved(ir, order, &defs, p, b, id)
        {
            return Err(
                unsupported(format!("possibly live undef for phi %{id} from block {p}")).at(i.loc),
            );
        }
    }
    Ok(leader_only)
}

fn reachable(ir: &Shader, start: usize, known: &[Option<bool>]) -> Vec<bool> {
    let mut seen = vec![false; ir.blocks.len()];
    let mut stack = vec![start];
    while let Some(b) = stack.pop() {
        if std::mem::replace(&mut seen[b], true) {
            continue;
        }
        let exit = &ir.blocks[b].exit;
        if let Exit::Branch { cond, yes, no } = exit {
            if let Some(Some(taken)) = known.get(*cond) {
                stack.push(if *taken { *yes } else { *no });
                continue;
            }
        }
        stack.extend(exit.targets());
    }
    seen
}

fn equality(i: &Inst) -> Option<(Id, Id, bool)> {
    let Op::Compare {
        predicate: p @ (32 | 33),
        ..
    } = i.op
    else {
        return None;
    };
    let (x, y) = (i.args[0], i.args[1]);
    Some((x.min(y), x.max(y), p == 32))
}

fn unobserved(
    ir: &Shader,
    order: &[usize],
    defs: &[Option<(usize, &Inst)>],
    from: usize,
    to: usize,
    id: Id,
) -> bool {
    let Exit::Branch { cond, yes, no } = ir.blocks[from].exit else {
        return false;
    };
    if yes == no {
        return false;
    }
    let taken = yes == to;
    let suffix = reachable(ir, to, &[]);
    // A re-executed definition can denote a different dynamic value in
    // another iteration. Only carry facts on values invariant in the suffix.
    let stable = |id: Id| defs[id].is_none_or(|(b, _)| !suffix[b]);
    if suffix[from] || !stable(cond) {
        return false;
    }
    let fact = defs[cond]
        .and_then(|(_, i)| equality(i))
        .filter(|&(x, y, _)| stable(x) && stable(y));
    let mut known = vec![None; ir.values.len()];
    known[cond] = Some(taken);
    // Forward implications only. No assumptions about resources, floating
    // comparisons, sibling lanes, phi inputs or unsolved back edges.
    for &b in order {
        for i in &ir.blocks[b].code {
            let Some(v) = i.result else { continue };
            if v == cond || ir.values[v].ty != BOOL {
                continue;
            }
            if let (Some((x, y, eq)), Some((u, v2, eq2))) = (fact, equality(i)) {
                if (x, y) == (u, v2) {
                    known[v] = Some(taken == (eq == eq2));
                }
            } else if let Op::Binary { code, .. } = i.op {
                let (x, y) = (known[i.args[0]], known[i.args[1]]);
                known[v] = match (code, x, y) {
                    (10, Some(false), _) | (10, _, Some(false)) => Some(false),
                    (11, Some(true), _) | (11, _, Some(true)) => Some(true),
                    (10, Some(x), Some(y)) => Some(x && y),
                    (11, Some(x), Some(y)) => Some(x || y),
                    (12, Some(x), Some(y)) => Some(x ^ y),
                    _ => None,
                };
            }
        }
    }
    let possible = reachable(ir, to, &known);
    ir.blocks.iter().zip(possible).all(|(b, live)| {
        !live || (b.exit.operand() != Some(id) && b.code.iter().all(|i| !i.args.contains(&id)))
    })
}
