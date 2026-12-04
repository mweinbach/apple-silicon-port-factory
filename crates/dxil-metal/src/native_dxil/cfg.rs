//! Graph checks independent of the shader stage. A phi use occurs just before
//! the predecessor terminator, even for a back edge or a self reference.
use super::{invalid, ir::*, unsupported, Result};
use std::collections::{BTreeMap, BTreeSet};

/// Reachable blocks in reverse postorder. Use an explicit stack for imported
/// graphs, whose depth is controlled by the input.
pub(super) fn order(blocks: &[Block]) -> Result<Vec<usize>> {
    let mut seen = vec![false; blocks.len()];
    let mut stack = vec![(0, false)];
    let mut result = Vec::new();
    while let Some((b, finish)) = stack.pop() {
        if finish {
            result.push(b);
            continue;
        }
        let visited = seen
            .get_mut(b)
            .ok_or_else(|| invalid(format!("branch to missing block {b}")))?;
        if std::mem::replace(visited, true) {
            continue;
        }
        stack.push((b, true));
        stack.extend(blocks[b].exit.targets().into_iter().map(|to| (to, false)));
    }
    result.reverse();
    Ok(result)
}

pub(super) fn predecessors(blocks: &[Block]) -> Result<Vec<Vec<usize>>> {
    let mut pred = vec![Vec::new(); blocks.len()];
    for (b, block) in blocks.iter().enumerate() {
        for to in block.exit.targets() {
            pred.get_mut(to)
                .ok_or_else(|| invalid(format!("block {b} targets missing block {to}")))?
                .push(b);
        }
    }
    Ok(pred)
}

/// Iterative immediate dominators. Walk the two known chains up by RPO
/// position to intersect them, using linear storage even for large functions.
pub(super) fn dominators(order: &[usize], pred: &[Vec<usize>]) -> Vec<Option<usize>> {
    let mut pos = vec![usize::MAX; pred.len()];
    for (i, &b) in order.iter().enumerate() {
        pos[b] = i;
    }
    let mut parent = vec![None; pred.len()];
    parent[order[0]] = Some(order[0]);
    loop {
        let mut changed = false;
        for &b in &order[1..] {
            let next = pred[b]
                .iter()
                .copied()
                .filter(|&p| parent[p].is_some())
                .reduce(|mut x, mut y| {
                    while x != y {
                        if pos[x] > pos[y] {
                            x = parent[x].unwrap();
                        } else {
                            y = parent[y].unwrap();
                        }
                    }
                    x
                });
            changed |= parent[b] != next;
            parent[b] = next;
        }
        if !changed {
            return parent;
        }
    }
}

pub(super) fn dominates(parent: &[Option<usize>], def: usize, mut b: usize) -> bool {
    while def != b {
        let Some(up) = parent[b] else {
            return false;
        };
        if up == b {
            return false;
        }
        b = up;
    }
    true
}

/// Postdominators are dominators of the reversed graph with a common exit.
pub(super) fn joins(blocks: &[Block], pred: &[Vec<usize>]) -> Vec<Option<usize>> {
    let end = blocks.len();
    let mut incoming: Vec<_> = blocks
        .iter()
        .map(|b| match b.exit {
            Exit::Return => vec![end],
            _ => b.exit.targets(),
        })
        .collect();
    incoming.push(vec![]);
    let mut stack = vec![(end, false)];
    let mut seen = vec![false; end + 1];
    let mut order = vec![];
    while let Some((b, done)) = stack.pop() {
        if done {
            order.push(b);
            continue;
        }
        if std::mem::replace(&mut seen[b], true) {
            continue;
        }
        stack.push((b, true));
        if b == end {
            stack.extend(
                blocks
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| matches!(b.exit, Exit::Return))
                    .map(|(i, _)| (i, false)),
            );
        } else {
            stack.extend(pred[b].iter().map(|&p| (p, false)));
        }
    }
    order.reverse();
    dominators(&order, &incoming)
}

/// A backward RPO edge must return to a dominating header. Otherwise a
/// cycle has multiple entries and a single structured iteration cannot
/// describe its active mask. Work only on reachable predecessors.
pub(super) type Loops = BTreeMap<usize, BTreeSet<usize>>;

