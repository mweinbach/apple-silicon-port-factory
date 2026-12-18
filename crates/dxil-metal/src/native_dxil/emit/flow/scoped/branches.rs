//! Emit contiguous, single-entry parts of a checked schedule in the branch
//! that owns them. Keep the selector at every edge, including the last edge
//! of an arm. Crossing paths can still join at a later guarded block.
use super::super::{invalid, transfer_with, Exit, Seed};
use super::{cfg, entry_limits, indented, unsupported, Result, Shader};
use std::collections::BTreeMap;

mod carried;
mod direct;

// Limit both indentation and compiler stack use. Once the budget for
// optional nests is spent the rest uses the ordinary sequence of guards.
// Very deep natural loops use the original iterative writer throughout.
const MAX_DEPTH: usize = 32;

pub(super) fn bounded(loops: &cfg::Loops, count: usize) -> bool {
    let mut depth = vec![0; count];
    for &b in loops.values().flatten() {
        depth[b] += 1;
        if depth[b] > MAX_DEPTH / 2 {
            return false;
        }
    }
    true
}

/// A direct bypass can initialize its forward join before testing the
/// branch. For a nested loop that avoids carrying last iteration's scratch
/// through unrelated exits. Keep the exact assignments on every other edge.
fn nested_bypasses(
    ir: &Shader,
    order: &[usize],
    loops: &cfg::Loops,
    pos: &[usize],
    compat: bool,
) -> Result<BTreeMap<usize, usize>> {
    use crate::native_dxil::{
        graphics,
        ir::{Op, FLOAT, UINT},
        wave,
    };

    let mut result = BTreeMap::new();
    // An undef phi edge may have omitted its assignment. Do not introduce
    // even a private read of such a value, including via another phi.
    if loops.len() < 2
        || ir.disable_optimizations
        || (!wave::is_compute(ir) && (!compat || graphics::uses_derivatives(ir)))
        || !ir.refined.is_empty()
        || ir.blocks.iter().any(|block| {
            wave::call_site(block).is_some()
                || block
                    .code
                    .iter()
                    .any(|i| matches!(i.op, Op::Phi(_)) && i.args.iter().any(|&v| ir.undef(v)))
        })
    {
        return Ok(result);
    }
    let pred = cfg::predecessors(&ir.blocks)?;
    let dom = cfg::dominators(&cfg::order(&ir.blocks)?, &pred);
    let mut parent = vec![None; ir.blocks.len()];
    for &h in order {
        if let Some(body) = loops.get(&h) {
            for &b in body {
                if h != b {
                    parent[b] = Some(h);
                }
            }
        }
    }
    for (&h, body) in loops {
        let Some(outer) = parent[h] else { continue };
        let end = pos[h] + body.len();
        let mut b = h;
        for _ in 0..MAX_DEPTH {
            if b == outer || !loops[&outer].contains(&b) {
                break;
            }
            if let Exit::Branch { yes, no, .. } = ir.blocks[b].exit {
                for (join, arm) in [(yes, no), (no, yes)] {
                    // A direct edge plus strict dominance makes b the
                    // immediate dominator. No use of an old destination
                    // is then reachable from b before a fresh definition.
                    if pos[arm] <= pos[b]
                        || pos[arm] >= end
                        || pos[join] < end
                        || !loops[&outer].contains(&join)
                        || loops.contains_key(&join)
                        || dom[join] != Some(b)
                        || pred[join].len() < 2
                        || pred[join].iter().any(|&p| ir.sample_joins.skip_arm(p))
                    {
                        continue;
                    }
                    let mut phis = ir.blocks[join]
                        .code
                        .iter()
                        .take_while(|i| matches!(i.op, Op::Phi(_)));
                    if (1..=4).contains(&phis.clone().count())
                        && phis.all(|i| {
                            matches!(i.result.and_then(|v| ir.ty(v).ok()), Some(UINT | FLOAT))
                        })
                    {
                        result.insert(b, join);
                    }
                }
            }
            let Some(up) = dom[b] else { break };
            b = up;
        }
    }
    Ok(result)
}

struct Schedule<'a> {
    ir: &'a Shader,
    blocks: &'a [String],
    exit: &'a str,
    order: &'a [usize],
    pos: &'a [usize],
    compat: bool,
    defaults: Option<&'a BTreeMap<usize, usize>>,
    nested: BTreeMap<usize, usize>,
    direct: direct::Transfers,
    carried: carried::Carries,
    // All fields below use positions in the loop-contiguous schedule.
    loop_end: Vec<Option<usize>>,
    limit: Vec<usize>,
    owner: Vec<Option<usize>>,
    skip: Vec<usize>,
}

