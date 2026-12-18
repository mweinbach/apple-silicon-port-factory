//! Keep a natural loop together even when DFS interleaves its exits with
//! its body. Each guard runs once per enclosing source iteration, after
//! all its forward predecessors. A lane leaving a loop carries its exact
//! destination through the remaining guards and rejoins outside the loop.
use super::{cfg, indented, transfer, Regions, Result, Shader};
use crate::native_dxil::{graphics, unsupported, wave};
use std::collections::BTreeSet;

mod branches;
mod loop_defaults;
pub(super) use loop_defaults::literal_pairs;
mod read_loops;
pub(in crate::native_dxil) use read_loops::QuadReadLoops;

fn single_latch_and_exit(ir: &Shader, h: usize, members: &BTreeSet<usize>) -> bool {
    let mut latches = 0;
    let mut exits = 0;
    for &b in members {
        for to in ir.blocks[b].exit.targets() {
            latches += usize::from(to == h);
            exits += usize::from(!members.contains(&to));
        }
    }
    latches == 1 && exits == 1
}

pub(super) fn check_loop_masks(
    ir: &Shader,
    loops: &cfg::Loops,
    joins: &[Option<usize>],
) -> Result<()> {
    let regions = loops.iter().map(|(&h, members)| {
        // In a simple natural loop each lane can enter only at the header.
        // Removing the one back edge leaves a DAG. The schedule below visits
        // every forward destination after *all* its incoming edges in this
        // iteration, with precisely their union as its active mask. The one
        // break leaves no side exit to defer past another iteration. Neither
        // flat sweeps nor interleaved RPO intervals have this property.
        let simple = wave::is_compute(ir)
            && members.iter().all(|&b| b == h || !loops.contains_key(&b))
            && single_latch_and_exit(ir, h, members);
        (h, move |b| members.contains(&b), simple)
    });
    super::check_exit_masks(ir, joins, regions)
}

/// Group each loop at its header, keeping siblings in reverse postorder.
/// A forward edge between siblings still goes forward. It can only enter
/// another loop at its header, which came after the source in that order.
fn schedule(order: &[usize], loops: &cfg::Loops, count: usize) -> Vec<usize> {
    let mut parent = vec![count; count];
    for &h in order {
        if let Some(members) = loops.get(&h) {
            for &b in members {
                if b != h {
                    // Outer headers precede inner ones. The last wins.
                    parent[b] = h;
                }
            }
        }
    }
    let mut children = vec![Vec::new(); count + 1];
    for &b in order.iter().rev() {
        children[parent[b]].push(b);
    }
    let mut pending = std::mem::take(&mut children[count]);
    let mut result = Vec::with_capacity(order.len());
    while let Some(b) = pending.pop() {
        result.push(b);
        pending.append(&mut children[b]);
    }
    result
}

/// Only the collective itself runs outside the source block mask. Keep
/// the ordinary instructions on either side in their original order.
pub(in super::super) fn flush_active(out: &mut String, body: &mut String) {
    if !body.is_empty() {
        out.push_str("if (pf_live) {\n");
        indented(out, body, 1);
        out.push_str("}\n");
        body.clear();
    }
}

/// Guarding each block separately can make Metal carry hundreds of
/// iteration-local values around the back edge. Use real branches when
/// the entire nest can run independently per lane. Keep the quad schedule
/// around every derivative, including implicit samples in nested loops.
fn lane_loop(
    ir: &Shader,
    blocks: &[String],
    joins: &[Option<usize>],
    loops: &cfg::Loops,
    head: usize,
) -> Option<(String, usize)> {
    let members = &loops[&head];
    if members.iter().any(|&b| {
        let block = &ir.blocks[b];
        block.code.iter().any(graphics::derivative) || wave::call_site(block).is_some()
    }) {
        return None;
    }
    let nested = members.iter().filter_map(|h| loops.get_key_value(h));
    let mut regions = Regions::new(ir, blocks, "block_id = ~0u;", joins, nested)?;
    let exit = regions.loops[&head];
    regions.region(head, exit, None, 0)?;
    (regions.emitted == *members).then_some((regions.text, exit))
}

pub(in super::super) struct MaskedSchedule {
    order: Vec<usize>,
    loops: cfg::Loops,
    joins: Vec<Option<usize>>,
}

/// Every scheduled block here still executes its original transfers and
/// phi copies. Only a mask known to be true for every lane can be omitted.
#[derive(Default)]
pub(in crate::native_dxil) struct FragmentTail {
    pub(in crate::native_dxil) blocks: BTreeSet<usize>,
    pub(in crate::native_dxil) required: BTreeSet<usize>,
    pub(in crate::native_dxil) defaults: std::collections::BTreeMap<usize, usize>,
}

impl MaskedSchedule {
    /// Record joins reached by every lane that completes the preceding
    /// schedule. Forward targets include bypasses and every loop exit.
    /// Back edges finish inside the enclosing lexical loop. Never apply
    /// this reasoning to its header, parked lanes or body. A source
    /// return parks a lane permanently, including across the tail cut.
    pub(in super::super) fn mandatory_joins(&self, ir: &Shader) -> BTreeSet<usize> {
        let mut positions = vec![0; self.order.len()];
        for (i, &b) in self.order.iter().enumerate() {
            positions[b] = i;
        }
        let mut required = BTreeSet::new();
        let mut until = 0;
        let mut end = 0;
        for (i, &b) in self.order.iter().enumerate() {
            if let Some(members) = self.loops.get(&b) {
                end = end.max(i + members.len());
            }
            if i != 0 && i >= end && i >= until {
                required.insert(b);
            }
            let exit = &ir.blocks[b].exit;
            if matches!(exit, crate::native_dxil::ir::Exit::Return) {
                break;
            }
            for to in exit.targets() {
                until = until.max(positions[to]);
            }
        }
        required
    }

    /// A fragment vote may still consume helper lanes through the final
    /// derivative's complete outer nest. After that point every indexed
    /// access uses the ordinary per-lane fault path. Keep the prefix in
    /// exactly its original order, including bypasses and parked returns.
    pub(in super::super) fn fragment_tail(&self, ir: &Shader) -> Option<(usize, BTreeSet<usize>)> {
        if !branches::bounded(&self.loops, self.order.len()) {
            return None;
        }
        let last = self
            .order
            .iter()
            .rposition(|&b| ir.blocks[b].code.iter().any(graphics::derivative))?;
        let mut cut = last + 1;
        for (pos, b) in self.order[..=last].iter().enumerate() {
            if let Some(members) = self.loops.get(b) {
                cut = cut.max(pos + members.len());
            }
        }
        let suffix = &self.order[cut..];
        // Prefer the old guards for short straight-line tails.
        if !suffix.iter().any(|b| self.loops.contains_key(b)) {
            return None;
        }
        Some((suffix[0], suffix.iter().copied().collect()))
    }

