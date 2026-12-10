//! Merge equivalent terminal color computations across a branch. Walk both
//! arms in lockstep, including nested choices, before changing either one.
//! The only permitted differences are the values written to the same output
//! lanes. Nothing is speculated, in particular across a kill or derivative.
use super::*;
use crate::native_dxil::{graphics::Semantic, math};
use std::collections::BTreeSet;

struct Choice {
    block: usize,
    index: usize,
    other: Id,
    origin: Location,
}

#[derive(Default)]
struct Pairing {
    // Maps from the discarded arm to the surviving arm.
    blocks: BTreeMap<usize, usize>,
    values: BTreeMap<Id, Id>,
    choices: Vec<Choice>,
    stores: usize,
}

impl Pairing {
    fn value(&self, right: Id) -> Id {
        self.values.get(&right).copied().unwrap_or(right)
    }

    fn equivalent(&self, left: &Op, right: &Op) -> bool {
        match (left, right) {
            (Op::Binary { code: a, flags: x }, Op::Binary { code: b, flags: y })
            | (
                Op::Compare {
                    predicate: a,
                    flags: x,
                },
                Op::Compare {
                    predicate: b,
                    flags: y,
                },
            ) => a == b && x == y,
            (Op::Cast(a), Op::Cast(b)) => a == b,
            (Op::Select, Op::Select) => true,
            (Op::Phi(a), Op::Phi(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b)
                        .all(|(x, y)| self.blocks.get(y).unwrap_or(y) == x)
            }
            (
                Op::Dx {
                    opcode: a,
                    callee: x,
                },
                Op::Dx {
                    opcode: b,
                    callee: y,
                },
            ) => a == b && x == y && (*a == 5 || math::signature(*a).is_some()),
            _ => false,
        }
    }

    fn match_code(&mut self, ir: &Shader, left: usize, right: usize) -> Option<()> {
        let lhs = &ir.blocks[left].code;
        let rhs = &ir.blocks[right].code;
        if lhs.len() != rhs.len() {
            return None;
        }
        for (index, (a, b)) in lhs.iter().zip(rhs).enumerate() {
            if !self.equivalent(&a.op, &b.op) || a.args.len() != b.args.len() {
                return None;
            }
            if matches!(a.op, Op::Dx { opcode: 5, .. }) {
                // Compare signature ID, row and column byte-for-byte. Both
                // stores execute in the same position in the same output order.
                if a.args.len() != 4 || a.args[..3] != b.args[..3] {
                    return None;
                }
                self.stores += 1;
                let value = a.args[3];
                let other = self.value(b.args[3]);
                if value != other {
                    if !matches!(ir.values[value].ty, FLOAT | UINT)
                        || ir.values[value].ty != ir.values[other].ty
                        || [value, other]
                            .iter()
                            .any(|&v| matches!(ir.values[v].data, Data::Undef))
                    {
                        return None;
                    }
                    self.choices.push(Choice {
                        block: left,
                        index,
                        other,
                        origin: b.loc,
                    });
                }
            } else {
                if !a
                    .args
                    .iter()
                    .copied()
                    .eq(b.args.iter().map(|&v| self.value(v)))
                {
                    return None;
                }
                let (x, y) = (a.result?, b.result?);
                if ir.values[x].ty != ir.values[y].ty || !matches!(ir.values[x].ty, Ty::Scalar(_)) {
                    return None;
                }
                self.values.insert(y, x);
            }
        }
        Some(())
    }
}

