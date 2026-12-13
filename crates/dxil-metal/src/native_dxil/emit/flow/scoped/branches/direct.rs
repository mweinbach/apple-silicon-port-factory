//! A terminal edge of an innermost natural loop can skip the rest of the
//! selector sweep. The current iteration has already copied its PHIs and
//! installed its destination. Keep the parent's frontier untouched.
use super::{cfg, Exit, Result, Schedule};
use crate::native_dxil::{ir::Op, optimize::independent_exits};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Transfers {
    pub(super) headers: BTreeSet<usize>,
    pub(super) edges: BTreeMap<(usize, usize), &'static str>,
}

impl Transfers {
    pub(super) fn derive(s: &Schedule<'_>, loops: &cfg::Loops, pos: &[usize]) -> Result<Self> {
        let mut result = Self::default();
        let ir = s.ir;
        let pred = cfg::predecessors(&ir.blocks)?;
        let order = cfg::order(&ir.blocks)?;
        let Some(eligible) = independent_exits(ir, loops, &order, &pred) else {
            return Ok(result);
        };
        for (&head, body) in loops {
            let start = pos[head];
            let Some(end) = s.loop_end[start] else {
                continue;
            };
            // Include an attached private arithmetic exit, if selected.
            // A switch would intercept break, and a nested loop could
            // intercept either continue or break.
            if !(2..=24).contains(&body.len()) || end > s.limit[start] {
                continue;
            }
            let mut edges = Vec::new();
            let mut latches = 0;
            let mut valid = true;
            for &b in &s.order[start..end] {
                let block = &ir.blocks[b];
                if !eligible[b]
                    || (b != head
                        && (loops.contains_key(&b)
                            || pred[b].iter().any(|&p| !(start..end).contains(&pos[p]))))
                    || !matches!(block.exit, Exit::Jump(_) | Exit::Branch { .. })
                    || ir.null_regions.get(b).is_some()
                    || ir.sample_joins.skip_arm(b)
                    || ir.sample_joins.priorities.contains_key(&b)
                    || block.code.iter().any(|i| {
                        !matches!(
                            i.op,
                            Op::Phi(_)
                                | Op::Binary { .. }
                                | Op::Cast(_)
                                | Op::Compare { .. }
                                | Op::Select
                                | Op::Extract(_)
                                | Op::Dx {
                                    opcode: 6
                                        | 7
                                        | 12
                                        | 13
                                        | 22
                                        | 25
                                        | 27
                                        | 31
                                        | 55
                                        | 59
                                        | 62
                                        | 139,
                                    ..
                                }
                        )
                    })
                {
                    valid = false;
                    break;
                }
                for to in block.exit.targets() {
                    if to == head {
                        latches += 1;
                        edges.push(((b, to), "continue;"));
                    } else if pos[to] >= end {
                        edges.push(((b, to), "break;"));
                    } else if pos[to] <= pos[b] {
                        // An edge returning to an enclosing loop cannot
                        // be discharged by a local control transfer.
                        valid = false;
                    }
                }
            }
            if valid && latches == 1 && edges.len() > 1 {
                result.headers.insert(head);
                result.edges.extend(edges);
            }
        }
        Ok(result)
    }
}
