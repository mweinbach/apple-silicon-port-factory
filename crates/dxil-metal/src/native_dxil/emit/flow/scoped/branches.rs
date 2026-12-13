//! Emit contiguous, single-entry parts of a checked schedule in the branch
//! that owns them. Keep the selector at every edge, including the last edge
//! of an arm. Crossing paths can still join at a later guarded block.
use super::super::{invalid, transfer_with, Exit};
use super::{cfg, entry_limits, indented, unsupported, Result, Shader};
use std::collections::BTreeMap;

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

struct Schedule<'a> {
    ir: &'a Shader,
    blocks: &'a [String],
    exit: &'a str,
    order: &'a [usize],
    defaults: Option<&'a BTreeMap<usize, usize>>,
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
    let (start, exit, frontier, defaults) = match entry {
        Entry::Start { start, exit } => {
            // A prefix can transfer to any of these forward entries.
            // Never treat the first loop as unconditional on a bypass.
            let frontier = order[..start]
                .iter()
                .flat_map(|&b| ir.blocks[b].exit.targets())
                .map(|to| pos[to])
                .max()
                .unwrap_or(0);
            (start, exit, frontier, None)
        }
        Entry::Tail {
            start,
            frontier,
            defaults,
        } => {
            if !(start..=n).contains(&frontier) {
                return Err(invalid("invalid fragment join boundary"));
            }
            (start, "block_id = ~0u;", frontier, Some(defaults))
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
    Schedule {
        ir,
        blocks,
        exit,
        order,
        defaults,
        loop_end,
        limit: entry_limits(ir, order, pos),
        owner,
        skip,
    }
    .region(out, start, n, 1, false, frontier)?;
    Ok(())
}

impl Schedule<'_> {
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
                indented(out, "do {", depth + 1);
                skip = skip.max(self.region(out, i, next, depth + 2, true, 0)?);
                indented(out, &format!("}} while (block_id == {b}u);"), depth + 1);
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
                let seed = self.defaults.and_then(|m| m.get(&b).copied());
                transfer_with(out, self.ir, b, self.exit, depth + 1, seed, |s, to, d| {
                    if let Some((a, z)) = arms.remove(&to) {
                        skip = skip.max(self.region(s, a, z, d, false, 0)?);
                    }
                    Ok(())
                })?;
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
}