pub(super) enum Entry<'a> {
    Start {
        start: usize,
        exit: &'a str,
        nested: bool,
        direct: bool,
        compat: bool,
        carry: Option<&'a crate::native_dxil::bindings::Plan>,
    },
    /// The first active block may be anywhere in the suffix. A lane
    /// that returned in the masked prefix skips the suffix altogether.
    Tail {
        start: usize,
        frontier: usize,
        defaults: &'a BTreeMap<usize, usize>,
    },
}

pub(super) fn write(
    out: &mut String,
    ir: &Shader,
    blocks: &[String],
    entry: Entry<'_>,
    order: &[usize],
    loops: &cfg::Loops,
    pos: &[usize],
) -> Result<()> {
    let n = order.len();
    let (start, exit, frontier, defaults, nested, direct, compat, carry) = match entry {
        Entry::Start {
            start,
            exit,
            nested,
            direct,
            compat,
            carry,
        } => {
            // A prefix can transfer to any of these forward entries.
            // Never treat the first loop as unconditional on a bypass.
            let frontier = order[..start]
                .iter()
                .flat_map(|&b| ir.blocks[b].exit.targets())
                .map(|to| pos[to])
                .max()
                .unwrap_or(0);
            (
                start,
                exit,
                frontier,
                None,
                nested && start == 0,
                direct && (compat || (nested && start == 0)),
                compat,
                carry.filter(|_| start == 0),
            )
        }
        Entry::Tail {
            start,
            frontier,
            defaults,
        } => {
            if !(start..=n).contains(&frontier) {
                return Err(invalid("invalid fragment join boundary"));
            }
            (
                start,
                "block_id = ~0u;",
                frontier,
                Some(defaults),
                false,
                false,
                false,
                None,
            )
        }
    };
    let mut owner = vec![None; n];
    let mut skip = vec![0; n];
    let mut loop_end = vec![None; n];
    for (i, &b) in order.iter().enumerate() {
        loop_end[i] = loops.get(&b).map(|members| i + members.len());
        let edge = &ir.blocks[b].exit;
        if defaults.is_some() && matches!(edge, Exit::Return) {
            // Source returns join the common epilogue after the schedule.
            skip[i] = n;
        }
        for to in edge.targets() {
            let t = pos[to];
            let until = if t > i {
                // A switch emits one arm for all labels with the same
                // target. A degenerate conditional still emits two edges.
                // The sentinel cannot equal any valid schedule position.
                owner[t] = Some(match owner[t] {
                    None => i,
                    Some(p) if p == i && matches!(edge, Exit::Switch { .. }) => i,
                    _ => n,
                });
                t
            } else {
                let Some(members) = loops.get(&to).filter(|m| m.contains(&b)) else {
                    return Err(unsupported("back edge outside its natural loop"));
                };
                t + members.len()
            };
            skip[i] = skip[i].max(until);
        }
    }
    let mut schedule = Schedule {
        ir,
        blocks,
        exit,
        order,
        pos,
        compat,
        defaults,
        nested: if nested {
            nested_bypasses(ir, order, loops, pos, compat)?
        } else {
            BTreeMap::new()
        },
        loop_end,
        direct: direct::Transfers::default(),
        carried: carried::Carries::default(),
        limit: entry_limits(ir, order, pos),
        owner,
        skip,
    };
    if nested {
        schedule.include_private_exits(loops, pos);
    }
    if direct {
        schedule.direct = direct::Transfers::derive(&schedule, loops, pos, compat, start)?;
    }
    if let Some(plan) = carry {
        schedule.carried = carried::Carries::derive(&schedule, plan, loops, pos)?;
    }
    schedule.region(out, start, n, 1, false, frontier)?;
    Ok(())
}