    /// Results evaluated while a later derivative can still consume a
    /// neighbor. Use the actual masked order, including parked paths.
    /// If the last site is in a loop, retain helpers through its entire
    /// outer nest because a different lane can start another iteration.
    pub(in super::super) fn before_last_gradient(&self, ir: &Shader) -> BTreeSet<usize> {
        let Some((last, site)) = self.order.iter().rev().find_map(|&b| {
            ir.blocks[b]
                .code
                .iter()
                .rposition(graphics::derivative)
                .map(|i| (b, i))
        }) else {
            return BTreeSet::new();
        };
        let outer = self
            .loops
            .values()
            .filter(|m| m.contains(&last))
            .max_by_key(|m| m.len());
        let mut ids = BTreeSet::new();
        let mut passed = false;
        for &b in &self.order {
            if passed && !outer.is_some_and(|m| m.contains(&b)) {
                break;
            }
            let code = &ir.blocks[b].code;
            let end = if b == last && outer.is_none() {
                site
            } else {
                code.len()
            };
            ids.extend(code[..end].iter().filter_map(|i| i.result));
            passed |= b == last;
        }
        ids
    }
}

pub(in super::super) fn masked_schedule(ir: &Shader) -> Result<MaskedSchedule> {
    let order = cfg::order(&ir.blocks)?;
    let pred = cfg::predecessors(&ir.blocks)?;
    let loops = cfg::natural_loops(&ir.blocks, &order, &pred)
        .ok_or_else(|| unsupported("masked operations require reducible, bounded loop nesting"))?;
    let joins = cfg::joins(&ir.blocks, &pred);
    if wave::is_compute(ir) && loops.iter().all(|(&h, m)| single_latch_and_exit(ir, h, m)) {
        // Only this schedule keeps *all* lanes at each lexical iteration
        // until the last active lane leaves. Collapse each inner loop to
        // its one exit, from the leaves up. No forward block can run twice
        // in the same enclosing iteration or mix different iterations.
        // Still prove every wave site on a path from an exit to its join.
        let regions = loops
            .iter()
            .map(|(&h, m)| (h, move |b| m.contains(&b), true));
        super::check_exit_masks(ir, &joins, regions)?;
    } else {
        check_loop_masks(ir, &loops, &joins)?;
    }
    Ok(MaskedSchedule {
        order: schedule(&order, &loops, ir.blocks.len()),
        loops,
        joins,
    })
}

/// Every lane follows the same lexical loops until the last member of
/// its collective leaves. A parked lane retains its destination (or the
/// return sentinel) and can still supply pixel inputs or vote on a fault.
/// Only live lanes execute source transfers, including simultaneous phis.
pub(in super::super) fn write_masked(
    out: &mut String,
    ir: &Shader,
    blocks: &[String],
    exit: &str,
    vote: Option<crate::native_dxil::indexed::Vote>,
    tail: &FragmentTail,
    read_loops: &QuadReadLoops,
) -> Result<()> {
    let schedule = masked_schedule(ir)?;
    if !tail.defaults.is_empty() && tail.defaults != schedule.loop_defaults(ir, &tail.blocks) {
        return Err(super::invalid("changed nested loop bypass"));
    }
    let MaskedSchedule {
        order,
        loops,
        joins,
    } = schedule;
    let mut ends = Vec::new();
    indented(out, "uint block_id = 0u;", 1);
    let mut i = 0;
    while let Some(&b) = order.get(i) {
        if tail.blocks.contains(&b) {
            if !ends.is_empty()
                || vote != Some(crate::native_dxil::indexed::Vote::Quad)
                || tail.blocks.len() != order.len() - i
                || order[i..].iter().any(|block| !tail.blocks.contains(block))
            {
                return Err(super::invalid("invalid fragment schedule boundary"));
            }
            let mut pos = vec![0; blocks.len()];
            for (j, &block) in order.iter().enumerate() {
                pos[block] = j;
            }
            // Even a lane skipping the first tail block must arrive by
            // the first mandatory join. With no proof keep every guard.
            let frontier = order[i..]
                .iter()
                .position(|b| tail.required.contains(b))
                .map_or(order.len(), |j| i + j);
            branches::write(
                out,
                ir,
                blocks,
                branches::Entry::Tail {
                    start: i,
                    frontier,
                    defaults: &tail.defaults,
                },
                &order,
                &loops,
                &pos,
            )?;
            break;
        }
        let mut next = i + 1;
        let mut local = None;
        if let Some(members) = loops.get(&b) {
            if read_loops.contains(b) {
                if !ends.is_empty() || vote != Some(crate::native_dxil::indexed::Vote::Quad) {
                    return Err(super::invalid("invalid quad loop boundary"));
                }
                read_loops.write(out, ir, blocks, &joins, &loops, b)?;
                i += members.len();
                continue;
            }
            // A compute guard may insert a collective even at an ordinary
            // buffer load. Keep its lexical loop and every parked voter.
            if vote.is_none() {
                local = lane_loop(ir, blocks, &joins, &loops, b);
            }
            if local.is_some() {
                next = i + members.len();
            } else {
                let test = format!("block_id == {b}u");
                let running = match vote {
                    Some(v) => v.any(&test),
                    None => format!("quad_any({test})"),
                };
                indented(out, &format!("while ({running}) {{"), 1 + ends.len());
                ends.push(i + members.len());
            }
        }
        let depth = 1 + ends.len();
        indented(out, "{", depth);
        if tail.required.contains(&b) {
            indented(out, "const bool pf_live = true;", depth + 1);
        } else {
            indented(
                out,
                &format!("const bool pf_live = block_id == {b}u;"),
                depth + 1,
            );
        }
        if local.is_none() {
            indented(out, &blocks[b], depth + 1);
        }
        indented(out, "if (pf_live) {", depth + 1);
        if let Some((body, to)) = local {
            // The header is the only entry. Its guard stays true inside
            // the nest, where structured branches select the exact blocks.
            // Bypassing lanes keep their destination until reconvergence.
            indented(out, &body, depth + 2);
            indented(out, &format!("block_id = {to}u;"), depth + 2);
        } else {
            transfer(out, ir, b, "block_id = ~0u;", depth + 2)?;
        }
        indented(out, "}", depth + 1);
        indented(out, "}", depth);
        i = next;
        while ends.last() == Some(&i) {
            ends.pop();
            indented(out, "}", 1 + ends.len());
        }
    }
    indented(out, exit, 1);
    Ok(())
}

