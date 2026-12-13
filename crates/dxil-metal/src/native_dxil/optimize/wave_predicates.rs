//! A compute lane participates in its own wave vote. For a predicate x
//! evaluated by that lane, all(x) implies x and x implies any(x), even
//! in a partial wave or a divergent branch. Neither converse holds.
//!
//! Use two local identities. Never move a vote, merge votes from different
//! active sets or classify arbitrary subgroup instructions as pure.
use super::*;

#[cfg(test)]
mod tests;

const PASS: &str = "wave_predicates";

fn vote(i: &Inst) -> bool {
    matches!(
        i.op,
        Op::Dx {
            opcode: 113..=115,
            ..
        }
    )
}

// One edge goes straight to the join, the other via a private, empty jump.
// The only possible distinction is the value selected by a leading phi.
fn empty_arm(ir: &Shader, pred: &[Vec<usize>], from: usize, via: usize, to: usize) -> bool {
    via != 0
        && to != 0
        && via != from
        && to != from
        && via != to
        && pred[via] == [from]
        && pred[to].len() == 2
        && ir.blocks[via].code.is_empty()
        && matches!(ir.blocks[via].exit, Exit::Jump(target) if target == to)
}

// Record the identity (cond ? true : false) only as a proof for a vote.
// Do not rewrite arbitrary phis, including loop-carried copies.
fn branches(
    ir: &Shader,
    pred: &[Vec<usize>],
    identities: &mut BTreeMap<Id, Id>,
    redundant: &mut Vec<(usize, usize)>,
) {
    for (from, b) in ir.blocks.iter().enumerate() {
        let Exit::Branch { cond, yes, no } = b.exit else {
            continue;
        };
        if matches!(ir.values[cond].data, Data::Undef) {
            continue;
        }
        for (via, to) in [(yes, no), (no, yes)] {
            if !empty_arm(ir, pred, from, via, to) {
                continue;
            }
            let code = &ir.blocks[to].code;
            if !matches!(code.first().map(|i| &i.op), Some(Op::Phi(_))) {
                if b.code.iter().any(|i| i.result == Some(cond) && vote(i)) {
                    redundant.push((from, to));
                }
                continue;
            }
            let yes_edge = if via == yes { via } else { from };
            for i in code {
                let Op::Phi(edges) = &i.op else { break };
                let Some(id) = i.result else { continue };
                if edges.len() == 2
                    && i.args.len() == 2
                    && ir.values[id].ty == BOOL
                    && edges
                        .iter()
                        .zip(&i.args)
                        .all(|(&p, &v)| bits(&ir.values, v) == Some(u32::from(p == yes_edge)))
                {
                    identities.insert(id, cond);
                }
            }
        }
    }
}

fn absorbed(ir: &Shader, identities: &BTreeMap<Id, Id>) -> BTreeMap<Id, Id> {
    let mut pairs = BTreeMap::new();
    for block in &ir.blocks {
        // Constrain the vote and the bitwise combination to one block.
        let mut local = BTreeMap::new();
        for i in &block.code {
            let Some(id) = i.result else { continue };
            match (&i.op, i.args.as_slice()) {
                (
                    Op::Dx {
                        opcode: op @ (113 | 114),
                        ..
                    },
                    [x],
                ) => {
                    local.insert(id, (*op, *x));
                }
                (Op::Binary { code, flags: 0 }, &[a, b]) if ir.values[id].ty == BOOL => {
                    for (v, other) in [(a, b), (b, a)] {
                        let Some(&(op, x)) = local.get(&v) else {
                            continue;
                        };
                        // x & any(x) == x.  x | all(x) == x.
                        if matches!((*code, op), (10, 113) | (11, 114))
                            && (other == x || identities.get(&other) == Some(&x))
                            && !matches!(ir.values[x].data, Data::Undef)
                        {
                            pairs.insert(id, x);
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    pairs
}

pub(super) fn fold(
    ir: &mut Shader,
    original: &mut Vec<usize>,
    changes: &mut Vec<Optimization>,
) -> Result<()> {
    if !super::super::wave::is_compute(ir) || !ir.blocks.iter().any(|b| b.code.iter().any(vote)) {
        return Ok(());
    }
    let mut identities = BTreeMap::new();
    let mut redundant = Vec::new();
    branches(
        ir,
        &cfg::predecessors(&ir.blocks)?,
        &mut identities,
        &mut redundant,
    );
    let pairs = absorbed(ir, &identities);
    if !pairs.is_empty() {
        rewrite(ir, Rewrite::WavePredicates(pairs), changes)?;
    }
    if !redundant.is_empty() {
        for (from, to) in redundant {
            ir.blocks[from].exit = Exit::Jump(to);
            changes.push(Optimization {
                pass: PASS,
                block: original[from],
                instruction: None,
                value: None,
                reason: format!(
                    "both vote outcomes rejoin at block {} without effects",
                    original[to]
                ),
            });
        }
        prune(ir, original, changes)?;
    }

    // Votes are convergent, so only discard unobserved results in place.
    // Include every operand, including backedges, stores and terminators.
    let mut used = vec![false; ir.values.len()];
    for b in &ir.blocks {
        for id in b
            .exit
            .operand()
            .into_iter()
            .chain(b.code.iter().flat_map(|i| i.args.iter().copied()))
        {
            used[id] = true;
        }
    }
    for b in &mut ir.blocks {
        b.code.retain(|i| {
            if vote(i) && i.result.is_some_and(|id| !used[id]) {
                changes.push(Optimization::inst(PASS, i, "unused compute wave vote"));
                return false;
            }
            true
        });
    }
    Ok(())
}
