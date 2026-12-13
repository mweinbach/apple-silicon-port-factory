//! Thread the same compute predicate through a join containing only phis.
//! No instruction moves. Keep the two private arm bodies, preserving the
//! source order of the explicit reads and every final edge's value.
use super::*;
use crate::native_dxil::{graphics, wave};

#[cfg(test)]
mod tests;

fn private_arm(i: &Inst) -> bool {
    matches!(
        i.op,
        Op::Binary { .. }
            | Op::Cast(_)
            | Op::Compare { .. }
            | Op::Select
            | Op::Extract(_)
            | Op::Dx {
                opcode: 59 | 62,
                ..
            }
    )
}

// Previously from -> first -> join -> second -> end or from -> join -> end.
// The first outcome executes both arms. The bypass executes neither. The
// join's values can disappear only if every use is a known final phi edge.
fn thread(
    ir: &mut Shader,
    pred: &[Vec<usize>],
    cyclic: &[bool],
    uses: &[usize],
    from: usize,
    on_true: bool,
) -> Option<usize> {
    let Exit::Branch { cond, yes, no } = ir.blocks[from].exit else {
        return None;
    };
    let (first, join) = if on_true { (yes, no) } else { (no, yes) };
    let Exit::Branch {
        cond: again,
        yes,
        no,
    } = ir.blocks[join].exit
    else {
        return None;
    };
    let (second, end) = if on_true { (yes, no) } else { (no, yes) };
    let nodes = [from, first, join, second, end];
    if cond != again
        || nodes[1..].contains(&0)
        || !matches!(ir.values[cond].data, Data::Result)
        || nodes
            .iter()
            .enumerate()
            .any(|(n, &b)| cyclic[b] || nodes[..n].contains(&b))
        || pred[first] != [from]
        || pred[second] != [join]
        || pred[join].len() != 2
        || !matches!(ir.blocks[first].exit, Exit::Jump(x) if x == join)
        || !matches!(ir.blocks[second].exit, Exit::Jump(x) if x == end)
        || !ir.blocks[first].code.iter().all(private_arm)
        || !ir.blocks[second].code.iter().all(private_arm)
    {
        return None;
    }
    // The verified IR associates each argument with its own predecessor.
    // Never rely on two phis listing their predecessors in the same order.
    let mut copies = BTreeMap::new();
    for i in &ir.blocks[join].code {
        let Op::Phi(edges) = &i.op else { return None };
        let id = i.result?;
        if !matches!(ir.values[id].ty, BOOL | UINT | FLOAT) || i.args.iter().any(|&v| ir.undef(v)) {
            return None;
        }
        let input = |p| edges.iter().position(|&b| b == p).map(|n| i.args[n]);
        copies.insert(id, (input(from)?, input(first)?, uses[id]));
    }
    if copies.is_empty() {
        return None;
    }
    // Record all substitutions against the old SSA before changing an edge.
    // Any other use, including a terminator or an arm operand, rejects it.
    let mut edits = Vec::new();
    for (n, i) in ir.blocks[end].code.iter().enumerate() {
        let Op::Phi(edges) = &i.op else { break };
        for (k, (&p, &value)) in edges.iter().zip(&i.args).enumerate() {
            if p != join && p != second {
                continue;
            }
            if ir.undef(value) {
                return None;
            }
            let mut input = value;
            if let Some((bypass, taken, left)) = copies.get_mut(&value) {
                input = if p == join { *bypass } else { *taken };
                *left = left.checked_sub(1)?;
            }
            edits.push((n, k, if p == join { from } else { second }, input));
        }
    }
    if copies.values().any(|&(_, _, left)| left != 0) {
        return None;
    }
    for (n, k, p, input) in edits {
        let i = &mut ir.blocks[end].code[n];
        let Op::Phi(edges) = &mut i.op else {
            unreachable!()
        };
        edges[k] = p;
        i.args[k] = input;
    }
    let (yes, no) = if on_true { (first, end) } else { (end, first) };
    ir.blocks[from].exit = Exit::Branch { cond, yes, no };
    ir.blocks[first].exit = Exit::Jump(second);
    Some(join)
}

pub(super) fn fold(
    ir: &mut Shader,
    original: &[usize],
    changes: &mut Vec<Optimization>,
) -> Result<bool> {
    if ir.disable_optimizations || !wave::is_compute(ir) || !ir.refined.is_empty() {
        return Ok(false);
    }
    // Most shaders have no branch followed by another test of its SSA
    // condition. Avoid graph analysis and use counting for those inputs.
    if !ir.blocks.iter().any(|b| {
        let Exit::Branch { cond, yes, no } = b.exit else {
            return false;
        };
        [yes, no]
            .into_iter()
            .any(|j| matches!(ir.blocks[j].exit, Exit::Branch { cond: next, .. } if next == cond))
    }) {
        return Ok(false);
    }
    let mut uses = vec![0usize; ir.values.len()];
    let mut barrier = None;
    for (b, block) in ir.blocks.iter().enumerate() {
        if let Some(id) = block.exit.operand() {
            uses[id] += 1;
        }
        for i in &block.code {
            if let Op::Dx { opcode, .. } = i.op {
                if graphics::derivative(i) || wave::is_opcode(opcode) || matches!(opcode, 244..=246)
                {
                    return Ok(false);
                }
                if opcode == 80
                    && (!matches!(i.args.as_slice(), [m] if ir.uint(*m) == Ok(9))
                        || barrier.replace(b).is_some())
                {
                    return Ok(false);
                }
            }
            for &id in &i.args {
                uses[id] += 1;
            }
        }
    }
    let order = cfg::order(&ir.blocks)?;
    let pred = cfg::predecessors(&ir.blocks)?;
    let Some(loops) = cfg::natural_loops(&ir.blocks, &order, &pred) else {
        return Ok(false);
    };
    let mut cyclic = vec![false; ir.blocks.len()];
    for &b in loops.values().flatten() {
        cyclic[b] = true;
    }
    // Only allow an unconditional, shared-only rendezvous in the prefix.
    // Reject masked, repeated or bypassed sites and all rewrites in loops.
    let parent = if let Some(site) = barrier {
        if cyclic[site] || !cfg::dominates(&cfg::joins(&ir.blocks, &pred), site, 0) {
            return Ok(false);
        }
        cfg::dominators(&order, &pred)
    } else {
        Vec::new()
    };
    for from in order {
        if barrier.is_some_and(|site| !cfg::dominates(&parent, site, from)) {
            continue;
        }
        for side in [true, false] {
            if let Some(join) = thread(ir, &pred, &cyclic, &uses, from, side) {
                changes.push(Optimization {
                    pass: "threaded_joins",
                    block: original[join],
                    instruction: None,
                    value: None,
                    reason: format!(
                        "reuse the decision at block {} on both incoming edges",
                        original[from]
                    ),
                });
                // Prune and recheck before looking for another site.
                return Ok(true);
            }
        }
    }
    Ok(false)
}