/// At position i the smallest still-pending forward destination beyond i
/// is the first possible entry from outside the range beginning here.
/// A lane that bypasses i therefore cannot visit anything before that
/// boundary. Back edges have a separate lifetime in the enclosing loop.
fn entry_limits(ir: &Shader, order: &[usize], pos: &[usize]) -> Vec<usize> {
    let mut pending = BTreeSet::new();
    let mut limits = Vec::with_capacity(order.len());
    for (i, &b) in order.iter().enumerate() {
        pending.remove(&i);
        limits.push(pending.first().copied().unwrap_or(order.len()));
        for to in ir.blocks[b].exit.targets() {
            if pos[to] > i {
                pending.insert(pos[to]);
            }
        }
    }
    limits
}

/// Keep an acyclic compute prefix through the last wave instruction in
/// its original selector order. Only a later, entirely lane-independent
/// suffix can use the branch writer. No path from a loop (including a
/// break, continue or side exit) may return to an earlier voter.
pub(super) fn wave_prefix(
    ir: &Shader,
    order: &[usize],
    loops: &cfg::Loops,
    compat_fast: bool,
) -> Option<usize> {
    if (!wave::is_compute(ir) && !compat_fast)
        || loops.is_empty()
        || !branches::bounded(loops, ir.blocks.len())
    {
        return None;
    }
    let start = order
        .iter()
        .rposition(|&b| wave::call_site(&ir.blocks[b]).is_some())?
        + 1;
    // natural_loops proved that every backward edge in this order
    // targets a dominating loop header. Hence the prefix is acyclic,
    // no later block can enter it, and schedule() leaves it unchanged.
    if order[..start].iter().any(|b| loops.contains_key(b)) {
        return None;
    }
    Some(start)
}

/// A split rendezvous is a distinct schedule, never an optional group.
pub(super) enum GuardMode {
    Separate,
    Group,
    Branches,
    NestedBranches,
    DirectExits,
    CompatDirectExits,
    AfterWave(usize),
    CompatAfterWave(usize),
    Split(super::Split),
    CompatSplit(super::Split),
}

struct Guard {
    end: usize,
    loop_depth: usize,
    outer_skip: usize,
}

