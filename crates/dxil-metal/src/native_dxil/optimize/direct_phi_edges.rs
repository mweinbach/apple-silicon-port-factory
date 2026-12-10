//! Bypass an empty block between a conditional edge and a phi block.
//! No instruction crosses a branch. Each phi keeps its original argument
//! on the corresponding edge, including simultaneous loop-carried copies.
use super::*;

pub(super) fn fold(
    ir: &mut Shader,
    original: &[usize],
    changes: &mut Vec<Optimization>,
) -> Result<bool> {
    let pred = cfg::predecessors(&ir.blocks)?;
    let mut redirect = vec![None; ir.blocks.len()];
    let mut changed = false;
    for via in cfg::order(&ir.blocks)? {
        let [from] = pred[via].as_slice() else {
            continue;
        };
        let from = *from;
        let middle = &ir.blocks[via];
        let Exit::Jump(to) = middle.exit else {
            continue;
        };
        if via == 0
            || !middle.code.is_empty()
            || to == from
            || to == via
            || !matches!(ir.blocks[to].code.first().map(|i| &i.op), Some(Op::Phi(_)))
        {
            continue;
        }
        // Check the current successors, not just the original predecessor
        // list. Two distinct empty arms may share a target with different
        // phi arguments. Keep a distinguishing edge in that case.
        let Exit::Branch { yes, no, .. } = &mut ir.blocks[from].exit else {
            continue;
        };
        if *yes == *no || *yes == to || *no == to {
            continue;
        }
        if *yes == via {
            *yes = to;
        } else if *no == via {
            *no = to;
        } else {
            continue;
        }
        redirect[via] = Some(from);
        changes.push(Optimization {
            pass: "direct_phi_edges",
            block: original[via],
            instruction: None,
            value: None,
            reason: format!(
                "copy phi inputs directly from block {} to block {}",
                original[from], original[to]
            ),
        });
        changed = true;
    }
    if changed {
        // A source has a conditional exit, a bridge is an empty jump and
        // a destination starts with a phi. No bridge depends on another.
        for block in &mut ir.blocks {
            for i in &mut block.code {
                let Op::Phi(edges) = &mut i.op else { break };
                for edge in edges {
                    if let Some(from) = redirect[*edge] {
                        *edge = from;
                    }
                }
            }
        }
    }
    Ok(changed)
}