impl Schedule<'_> {
    /// Include an immediately adjacent, private arithmetic exit in the
    /// lexical loop. It runs once on its original edge. No lane can reach
    /// it from another position, and it only jumps forward in this parent.
    fn include_private_exits(&mut self, loops: &cfg::Loops, pos: &[usize]) {
        use crate::native_dxil::{
            graphics,
            ir::{Op, FLOAT, UINT},
            wave,
        };

        let ir = self.ir;
        if loops.len() < 2
            || ir.disable_optimizations
            || (!wave::is_compute(ir) && (!self.compat || graphics::uses_derivatives(ir)))
            || ir.blocks.iter().any(|b| wave::call_site(b).is_some())
        {
            return;
        }
        let mut enclosing_end = vec![0; self.order.len()];
        for &h in self.order {
            let Some(body) = loops.get(&h) else { continue };
            let start = pos[h];
            let end = start + body.len();
            let outer_end = enclosing_end[start];
            for &b in body {
                enclosing_end[pos[b]] = end;
            }
            if end >= outer_end || self.loop_end[end].is_some() {
                continue;
            }
            // The owner's sentinel also excludes duplicate conditional edges.
            let Some(from) = self.owner[end].filter(|p| (start..end).contains(p)) else {
                continue;
            };
            let exit = &ir.blocks[self.order[end]];
            if !matches!(ir.blocks[self.order[from]].exit, Exit::Branch { .. })
                || !matches!(exit.exit, Exit::Jump(to) if end < pos[to] && pos[to] < outer_end)
                || !(1..=32).contains(&exit.code.len())
                || body.iter().any(|&b| {
                    ir.blocks[b].code.iter().any(|i| {
                        matches!(
                            i.op,
                            Op::Dx {
                                opcode: 80 | 244..=246,
                                ..
                            }
                        )
                    })
                })
                || !exit.code.iter().all(|i| {
                    matches!(i.result.and_then(|v| ir.ty(v).ok()), Some(UINT | FLOAT))
                        && match i.op {
                            Op::Binary {
                                code: 0..=2 | 10..=12,
                                ..
                            }
                            | Op::Cast(5) => true,
                            Op::Binary { code: 7 | 8, .. } => {
                                ir.uint(i.args[1]).is_ok_and(|bits| bits < 32)
                            }
                            _ => false,
                        }
                })
            {
                continue;
            }
            // Keep each back edge pending over the extra block, including
            // when a depth-limited schedule still needs a selector guard.
            self.loop_end[start] = Some(end + 1);
            for &b in body {
                if ir.blocks[b].exit.targets().contains(&h) {
                    let last = &mut self.skip[pos[b]];
                    *last = (*last).max(end + 1);
                }
            }
        }
    }

    /// A nonzero initial frontier guards external entries. Return the farthest
    /// destination that a lane can carry out of this interval. Every call
    /// consumes disjoint children, so no block or edge code is duplicated.
    fn region(
        &self,
        out: &mut String,
        start: usize,
        end: usize,
        depth: usize,
        inside_header: bool,
        mut skip: usize,
    ) -> Result<usize> {
        let mut i = start;
        while i < end {
            let b = self.order[i];
            let upper = end.min(self.limit[i]);
            let header = self.loop_end[i].filter(|_| !inside_header || i != start);
            let mut next = header.unwrap_or(i + 1);
            if next > upper {
                return Err(invalid("external edge enters a scheduled loop body"));
            }
            let guard = i < skip;
            if guard {
                indented(out, &format!("if (block_id == {b}u) {{"), depth);
            } else {
                indented(out, "{", depth);
            }
            if guard && depth < MAX_DEPTH && upper > next {
                // An earlier edge can skip this entire interval, but can
                // never enter it in the middle. Start a local frontier.
                skip = skip.max(self.region(out, i, upper, depth + 1, false, 0)?);
                next = upper;
            } else if header.is_some() {
                if let Some((cond, continue_on_true, exit_b)) =
                    self.single_block_do_while(b, i, next)
                {
                    let cond_expr = crate::native_dxil::emit::value(self.ir, cond)?;
                    let mut phi_copy = String::new();
                    super::super::copy_values(&mut phi_copy, self.ir, b, b)?;
                    indented(out, "bool pf_cont;", depth + 1);
                    indented(out, "do {", depth + 1);
                    indented(out, &self.blocks[b], depth + 2);
                    indented(
                        out,
                        &format!(
                            "pf_cont = {}{cond_expr};",
                            if continue_on_true { "" } else { "!" }
                        ),
                        depth + 2,
                    );
                    if !phi_copy.is_empty() {
                        indented(out, &phi_copy, depth + 2);
                    }
                    indented(out, "} while (pf_cont);", depth + 1);
                    indented(out, &format!("block_id = {exit_b}u;"), depth + 1);
                    skip = skip.max(self.skip[i]);
                } else {
                    let direct =
                        self.direct.headers.contains(&b) || self.carried.exits.contains_key(&b);
                    indented(out, if direct { "for (;;) {" } else { "do {" }, depth + 1);
                    skip = skip.max(self.region(out, i, next, depth + 2, true, 0)?);
                    if direct {
                        indented(out, "}", depth + 1);
                        self.carried.finish(out, self.ir, b, depth + 1)?;
                    } else {
                        indented(out, &format!("}} while (block_id == {b}u);"), depth + 1);
                    }
                }
            } else {
                // Keep the outer guard, including on a bypass. The entire
                // interval has just one way out and no interior entry.
                if let Some((p, n)) = self.ir.sample_joins.priorities.get(&b).and_then(|p| {
                    let n = p.span(&self.order[i..])?;
                    (self.defaults.is_none()
                        && i + n <= upper
                        && self.loop_end[i + 1..i + n].iter().all(Option::is_none)
                        && p.members().all(|m| self.ir.null_regions.get(m).is_none()))
                    .then_some((p, n))
                }) {
                    indented(out, &self.blocks[b], depth + 1);
                    p.select(out, self.ir, self.blocks, depth + 1)?;
                    indented(out, &format!("block_id = {}u;", p.to), depth + 1);
                    i += n;
                    skip = skip.max(i);
                    indented(out, "}", depth);
                    continue;
                }
                // A single incoming arm is also the unique entry for
                // everything up to the next pending forward destination.
                // The enclosing limit keeps exits and latches outside.
                let mut arms = BTreeMap::new();
                while depth < MAX_DEPTH && next < upper && self.owner[next] == Some(i) {
                    let last = upper.min(self.limit[next]);
                    arms.insert(self.order[next], (next, last));
                    next = last;
                }
                skip = skip.max(self.skip[i]);
                indented(out, &self.blocks[b], depth + 1);
                let seed = self
                    .defaults
                    .and_then(|m| m.get(&b).copied())
                    .map(Seed::Literal)
                    .or_else(|| self.nested.get(&b).copied().map(Seed::Nested))
                    .or_else(|| self.carried.exits.get(&b).copied().map(Seed::Carried));
                if !self.carried.latch(out, self.ir, b, depth + 1)? {
                    transfer_with(out, self.ir, b, self.exit, depth + 1, seed, |s, to, d| {
                        if let Some((a, z)) = arms.remove(&to) {
                            skip = skip.max(self.region(s, a, z, d, false, 0)?);
                        } else if let Some(action) = self.direct.edges.get(&(b, to)) {
                            // transfer_with has already performed the original
                            // simultaneous copies and installed the destination.
                            indented(s, action, d);
                        }
                        Ok(())
                    })?;
                }
                if !arms.is_empty() {
                    return Err(invalid("scheduled branch without an incoming transfer"));
                }
                if let Some(region) = self.ir.null_regions.get(b) {
                    region.finish(out, depth + 1, true);
                }
            }
            indented(out, "}", depth);
            i = next;
        }
        Ok(skip)
    }

    /// Detect a single-block natural self-loop eligible for a flat `do { ... } while (pf_cont);`
    /// so Metal/AGX sees a single-latch loop (preserving SCEV and avoiding a multi-path phi join).
    /// Only fires in `compat` when `exit_b` has no PHIs and none of `b`'s PHI results are live
    /// outside `b` (so updating them unconditionally before checking `pf_cont` cannot clobber a
    /// post-loop reader).
    fn single_block_do_while(
        &self,
        b: usize,
        i: usize,
        next: usize,
    ) -> Option<(crate::native_dxil::ir::Id, bool, usize)> {
        use crate::native_dxil::ir::Op;
        if !self.compat
            || next != i + 1
            || !self.direct.headers.contains(&b)
            || self.carried.exits.contains_key(&b)
            || self.ir.null_regions.get(b).is_some()
            || self.ir.sample_joins.skip_arm(b)
            || self.ir.sample_joins.priorities.contains_key(&b)
        {
            return None;
        }
        let Exit::Branch { cond, yes, no } = self.ir.blocks[b].exit else {
            return None;
        };
        let (continue_on_true, exit_b) = if yes == b && self.pos[no] >= next {
            (true, no)
        } else if no == b && self.pos[yes] >= next {
            (false, yes)
        } else {
            return None;
        };
        if self.ir.blocks[exit_b]
            .code
            .iter()
            .any(|inst| matches!(inst.op, Op::Phi(_)))
        {
            return None;
        }
        let phi_ids: Vec<_> = self.ir.blocks[b]
            .code
            .iter()
            .take_while(|inst| matches!(inst.op, Op::Phi(_)))
            .filter_map(|inst| inst.result)
            .collect();
        if !phi_ids.is_empty() {
            for (other, block) in self.ir.blocks.iter().enumerate() {
                if other == b {
                    continue;
                }
                if block
                    .code
                    .iter()
                    .any(|inst| inst.args.iter().any(|a| phi_ids.contains(a)))
                {
                    return None;
                }
                match &block.exit {
                    Exit::Branch { cond, .. } if phi_ids.contains(cond) => return None,
                    Exit::Switch { selector, .. } if phi_ids.contains(selector) => return None,
                    _ => {}
                }
            }
        }
        Some((cond, continue_on_true, exit_b))
    }
}