pub(super) fn write(
    out: &mut String,
    ir: &Shader,
    blocks: &[String],
    exit: &str,
    order: &[usize],
    loops: &cfg::Loops,
    joins: &[Option<usize>],
    mode: GuardMode,
    carry: Option<&crate::native_dxil::bindings::Plan>,
) -> Result<()> {
    let order = schedule(order, loops, blocks.len());
    let mut pos = vec![0; blocks.len()];
    for (i, &b) in order.iter().enumerate() {
        pos[b] = i;
    }
    indented(out, "uint block_id = 0u;", 1);
    let mut active = Vec::<(usize, usize)>::new();
    // A split rendezvous has two guards around a common barrier. Keep
    // those guards and all helper-lane schedules exactly as planned.
    let (limits, split, compat_split) = match mode {
        GuardMode::Separate => (None, None, false),
        GuardMode::AfterWave(_)
        | GuardMode::CompatAfterWave(_)
        | GuardMode::Branches
        | GuardMode::NestedBranches
        | GuardMode::DirectExits
        | GuardMode::CompatDirectExits
            if branches::bounded(loops, blocks.len()) =>
        {
            let nested = matches!(
                mode,
                GuardMode::NestedBranches | GuardMode::DirectExits | GuardMode::CompatDirectExits
            );
            let direct = matches!(
                mode,
                GuardMode::DirectExits
                    | GuardMode::CompatDirectExits
                    | GuardMode::CompatAfterWave(_)
            );
            let compat = matches!(
                mode,
                GuardMode::CompatDirectExits | GuardMode::CompatAfterWave(_)
            );
            let start = match mode {
                GuardMode::AfterWave(n) | GuardMode::CompatAfterWave(n) => {
                    for &b in &order[..n] {
                        super::selector_block(out, ir, blocks, b, exit, 1)?;
                    }
                    n
                }
                _ => 0,
            };
            branches::write(
                out,
                ir,
                blocks,
                branches::Entry::Start {
                    start,
                    exit,
                    nested,
                    direct,
                    compat,
                    carry,
                },
                &order,
                loops,
                &pos,
            )?;
            indented(out, "__builtin_unreachable();", 1);
            return Ok(());
        }
        GuardMode::AfterWave(_) | GuardMode::CompatAfterWave(_) => {
            return Err(super::invalid("unbounded wave tail"))
        }
        GuardMode::Group
        | GuardMode::Branches
        | GuardMode::NestedBranches
        | GuardMode::DirectExits
        | GuardMode::CompatDirectExits => (Some(entry_limits(ir, &order, &pos)), None, false),
        GuardMode::Split(site) => (None, Some(site), false),
        GuardMode::CompatSplit(site) => (None, Some(site), true),
    };
    let mut guards = Vec::<Guard>::new();
    // At a mandatory join every lane still in the function is transferring
    // here. Emit the block unconditionally, including any synchronization.
    let mut skip_until = 0;
    let mut i = 0;
    while let Some(&b) = order.get(i) {
        let mut depth = 1 + 2 * active.len() + guards.len();
        if let Some(site) = split.as_ref().filter(|site| site.block == b) {
            // Bypassing lanes carry the common return's block ID. They do
            // no memory work and copy no phis for this block. Rendezvous
            // between the prefix guard and the original suffix guard.
            if !active.is_empty() || loops.contains_key(&b) || i >= skip_until {
                return Err(super::invalid(
                    "masked rendezvous inside a loop or missing bypass guard",
                ));
            }
            indented(out, &format!("if (block_id == {b}u) {{"), depth);
            indented(out, &site.prefix, depth + 1);
            indented(out, "}", depth);
            indented(out, site.barrier.trim_start(), depth);
        }
        let header = loops.get(&b);
        if compat_split && active.is_empty() && guards.is_empty() {
            if let Some(members) = header {
                let has_split = split
                    .as_ref()
                    .is_some_and(|site| members.contains(&site.block));
                let safe = !has_split
                    && members.iter().all(|&m| {
                        let blk = &ir.blocks[m];
                        !matches!(blk.exit, crate::native_dxil::ir::Exit::Return)
                            && !blk.code.iter().any(|inst| {
                                matches!(
                                    inst.op,
                                    crate::native_dxil::ir::Op::Dx {
                                        opcode: 80 | 244 | 245 | 246,
                                        ..
                                    }
                                )
                            })
                    });
                if safe {
                    if let Some((body, to)) = lane_loop(ir, blocks, joins, loops, b) {
                        if i < skip_until {
                            indented(out, &format!("if (block_id == {b}u) {{"), depth);
                        } else {
                            indented(out, "{", depth);
                        }
                        indented(out, &body, depth + 1);
                        indented(out, &format!("block_id = {to}u;"), depth + 1);
                        indented(out, "}", depth);
                        skip_until = skip_until.max(pos[to]);
                        i += members.len();
                        continue;
                    }
                }
            }
        }
        if let Some(limits) = limits.as_ref().filter(|_| i < skip_until && depth < 32) {
            // Do not cross any enclosing lexical scope. The natural-loop
            // proof guarantees that an earlier edge cannot enter the middle
            // of a child loop, so each child fits wholly within the group.
            let mut end = limits[i];
            if let Some(outer) = guards.last() {
                end = end.min(outer.end);
            }
            if let Some(&(_, last)) = active.last() {
                end = end.min(last);
            }
            if end > i + header.map_or(1, BTreeSet::len) {
                indented(out, &format!("if (block_id == {b}u) {{"), depth);
                guards.push(Guard {
                    end,
                    loop_depth: active.len(),
                    outer_skip: skip_until,
                });
                // Only edges inside the group can skip an interior block.
                // Restore the outer frontier before considering the join.
                skip_until = i;
                depth += 1;
            }
        }
        if i < skip_until {
            indented(out, &format!("if (block_id == {b}u) {{"), depth);
        } else {
            // Scope parallel-copy temporaries even without a guard.
            indented(out, "{", depth);
        }
        if let Some(members) = header {
            indented(out, "do {", depth + 1);
            active.push((b, i + members.len()));
        }
        let body = depth + 1 + usize::from(header.is_some());
        indented(out, &blocks[b], body);
        transfer(out, ir, b, exit, body)?;
        for to in ir.blocks[b].exit.targets() {
            // A continue skips the rest of this iteration, including any
            // nested loops. A break can cross several scopes at once.
            let until = if pos[to] > i {
                pos[to]
            } else {
                let Some(&(_, end)) = active.iter().find(|&&(h, _)| h == to) else {
                    return Err(unsupported("back edge outside its natural loop"));
                };
                end
            };
            skip_until = skip_until.max(until);
        }
        if header.is_none() {
            indented(out, "}", depth);
        }
        // A group and one or more loops may end at the same position.
        // Close them from the inside out, including the single-entry guard
        // around a complete nested loop.
        loop {
            if guards
                .last()
                .is_some_and(|g| g.end == i + 1 && g.loop_depth == active.len())
            {
                skip_until = skip_until.max(guards.pop().unwrap().outer_skip);
                indented(out, "}", 1 + 2 * active.len() + guards.len());
            } else if active.last().is_some_and(|&(_, end)| end == i + 1) {
                let (h, _) = active.pop().unwrap();
                let depth = 1 + 2 * active.len() + guards.len();
                indented(out, &format!("}} while (block_id == {h}u);"), depth + 1);
                indented(out, "}", depth);
            } else {
                break;
            }
        }
        i += 1;
    }
    indented(out, "__builtin_unreachable();", 1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_dxil::ir::{Block, Data, Exit, Inst, Location, Op, Value, BOOL, UINT};

    #[test]
    fn reconstruct_only_complete_independent_nests() {
        // The outer loop has one exit. The inner loop initially leaves
        // for either 4 or 5, so both still need the guarded schedule.
        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        let mut ir = Shader {
            values: vec![Value {
                ty: BOOL,
                data: Data::Bits(1),
            }],
            blocks: [
                Exit::Jump(1),
                Exit::Jump(2),
                branch(3, 4),
                branch(2, 5),
                Exit::Jump(5),
                branch(1, 6),
                Exit::Return,
            ]
            .into_iter()
            .map(|exit| Block {
                exit,
                ..Default::default()
            })
            .collect(),
            ..Default::default()
        };
        let blocks: Vec<_> = (0..ir.blocks.len())
            .map(|b| format!("visit_{b}();"))
            .collect();
        let check = |ir: &Shader, guarded| -> Result<()> {
            let mut msl = String::new();
            write_masked(
                &mut msl,
                ir,
                &blocks,
                "return;",
                None,
                &Default::default(),
                &Default::default(),
            )?;
            for block in &blocks {
                assert_eq!(msl.matches(block).count(), 1, "{msl}");
            }
            assert_eq!(msl.matches("while (quad_any(").count(), guarded, "{msl}");
            assert_eq!(msl.matches("while (true)").count(), 2 - guarded, "{msl}");
            Ok(())
        };
        check(&ir, 2).unwrap();
        ir.blocks[3].exit = branch(2, 4);
        check(&ir, 0).unwrap();

        // A switch inside the nest defeats reconstruction after the
        // outer header has been written. No speculative text may survive.
        ir.values.push(Value {
            ty: UINT,
            data: Data::Bits(1),
        });
        ir.blocks[2].exit = Exit::Switch {
            selector: 1,
            default: 4,
            cases: vec![(1, 3)],
        };
        check(&ir, 2).unwrap();
        ir.blocks[2].exit = branch(3, 4);

        // An implicit sample in the inner loop needs both enclosing
        // masks. A wave there still fails the original convergence check.
        ir.blocks[3].code.push(Inst {
            loc: Location {
                block: 3,
                instruction: 0,
            },
            result: None,
            op: Op::Dx {
                opcode: 60,
                callee: 0,
            },
            args: vec![],
        });
        check(&ir, 2).unwrap();
        ir.blocks[3].code[0].op = Op::Dx {
            opcode: 135,
            callee: 0,
        };
        assert!(check(&ir, 0)
            .unwrap_err()
            .to_string()
            .contains("wave or quad"));
    }

    #[test]
    fn quad_prefix_ends_after_the_complete_outer_loop() {
        use crate::native_dxil::indexed::Vote;
        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        // 0 may bypass both nests. The inner derivative in the first
        // outer loop must retain both quad votes. 6 can skip to 9 and
        // 7 can return before 9, even when one lane is still looping.
        let mut ir = guarded_graph(vec![
            branch(1, 9),
            Exit::Jump(2),
            branch(3, 4),
            branch(2, 4),
            branch(1, 5),
            branch(6, 8),
            branch(7, 9),
            Exit::Return,
            branch(5, 9),
            Exit::Return,
        ]);
        let op = Inst {
            loc: Location {
                block: 3,
                instruction: 0,
            },
            result: None,
            op: Op::Dx {
                opcode: 60,
                callee: 0,
            },
            args: vec![],
        };
        ir.blocks[3].code.push(op);
        let schedule = masked_schedule(&ir).unwrap();
        let (start, tail) = schedule.fragment_tail(&ir).unwrap();
        assert_eq!(start, 5);
        assert_eq!(tail, BTreeSet::from([5, 6, 7, 8, 9]));
        let tail = FragmentTail {
            blocks: tail,
            ..Default::default()
        };
        let blocks: Vec<_> = (0..ir.blocks.len())
            .map(|b| format!("visit_{b}();"))
            .collect();
        let mut s = String::new();
        write_masked(
            &mut s,
            &ir,
            &blocks,
            "finish();",
            Some(Vote::Quad),
            &tail,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(s.matches("while (quad_any(").count(), 2, "{s}");
        assert_eq!(s.matches("while (block_id == 5u);").count(), 1, "{s}");
        assert_eq!(s.matches("finish();").count(), 1);
        for block in &blocks {
            assert_eq!(s.matches(block).count(), 1, "{s}");
        }
        assert!(s.find("if (block_id == 9u)").unwrap() < s.find("visit_9();").unwrap());
        assert_eq!(s.matches("block_id = ~0u;").count(), 2, "{s}");
        let mut broken = tail;
        broken.blocks.remove(&9);
        assert!(write_masked(
            &mut String::new(),
            &ir,
            &blocks,
            "finish();",
            Some(Vote::Quad),
            &broken,
            &Default::default()
        )
        .is_err());
        // Moving the derivative into the last loop removes the opportunity.
        let last = ir.blocks[3].code.pop().unwrap();
        ir.blocks[8].code.push(last);
        assert!(masked_schedule(&ir).unwrap().fragment_tail(&ir).is_none());
    }

    #[test]
    fn mandatory_joins_keep_bypasses_and_parked_returns() {
        use crate::native_dxil::indexed::Vote;
        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        // Lanes can skip 1 and 3. All lanes reach 2 (the last derivative)
        // and 4, but 5 can be skipped or run for a different trip count.
        let mut ir = guarded_graph(vec![
            branch(1, 2),
            Exit::Jump(2),
            branch(3, 4),
            Exit::Jump(4),
            branch(5, 6),
            branch(5, 6),
            Exit::Return,
        ]);
        ir.blocks[2].code.push(Inst {
            loc: Location {
                block: 2,
                instruction: 0,
            },
            result: None,
            op: Op::Dx {
                opcode: 60,
                callee: 0,
            },
            args: vec![],
        });
        let schedule = masked_schedule(&ir).unwrap();
        let (start, blocks) = schedule.fragment_tail(&ir).unwrap();
        assert_eq!(start, 3);
        let required = schedule.mandatory_joins(&ir);
        assert_eq!(required, BTreeSet::from([2, 4, 6]));
        let body: Vec<_> = (0..ir.blocks.len())
            .map(|i| format!("visit_{i}();"))
            .collect();
        let render = |required| {
            let mut s = String::new();
            let tail = FragmentTail {
                blocks: blocks.clone(),
                required,
                ..Default::default()
            };
            write_masked(
                &mut s,
                &ir,
                &body,
                "finish();",
                Some(Vote::Quad),
                &tail,
                &Default::default(),
            )
            .unwrap();
            for line in &body {
                assert_eq!(s.matches(line).count(), 1);
            }
            for keep in [
                "pf_live = block_id == 1u",
                "if (block_id == 3u)",
                "while (block_id == 5u);",
            ] {
                assert!(s.contains(keep), "{s}");
            }
            s
        };
        let before = render(BTreeSet::new());
        let after = render(required);
        for guard in ["pf_live = block_id == 2u", "if (block_id == 4u)"] {
            assert!(before.contains(guard), "{before}");
            assert!(!after.contains(guard), "{after}");
        }
        assert_eq!(after.matches("const bool pf_live = true;").count(), 1);

        ir.blocks[1].exit = Exit::Return;
        assert!(masked_schedule(&ir)
            .unwrap()
            .mandatory_joins(&ir)
            .is_empty());
        ir.blocks[1].exit = Exit::Jump(2);
        ir.values.push(Value {
            ty: UINT,
            data: Data::Bits(0),
        });
        ir.blocks[0].exit = Exit::Switch {
            selector: 1,
            default: 1,
            cases: vec![(0, 2), (1, 6)],
        };
        let marked = masked_schedule(&ir).unwrap().mandatory_joins(&ir);
        assert_eq!(marked, BTreeSet::from([6]));
    }

    mod direct_exits;

    fn guarded_graph(exits: Vec<Exit>) -> Shader {
        Shader {
            values: vec![Value {
                ty: BOOL,
                data: Data::Bits(1),
            }],
            blocks: exits
                .into_iter()
                .map(|exit| Block {
                    exit,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    fn render_guards(ir: &Shader, group: bool) -> String {
        render_mode(
            ir,
            if group {
                GuardMode::Group
            } else {
                GuardMode::Separate
            },
        )
    }

    fn render_mode(ir: &Shader, mode: GuardMode) -> String {
        let order = cfg::order(&ir.blocks).unwrap();
        let pred = cfg::predecessors(&ir.blocks).unwrap();
        let loops = cfg::natural_loops(&ir.blocks, &order, &pred).unwrap();
        let joins = cfg::joins(&ir.blocks, &pred);
        let blocks: Vec<_> = (0..ir.blocks.len())
            .map(|i| format!("visit_{i}();"))
            .collect();
        let mut text = String::new();
        write(
            &mut text, ir, &blocks, "return;", &order, &loops, &joins, mode, None,
        )
        .unwrap();
        assert_eq!(
            text.matches('{').count(),
            text.matches('}').count(),
            "{text}"
        );
        for block in &blocks {
            assert_eq!(text.matches(block).count(), 1, "{text}");
        }
        text
    }

    #[test]
    fn include_only_private_arithmetic_exits_in_inner_loops() {
        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        let mut ir = guarded_graph(vec![
            Exit::Jump(1),
            branch(2, 7),
            branch(3, 5),
            branch(4, 2),
            Exit::Jump(6),
            Exit::Jump(6),
            branch(1, 7),
            Exit::Return,
        ]);
        let (container, profile, _, _, module) =
            crate::native_dxil::checked_module(include_bytes!("../../fixtures/waves.dxil"), None)
                .unwrap();
        ir.wave = crate::native_dxil::decode::import(&module, &container, profile)
            .unwrap()
            .wave;
        ir.values.extend(
            [Data::Bits(7), Data::Result]
                .into_iter()
                .map(|data| Value { ty: UINT, data }),
        );
        let add = || Op::Binary { code: 0, flags: 0 };
        ir.blocks[4].code.push(Inst {
            loc: Location {
                block: 4,
                instruction: 0,
            },
            result: Some(2),
            op: add(),
            args: vec![1, 1],
        });
        let inside = |ir: &Shader| {
            let text = render_mode(ir, GuardMode::NestedBranches);
            let (before, after) = text.split_once("} while (block_id == 2u);").unwrap();
            assert!(after.contains("visit_5();"));
            assert_eq!(text.matches("block_id = 4u;").count(), 1);
            before.contains("visit_4();")
        };
        assert!(inside(&ir));
        let prior = render_mode(&ir, GuardMode::Branches);
        assert!(prior
            .split_once("} while (block_id == 2u);")
            .unwrap()
            .1
            .contains("visit_4();"));
        // Drive the inner branch to the optional-nesting bound. The
        // continuing edge 3 -> 2 must skip the adjacent private exit 4.
        for extra in [22, 23] {
            let first = ir.blocks.len();
            ir.blocks[0].exit = Exit::Jump(first);
            for k in 0..extra {
                ir.blocks.push(Block {
                    exit: Exit::Jump(if k + 1 == extra { 1 } else { first + k + 1 }),
                    ..Default::default()
                });
            }
            let text = render_mode(&ir, GuardMode::NestedBranches);
            let (body, _) = text.split_once("} while (block_id == 2u);").unwrap();
            let (_, guarded) = body.split_once("if (block_id == 4u) {").unwrap();
            assert!(guarded.trim_start().starts_with("visit_4();"), "{text}");
            ir.blocks.truncate(first);
            ir.blocks[0].exit = Exit::Jump(1);
        }
        ir.blocks[4].code[0].op = Op::Binary { code: 4, flags: 0 };
        assert!(!inside(&ir));
        ir.blocks[4].code[0].op = add();
        for opcode in [80, 111, 244, 245] {
            ir.blocks[3].code.push(Inst {
                loc: Location {
                    block: 3,
                    instruction: 0,
                },
                result: None,
                op: Op::Dx { opcode, callee: 1 },
                args: vec![1],
            });
            assert!(!inside(&ir));
            ir.blocks[3].code.clear();
        }
        ir.disable_optimizations = true;
        assert!(!inside(&ir));
        ir.disable_optimizations = false;
        ir.wave = Default::default();
        assert!(!inside(&ir));
    }

    #[test]
    fn edge_regions_follow_every_path_through_crossing_diamonds() {
        // Enumerate every DAG on six ordered blocks with a mandatory
        // successor edge to the next block and one arbitrary forward edge.
        // Interpret the actual emitted selector tests, varying the outcomes
        // of the source predicates independently for every graph.
        for mut graph in 0..120 {
            let mut exits = Vec::new();
            for i in 0..5 {
                let no = i + 1 + graph % (5 - i);
                graph /= 5 - i;
                exits.push(Exit::Branch {
                    cond: 0,
                    yes: i + 1,
                    no,
                });
            }
            exits.push(Exit::Return);
            let ir = guarded_graph(exits);
            let text = render_mode(&ir, GuardMode::Branches);
            let mut mandatory: BTreeSet<_> = (1..ir.blocks.len()).collect();
            for votes in 0..32u32 {
                let choose = |b: usize| votes & (1u32 << b) != 0;
                let mut seen = Vec::new();
                let mut stack = Vec::new();
                let mut live = true;
                let mut id = 0;
                // Source predicates below are deliberately independent of
                // the fixture's constant operand. Only the graph matters.
                for line in text.lines().map(str::trim) {
                    if line == "}" {
                        live = stack.pop().unwrap();
                    } else if line == "} else {" {
                        live = *stack.last().unwrap() && !live;
                    } else if line.ends_with('{') {
                        stack.push(live);
                        if let Some(s) = line.strip_prefix("if (block_id == ") {
                            live &= id == s.strip_suffix("u) {").unwrap().parse::<usize>().unwrap();
                        } else if line.starts_with("if (") && live {
                            live = choose(*seen.last().unwrap());
                        } else {
                            assert!(line == "{" || !live, "{line}");
                        }
                    } else if live {
                        if let Some(s) = line.strip_prefix("visit_") {
                            let b = s.strip_suffix("();").unwrap().parse::<usize>().unwrap();
                            assert_eq!(b, id, "{text}");
                            seen.push(b);
                        } else if let Some(s) = line.strip_prefix("block_id = ") {
                            id = s.strip_suffix("u;").unwrap().parse().unwrap();
                        } else if line == "return;" {
                            break;
                        } else {
                            assert_eq!(line, "uint block_id = 0u;");
                        }
                    }
                }
                let mut expected = vec![0];
                while let Exit::Branch { yes, no, .. } = ir.blocks[*expected.last().unwrap()].exit {
                    expected.push(if choose(*expected.last().unwrap()) {
                        yes
                    } else {
                        no
                    });
                }
                assert_eq!(seen, expected, "{text}");
                mandatory.retain(|b| expected.contains(b));
            }
            assert_eq!(
                masked_schedule(&ir).unwrap().mandatory_joins(&ir),
                mandatory
            );
        }
    }

    #[test]
    fn switch_labels_share_one_edge_and_a_phi_copy_before_its_body() {
        let mut ir = guarded_graph(vec![
            Exit::Switch {
                selector: 1,
                default: 2,
                cases: vec![(1, 1), (2, 2), (3, 2)],
            },
            Exit::Jump(3),
            Exit::Jump(3),
            Exit::Return,
        ]);
        ir.values.push(Value {
            ty: UINT,
            data: Data::Bits(11),
        });
        ir.blocks[2].code.push(Inst {
            loc: Location {
                block: 2,
                instruction: 0,
            },
            result: Some(2),
            op: Op::Phi(vec![0]),
            args: vec![1],
        });
        let text = render_mode(&ir, GuardMode::Branches);
        assert_eq!(text.matches("block_id = 2u;").count(), 1, "{text}");
        assert_eq!(text.matches("const auto next2 = ").count(), 1, "{text}");
        let (_, arm) = text.split_once("default:").unwrap();
        let (body, tail) = arm.split_once("break;").unwrap();
        let mut last = 0;
        for token in [
            "v2 = next2;",
            "block_id = 2u;",
            "visit_2();",
            "block_id = 3u;",
        ] {
            let p = body.find(token).unwrap_or_else(|| panic!("{text}"));
            assert!(last < p, "{text}");
            last = p;
        }
        assert!(tail.contains("visit_3();"));
        assert!(!text.contains("if (block_id =="), "{text}");
    }

    #[test]
    fn branches_bound_optional_nesting_and_fall_back_for_deep_loops() {
        let mut chain: Vec<_> = (1..256).map(Exit::Jump).collect();
        chain.push(Exit::Return);
        let text = render_mode(&guarded_graph(chain), GuardMode::Branches);
        assert!(text.lines().all(|l| l.len() - l.trim_start().len() <= 70));
        let mut exits: Vec<_> = (1..=24).map(Exit::Jump).collect();
        for i in 0..24 {
            exits.push(Exit::Branch {
                cond: 0,
                yes: 23 - i,
                no: 25 + i,
            });
        }
        exits.push(Exit::Return);
        let ir = guarded_graph(exits);
        let expected = render_mode(&ir, GuardMode::Group);
        assert_eq!(expected.matches("do {").count(), 24);
        assert_eq!(render_mode(&ir, GuardMode::Branches), expected);
        assert_eq!(render_mode(&ir, GuardMode::NestedBranches), expected);
    }

    #[test]
    fn branches_leave_multiple_exit_loops_at_their_original_frontier() {
        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        let ir = guarded_graph(vec![
            branch(1, 7),
            branch(2, 6),
            branch(3, 6),
            branch(4, 5),
            Exit::Jump(3),
            branch(1, 7),
            Exit::Jump(7),
            Exit::Return,
        ]);
        let text = render_mode(&ir, GuardMode::Branches);
        let transfers = |s: &str| {
            let mut items: Vec<_> = s
                .lines()
                .map(str::trim)
                .filter(|l| l.starts_with("block_id = ") || l.starts_with("} while"))
                .map(str::to_owned)
                .collect();
            items.sort();
            items
        };
        assert_eq!(transfers(&text), transfers(&render_guards(&ir, false)));
        assert_eq!(text.matches("do {").count(), 2);
        let (_, after_inner) = text.split_once("} while (block_id == 3u);").unwrap();
        let (_, after_outer) = after_inner.split_once("} while (block_id == 1u);").unwrap();
        assert!(after_outer.contains("if (block_id == 6u)"), "{text}");
        assert!(after_outer.contains("visit_7();"), "{text}");
    }

    #[test]
    fn nested_bypasses_move_only_fully_defined_dominated_snapshots() {
        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        let mut ir = guarded_graph(vec![
            Exit::Jump(1),
            branch(2, 8),
            branch(6, 3),
            branch(4, 5),
            branch(3, 5),
            Exit::Jump(6),
            Exit::Jump(7),
            branch(1, 8),
            Exit::Return,
        ]);
        let (container, profile, _, _, module) =
            crate::native_dxil::checked_module(include_bytes!("../../fixtures/waves.dxil"), None)
                .unwrap();
        ir.wave = crate::native_dxil::decode::import(&module, &container, profile)
            .unwrap()
            .wave;
        ir.values.extend(
            [
                Data::Bits(7),
                Data::Bits(9),
                Data::Result,
                Data::Result,
                Data::Result,
                Data::Undef,
            ]
            .into_iter()
            .map(|data| Value { ty: UINT, data }),
        );
        let inst = |block, result, op, args| Inst {
            loc: Location {
                block,
                instruction: 0,
            },
            result,
            op,
            args,
        };
        ir.blocks[2].code.push(inst(
            2,
            Some(3),
            Op::Binary { code: 0, flags: 0 },
            vec![1, 2],
        ));
        ir.blocks[5]
            .code
            .push(inst(5, Some(4), Op::Phi(vec![3, 4]), vec![3, 1]));
        ir.blocks[6]
            .code
            .push(inst(6, Some(5), Op::Phi(vec![2, 5]), vec![3, 4]));
        let moved = |ir: &Shader| {
            let text = render_mode(ir, GuardMode::NestedBranches);
            let at = |b: usize, id: usize| {
                text.split_once(&format!("visit_{b}();"))
                    .unwrap()
                    .1
                    .trim_start()
                    .starts_with(&format!("const auto next{id} = v3;"))
            };
            (at(2, 5), at(3, 4))
        };
        assert_eq!(moved(&ir), (true, true));
        ir.disable_optimizations = true;
        assert_eq!(moved(&ir), (false, false));
        ir.disable_optimizations = false;
        ir.blocks[5].code[0].args[1] = 6;
        assert_eq!(moved(&ir), (false, false));
        ir.blocks[5].code[0].args[1] = 1;
        ir.blocks[8].code.push(inst(
            8,
            None,
            Op::Dx {
                opcode: 111,
                callee: 1,
            },
            vec![],
        ));
        assert_eq!(moved(&ir), (false, false));
        ir.blocks[8].code.clear();
        // The bypass at 2 can no longer initialize the join at 6.
        ir.blocks[1].exit = branch(2, 6);
        ir.blocks[6].code[0].op = Op::Phi(vec![1, 2, 5]);
        ir.blocks[6].code[0].args = vec![1, 3, 4];
        assert_eq!(moved(&ir), (false, true));
        ir.wave = Default::default();
        assert_eq!(moved(&ir), (false, false));
    }

    #[test]
    fn optional_lane_schedule_preserves_the_selector_for_observable_masks() {
        use crate::native_dxil::{bindings::Plan, emit::ControlFlow};

        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        let mut ir = guarded_graph(vec![
            branch(1, 5),
            branch(2, 4),
            branch(1, 3),
            Exit::Jump(5),
            Exit::Jump(5),
            Exit::Return,
        ]);
        let emit = |ir: &Shader, regions| {
            let mut p = Plan::new(&[], None, 0).unwrap();
            p.branch_regions = regions;
            let blocks: Vec<_> = (0..ir.blocks.len())
                .map(|i| format!("visit_{i}();"))
                .collect();
            let mut text = String::new();
            let kind = super::super::write(
                &mut text,
                ir,
                &blocks,
                "return;",
                false,
                None,
                &p,
                Default::default(),
                &mut vec![],
            )?;
            Ok::<_, crate::native_dxil::Error>((kind, text))
        };
        let (before, old) = emit(&ir, false).unwrap();
        let (after, new) = emit(&ir, true).unwrap();
        assert_eq!(before, ControlFlow::BlockSelector);
        assert_eq!(after, ControlFlow::Scoped);
        assert!(new.matches("if (block_id").count() < old.matches("if (block_id").count());
        assert!(new.contains("} while (block_id == 1u);"), "{new}");
        for b in 0..ir.blocks.len() {
            assert_eq!(new.matches(&format!("visit_{b}();")).count(), 1);
        }

        let site = |block| Inst {
            loc: Location {
                block,
                instruction: 0,
            },
            result: None,
            op: Op::Dx {
                opcode: 117,
                callee: 0,
            },
            args: vec![],
        };
        // The same graph can bypass the entire loop. A compute wave
        // in the prefix must see the same source mask on both paths.
        ir.blocks[0].code.push(site(0));
        assert_eq!(emit(&ir, false).unwrap(), emit(&ir, true).unwrap());
        let (container, profile, _, _, module) =
            crate::native_dxil::checked_module(include_bytes!("../../fixtures/waves.dxil"), None)
                .unwrap();
        ir.wave = crate::native_dxil::decode::import(&module, &container, profile)
            .unwrap()
            .wave;
        let (before, prefix) = emit(&ir, false).unwrap();
        let (after, tail) = emit(&ir, true).unwrap();
        assert_eq!(before, ControlFlow::BlockSelector);
        assert_eq!(after, ControlFlow::Scoped);
        let first = prefix.split_once("  do {").unwrap().0;
        assert!(first.contains("visit_0();"));
        assert!(tail.starts_with(first), "{tail}");
        let suffix = &tail[first.len()..];
        assert!(suffix.starts_with("  if (block_id == 1u) {"), "{suffix}");
        assert!(suffix.contains("} while (block_id == 1u);"), "{suffix}");
        assert!(tail.matches("if (block_id").count() < prefix.matches("if (block_id").count());
        for b in 0..ir.blocks.len() {
            assert_eq!(tail.matches(&format!("visit_{b}();")).count(), 1);
        }
        // Observe the merged lanes, then move the site to the earlier
        // side exit. Both acceptance and rejection must match the old path.
        ir.blocks[5].code.push(site(5));
        assert_eq!(emit(&ir, false).unwrap(), emit(&ir, true).unwrap());
        ir.blocks[0].code.clear();
        assert_eq!(emit(&ir, false).unwrap(), emit(&ir, true).unwrap());
        ir.blocks[5].code.clear();
        ir.blocks[3].code.push(site(3));
        let old = emit(&ir, false).unwrap_err().to_string();
        assert!(old.contains("wave or quad"), "{old}");
        assert_eq!(old, emit(&ir, true).unwrap_err().to_string());
    }

    #[test]
    fn limit_is_the_first_entry_from_any_earlier_block() {
        // Dense overlapping intervals, repeated targets, latches and more
        // nesting than we are prepared to expose to Metal. Check the
        // incremental frontier against every earlier edge in schedule order.
        for n in [3, 17, 67, 129] {
            let order: Vec<_> = (0..n).map(|i| 2 * i % n).collect();
            let mut pos = vec![0; n];
            for (i, &b) in order.iter().enumerate() {
                pos[b] = i;
            }
            let ir = guarded_graph(
                (0..n)
                    .map(|b| Exit::Switch {
                        selector: 0,
                        default: order[(pos[b] + 1) % n],
                        cases: vec![(1, b), (2, (b + 3) % n), (3, (b * 7) % n)],
                    })
                    .collect(),
            );
            for (i, limit) in entry_limits(&ir, &order, &pos).into_iter().enumerate() {
                let first = order[..i]
                    .iter()
                    .flat_map(|&b| ir.blocks[b].exit.targets())
                    .map(|to| pos[to])
                    .filter(|&to| to > i)
                    .min()
                    .unwrap_or(n);
                assert_eq!(limit, first);
            }
        }
    }

    #[test]
    fn crossing_join_keeps_the_external_entry_outside_the_group() {
        // Block 3 is mandatory after 1. Block 4 can also be entered
        // directly from 0, and 3 can skip it. Both guards matter there.
        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        let ir = guarded_graph(vec![
            branch(1, 4),
            branch(2, 3),
            Exit::Jump(3),
            branch(4, 5),
            Exit::Jump(5),
            Exit::Return,
        ]);
        let raw = render_guards(&ir, false);
        let grouped = render_guards(&ir, true);
        assert!(raw.contains("if (block_id == 3u)"));
        assert!(!grouped.contains("if (block_id == 3u)"));
        assert!(grouped.contains("\n  if (block_id == 1u) {"));
        assert!(grouped.contains("\n    if (block_id == 2u) {"));
        assert!(grouped.contains("\n  if (block_id == 4u) {"));
        assert_eq!(grouped.matches("block_id = 3u;").count(), 2);
        assert_eq!(grouped.matches("block_id = 4u;").count(), 2);
    }

    #[test]
    fn shared_scope_end_preserves_loop_latches_and_forward_transfers() {
        // 0 skips both loops. 2 skips a complete inner loop. The branch
        // at 5 may leave both at once. A back edge must not enter a
        // lexical guard in a different iteration.
        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        let ir = guarded_graph(vec![
            branch(1, 7),
            branch(2, 6),
            branch(3, 6),
            branch(4, 5),
            Exit::Jump(3),
            branch(1, 7),
            Exit::Jump(7),
            Exit::Return,
        ]);
        let raw = render_guards(&ir, false);
        let grouped = render_guards(&ir, true);
        let effects = |s: &str| {
            s.lines()
                .map(str::trim)
                .filter(|l| *l != "}" && *l != "{" && !l.starts_with("if (block_id =="))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(effects(&raw), effects(&grouped));
        assert_eq!(grouped.matches("do {").count(), 2);
        assert!(grouped.contains("while (block_id == 3u);"));
        assert!(grouped.contains("while (block_id == 1u);"));
        assert!(grouped.contains("if (block_id == 6u) {"), "{grouped}");
        assert!(!grouped.contains("if (block_id == 7u) {"));
        assert_ne!(raw, grouped);
    }

    #[test]
    fn an_interleaved_exit_waits_for_the_whole_loop() {
        // A lane can leave at the header via 3, or later directly to 5.
        // DFS puts 3 between the header and latch. Executing 3 on those
        // separate visits could split its derivative or subgroup mask.
        let branch = |yes, no| Exit::Branch { cond: 0, yes, no };
        let blocks: Vec<_> = [
            Exit::Jump(1),
            branch(3, 2),
            Exit::Jump(4),
            Exit::Jump(5),
            branch(1, 5),
            Exit::Return,
        ]
        .into_iter()
        .map(|exit| Block {
            exit,
            ..Default::default()
        })
        .collect();
        let order = cfg::order(&blocks).unwrap();
        let loops =
            cfg::natural_loops(&blocks, &order, &cfg::predecessors(&blocks).unwrap()).unwrap();
        assert_eq!(order, [0, 1, 3, 2, 4, 5]);
        assert_eq!(schedule(&order, &loops, blocks.len()), [0, 1, 2, 4, 3, 5]);

        // Mask test only. A count at 3 might have counted just the lanes
        // leaving on this iteration. Only 5 is a common outside join.
        let joins = cfg::joins(&blocks, &cfg::predecessors(&blocks).unwrap());
        let mut ir = Shader {
            blocks,
            ..Default::default()
        };
        let mut vote = Inst {
            loc: Location {
                block: 3,
                instruction: 0,
            },
            result: None,
            op: Op::Dx {
                opcode: 135,
                callee: 0,
            },
            args: vec![],
        };
        for b in [3, 4, 5] {
            vote.loc.block = b;
            ir.blocks[b].code.push(vote);
            let proof = check_loop_masks(&ir, &loops, &joins);
            if b == 5 {
                proof.unwrap();
            } else {
                let err = proof.unwrap_err();
                assert!(err.is_unsupported() && err.to_string().contains(&format!("block {b}")));
            }
            vote = ir.blocks[b].code.pop().unwrap();
        }
    }
}