// All incoming edges must also be accounted for. Otherwise redirecting
// the root could change the meaning of a store reached by a different path.
fn pair(
    ir: &Shader,
    pred: &[Vec<usize>],
    pos: &[usize],
    root: usize,
    yes: usize,
    no: usize,
) -> Option<Pairing> {
    let mut map = Pairing::default();
    let mut used = BTreeSet::new();
    let mut pending = vec![(yes, no)];
    let mut remaining = 256usize;
    while let Some((a, b)) = pending.pop() {
        if a == b {
            let common = &ir.blocks[a];
            if !common.code.is_empty() || !matches!(common.exit, Exit::Return) {
                return None;
            }
            continue;
        }
        if map.blocks.get(&b) == Some(&a) {
            continue;
        }
        // Bound the work spent per branch and require a disjoint bijection.
        if map.blocks.len() >= 32 || !used.insert(a) || !used.insert(b) {
            return None;
        }
        let (x, y) = (&ir.blocks[a], &ir.blocks[b]);
        remaining = remaining.checked_sub(x.code.len())?;
        if x.code.len() != y.code.len() {
            return None;
        }
        map.blocks.insert(b, a);
        match (&x.exit, &y.exit) {
            (Exit::Jump(u), Exit::Jump(v)) => pending.push((*u, *v)),
            (Exit::Branch { yes: u, no: r, .. }, Exit::Branch { yes: v, no: t, .. }) => {
                pending.push((*u, *v));
                pending.push((*r, *t));
            }
            (Exit::Return, Exit::Return) => {}
            _ => return None,
        }
    }
    // RPO is a topological order when every edge advances. Reject cycles,
    // backedges to the entry and any incoming edge from outside the pair.
    if used.contains(&root) || !used.contains(&yes) {
        return None;
    }
    for &b in &used {
        if pred[b].len() > 64
            || pred[b]
                .iter()
                .any(|&p| pos[p] >= pos[b] || (p != root && !used.contains(&p)))
        {
            return None;
        }
    }
    let mut order: Vec<_> = map.blocks.iter().map(|(&b, &a)| (a, b)).collect();
    order.sort_unstable_by_key(|&(a, _)| pos[a]);
    for (a, b) in order {
        map.match_code(ir, a, b)?;
        if ir.blocks[a].exit.operand() != ir.blocks[b].exit.operand().map(|v| map.value(v)) {
            return None;
        }
    }
    (map.stores != 0).then_some(map)
}

pub(super) fn merge(
    ir: &mut Shader,
    original: &[usize],
    changes: &mut Vec<Optimization>,
) -> Result<bool> {
    if !ir
        .graphics
        .as_ref()
        .is_some_and(|g| g.is_pixel(ir) && g.outputs.iter().all(|f| f.semantic == Semantic::Target))
        || ir.tessellation.is_some()
        || ir.mesh.is_some()
    {
        return Ok(false);
    }
    let order = cfg::order(&ir.blocks)?;
    let pred = cfg::predecessors(&ir.blocks)?;
    let mut pos = vec![usize::MAX; ir.blocks.len()];
    for (index, &b) in order.iter().enumerate() {
        pos[b] = index;
    }
    for &root in order.iter().rev() {
        let Exit::Branch { cond, yes, no } = ir.blocks[root].exit else {
            continue;
        };
        if yes == no || matches!(ir.values[cond].data, Data::Undef) {
            continue;
        }
        let Some(mut m) = pair(ir, &pred, &pos, root, yes, no) else {
            continue;
        };
        let count = m.choices.len();
        // Never renumber existing values. Attribute each new select to
        // its removed store and insert in reverse order within each block.
        for choice in m.choices.drain(..).rev() {
            let code = &mut ir.blocks[choice.block].code;
            let id = ir.values.len();
            let first = std::mem::replace(&mut code[choice.index].args[3], id);
            ir.values.push(Value {
                ty: ir.values[first].ty,
                data: Data::Result,
            });
            code.insert(
                choice.index,
                Inst {
                    loc: choice.origin,
                    result: Some(id),
                    op: Op::Select,
                    args: vec![cond, first, choice.other],
                },
            );
        }
        ir.blocks[root].exit = Exit::Jump(yes);
        changes.push(Optimization {
            pass: "shared_pixel_outputs",
            block: original[root],
            instruction: None,
            value: None,
            reason: format!(
                "share {} equivalent blocks and {} output stores with {count} selects",
                m.blocks.len(),
                m.stores
            ),
        });
        // The caller prunes and revalidates before examining another pair.
        return Ok(true);
    }
    Ok(false)
}