pub(super) fn natural_loops(
    blocks: &[Block],
    order: &[usize],
    pred: &[Vec<usize>],
) -> Option<Loops> {
    let parent = dominators(order, pred);
    let mut seen = vec![false; blocks.len()];
    let mut depth = vec![0; blocks.len()];
    let mut members = Loops::new();
    for &b in order {
        seen[b] = true;
        for h in blocks[b].exit.targets() {
            if !seen[h] {
                continue;
            }
            if !dominates(&parent, h, b) {
                return None;
            }
            let set = members.entry(h).or_default();
            let mut stack = vec![h, b];
            while let Some(n) = stack.pop() {
                if set.insert(n) {
                    depth[n] += 1;
                    if depth[n] > 64 {
                        return None;
                    }
                    if n != h {
                        stack.extend(pred[n].iter().copied().filter(|&p| parent[p].is_some()));
                    }
                }
            }
        }
    }
    Some(members)
}

pub(super) fn verify(ir: &Shader) -> Result<Vec<usize>> {
    if ir.blocks.len() > 4096 {
        return Err(unsupported("more than 4096 basic blocks"));
    }
    let pred = predecessors(&ir.blocks)?;
    if !pred.first().is_some_and(Vec::is_empty) {
        return Err(invalid("missing entry or incoming edge to entry"));
    }
    let order = order(&ir.blocks)?;
    let parent = dominators(&order, &pred);
    let mut defs = vec![None; ir.values.len()];
    for (b, block) in ir.blocks.iter().enumerate() {
        for (n, i) in block.code.iter().enumerate() {
            if let Some(id) = i.result {
                if !matches!(ir.value(id)?.data, Data::Result) || defs[id].replace((b, n)).is_some()
                {
                    return Err(invalid(format!("duplicate or non-SSA definition %{id}")).at(i.loc));
                }
            }
        }
    }
    let available = |id: Id, b: usize, n: usize| -> Result<()> {
        if matches!(ir.value(id)?.data, Data::Result) {
            let (db, dn) = defs[id].ok_or_else(|| invalid(format!("missing definition %{id}")))?;
            if (db == b && dn >= n)
                || (db != b && parent[b].is_some() && !dominates(&parent, db, b))
            {
                return Err(invalid(format!(
                    "%{id} does not dominate its use in block {b}"
                )));
            }
        }
        Ok(())
    };
    for (b, block) in ir.blocks.iter().enumerate() {
        let mut past_phi = false;
        for (n, i) in block.code.iter().enumerate() {
            if let Op::Phi(from) = &i.op {
                let mut sorted = from.clone();
                sorted.sort_unstable();
                if past_phi || from.is_empty() || from.len() != i.args.len() || sorted != pred[b] {
                    return Err(invalid(
                        "phi placement or incoming edges do not match predecessors",
                    )
                    .at(i.loc));
                }
                let mut repeated = BTreeMap::new();
                for (&p, &id) in from.iter().zip(&i.args) {
                    if repeated.insert(p, id).is_some_and(|old| old != id) {
                        return Err(
                            invalid("conflicting phi copies from one predecessor").at(i.loc)
                        );
                    }
                    available(id, p, ir.blocks[p].code.len()).map_err(|e| e.at(i.loc))?;
                }
            } else {
                past_phi = true;
                for &id in &i.args {
                    available(id, b, n).map_err(|e| e.at(i.loc))?;
                }
            }
        }
        if let Some(id) = block.exit.operand() {
            available(id, b, block.code.len())?;
            ir.defined(id)?;
            let want = match &block.exit {
                Exit::Switch { cases, .. } => {
                    let mut seen = BTreeSet::new();
                    if cases.iter().any(|c| !seen.insert(c.0)) {
                        return Err(invalid(format!("duplicate switch case in block {b}")));
                    }
                    UINT
                }
                _ => BOOL,
            };
            if ir.ty(id)? != want {
                return Err(invalid(format!(
                    "incorrect terminator operand type in block {b}"
                )));
            }
        }
    }
    Ok(order)
}
