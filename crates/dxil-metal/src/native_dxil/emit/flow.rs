//! Reconstruct diamonds, switches and natural loops with a single exit. For
//! crossing regions and multiple loop exits, use a guarded block selector.
//! Both paths execute identical SSA edge copies. A wave in a repeated region
//! needs an iteration-preserving schedule. Deferred exits need a separate proof.
use super::super::cfg;
use super::{invalid, value, Exit, Op, Result, Shader};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

mod counted;
mod scoped;
pub(super) use scoped::{flush_active, masked_schedule, write_masked};
pub(in crate::native_dxil) use scoped::{FragmentTail, QuadReadLoops};

pub(super) struct Split {
    pub block: usize,
    pub prefix: String,
    pub barrier: String,
}

fn copies(out: &mut String, ir: &Shader, from: usize, to: usize) -> Result<()> {
    if ir.sample_joins.select(out, from, to) {
        return Ok(());
    }
    copy_values(out, ir, from, to)
}

pub(super) fn copy_values(out: &mut String, ir: &Shader, from: usize, to: usize) -> Result<()> {
    let mut ids = vec![];
    for i in &ir.blocks[to].code {
        let Op::Phi(pred) = &i.op else {
            break;
        };
        let index = pred
            .iter()
            .position(|&b| b == from)
            .ok_or_else(|| invalid("missing phi edge"))?;
        let id = i.result.unwrap();
        let input = i.args[index];
        if let Some(choice) = ir.refined.get(&input) {
            // Snapshot along with the other incoming operands, including on
            // back edges. A sibling may still need this destination's old bits.
            writeln!(out, "// Explicit undef for v{id} on edge {from} -> {to}.").unwrap();
            let rhs = super::literal(ir.ty(input)?, choice.bits)?;
            writeln!(out, "const auto next{id} = {rhs};").unwrap();
        } else if ir.undef(input) {
            writeln!(out, "// v{id} is unobserved on this edge (verified undef).").unwrap();
            continue;
        } else {
            let rhs = super::operand(ir, input)?;
            writeln!(out, "const auto next{id} = {rhs};").unwrap();
        }
        ids.push(id);
    }
    for id in ids {
        writeln!(out, "v{id} = next{id};").unwrap();
    }
    Ok(())
}

pub(super) fn indented(out: &mut String, body: &str, depth: usize) {
    if body.is_empty() {
        return;
    }
    if depth == 0 && !body.as_bytes().contains(&b'\r') {
        out.push_str(body);
        if !body.ends_with('\n') {
            out.push('\n');
        }
        return;
    }
    const SPACES: &str = "                                                                ";
    let long;
    let pad = if depth <= SPACES.len() / 2 {
        &SPACES[..depth * 2]
    } else {
        long = "  ".repeat(depth);
        &long
    };
    out.reserve(body.len() + pad.len() + 1);
    for line in body.lines() {
        out.push_str(pad);
        out.push_str(line);
        out.push('\n');
    }
}

/// Group repeated switch targets. The verifier already proved their parallel
/// copies identical, including any case that shares the default destination.
fn cases(
    s: &mut String,
    ir: &Shader,
    b: usize,
    depth: usize,
    mut arm: impl FnMut(&mut String, usize) -> Result<()>,
) -> Result<()> {
    let Exit::Switch {
        selector,
        default,
        cases,
    } = &ir.blocks[b].exit
    else {
        unreachable!()
    };
    let mut groups = BTreeMap::<usize, Vec<u32>>::new();
    groups.entry(*default).or_default();
    for &(literal, to) in cases {
        groups.entry(to).or_default().push(literal);
    }
    indented(s, &format!("switch ({}) {{", value(ir, *selector)?), depth);
    for (to, labels) in groups {
        for literal in labels {
            indented(s, &format!("case {literal}u:"), depth);
        }
        if to == *default {
            indented(s, "default:", depth);
        }
        indented(s, "{", depth);
        arm(s, to)?;
        indented(s, "break;", depth + 1);
        indented(s, "}", depth);
    }
    indented(s, "}", depth);
    Ok(())
}

fn transfer(s: &mut String, ir: &Shader, b: usize, exit: &str, depth: usize) -> Result<()> {
    transfer_with(s, ir, b, exit, depth, None, |_, _, _| Ok(()))
}

#[derive(Clone, Copy)]
enum Seed {
    Literal(usize),
    Nested(usize),
    Carried(usize),
}

/// An edge body observes the simultaneous phi copies and the new selector.
/// In a switch this runs inside the case scope, before its break.
fn transfer_with(
    s: &mut String,
    ir: &Shader,
    b: usize,
    exit: &str,
    depth: usize,
    seed: Option<Seed>,
    mut after: impl FnMut(&mut String, usize, usize) -> Result<()>,
) -> Result<()> {
    let mut edge = |s: &mut String, to: usize, depth: usize| -> Result<()> {
        let mut t = String::new();
        if matches!(seed, Some(Seed::Carried(j)) if j == to) {
            // The enclosing loop snapshots these header values on either exit.
            indented(s, "break;", depth);
            return Ok(());
        }
        if !matches!(seed, Some(Seed::Literal(j) | Seed::Nested(j)) if j == to) {
            copies(&mut t, ir, b, to)?;
        }
        writeln!(t, "block_id = {to}u;").unwrap();
        indented(s, &t, depth);
        after(s, to, depth)
    };
    match ir.blocks[b].exit {
        Exit::Return => indented(s, exit, depth),
        Exit::Jump(to) => edge(s, to, depth)?,
        Exit::Branch { cond, yes, no } => {
            if let Some(Seed::Nested(join)) = seed {
                let mut incoming = String::new();
                copy_values(&mut incoming, ir, b, join)?;
                indented(s, &incoming, depth);
            } else if let Some(Seed::Literal(join)) = seed {
                // Only the literal incoming edge moves. Leave the selector
                // and all loop-exit snapshots at their original sites.
                let pairs = scoped::literal_pairs(ir, b, join)
                    .ok_or_else(|| invalid("loop bypass values changed after verification"))?;
                for (id, input) in pairs {
                    indented(s, &format!("v{id} = {};", value(ir, input)?), depth);
                }
            }
            indented(s, &format!("if ({}) {{", value(ir, cond)?), depth);
            edge(s, yes, depth + 1)?;
            indented(s, "} else {", depth);
            edge(s, no, depth + 1)?;
            indented(s, "}", depth);
        }
        Exit::Switch { .. } => cases(s, ir, b, depth, |s, to| edge(s, to, depth + 1))?,
    }
    Ok(())
}

/// A forward transfer only needs a guard on each following block. A
/// backward transfer needs to revisit its destination. Enclose that interval
/// in a do/while testing its header, extending outer intervals until they
/// contain any crossing inner interval. Enter each interval unconditionally
/// so a forward edge into its middle works too. A jump to an outer header
/// passes through unmatched guards and leaves all inner intervals first.
///
/// This avoids an artificial loop carrying every SSA value through one giant
/// switch (particularly expensive for large acyclic graphs). Keep reporting
/// BlockSelector because subgroup convergence still needs separate proof.
fn intervals(ir: &Shader, order: &[usize]) -> (Vec<Option<usize>>, Vec<usize>) {
    let mut pos = vec![0; ir.blocks.len()];
    for (i, &b) in order.iter().enumerate() {
        pos[b] = i;
    }
    let mut end = vec![None; order.len()];
    for (i, &b) in order.iter().enumerate() {
        for to in ir.blocks[b].exit.targets() {
            if pos[to] <= i {
                end[pos[to]] = Some(i);
            }
        }
    }
    let mut nested = vec![];
    for i in (0..order.len()).rev() {
        let Some(mut last) = end[i] else { continue };
        while nested.last().is_some_and(|&(start, _)| start <= last) {
            last = last.max(nested.pop().unwrap().1);
        }
        end[i] = Some(last);
        nested.push((i, last));
    }
    (end, pos)
}

/// Keep the repeated-selector restriction through the first common join
/// outside each loop. In particular, a side exit can contain a wave call
/// *before* a source break. Deferring that block until after the loop could
/// combine lanes which took the exit on different iterations.
fn check_exit_masks<F: Fn(usize) -> bool>(
    ir: &Shader,
    joins: &[Option<usize>],
    loops: impl Iterator<Item = (usize, F, bool)>,
) -> Result<()> {
    let mut seen = vec![None; ir.blocks.len()];
    for (header, contains, iteration_preserved) in loops {
        let mut stop = joins[header];
        while let Some(b) = stop.filter(|b| *b < ir.blocks.len() && contains(*b)) {
            stop = joins[b];
        }
        let mut counted = None;
        let mut pending = vec![header];
        while let Some(b) = pending.pop() {
            if Some(b) == stop || seen[b] == Some(header) {
                continue;
            }
            seen[b] = Some(header);
            if let Some(loc) = super::wave::call_site(&ir.blocks[b]) {
                // A counted loop can lose lanes to a function return while
                // every survivor leaves on the same visit. This says nothing
                // about sites in the loop or about group rendezvous.
                let safe = if contains(b) {
                    iteration_preserved
                } else {
                    *counted.get_or_insert_with(|| counted::same_iteration(ir, header, &contains))
                };
                if !safe {
                    return Err(super::wave::unstructured(loc));
                }
            }
            pending.extend(ir.blocks[b].exit.targets());
        }
    }
    Ok(())
}

/// A selector block keeps both instructions and edge copies in the mask
/// selected by the previous transfers. The caller controls repetition.
fn selector_block(
    s: &mut String,
    ir: &Shader,
    blocks: &[String],
    b: usize,
    exit: &str,
    depth: usize,
) -> Result<()> {
    indented(s, &format!("if (block_id == {b}u) {{"), depth);
    indented(s, &blocks[b], depth + 1);
    transfer(s, ir, b, exit, depth + 1)?;
    indented(s, "}", depth);
    Ok(())
}

// Above this many repeated intervals the ordinary selector uses a flat
// sweep and cannot admit any wave. Keep that eligibility check shared.
const MAX_INTERVALS: usize = 64;

fn dispatch(
    ir: &Shader,
    blocks: &[String],
    exit: &str,
    order: &[usize],
    joins: &[Option<usize>],
) -> Result<String> {
    let (mut end, pos) = intervals(ir, order);
    // Bound lexical nesting for the Metal parser. Very large numbers of
    // loops can always use repeated flat sweeps over the guarded blocks.
    let flat = end.iter().flatten().count() > MAX_INTERVALS;
    if flat {
        end.fill(None);
    } else {
        // Multiple entries can preclude a natural loop. Use the actual
        // repeated regions in the generated program to identify exits.
        let pos = &pos;
        let loops = end.iter().enumerate().filter_map(|(first, last)| {
            let last = (*last)?;
            Some((
                order[first],
                move |b: usize| (first..=last).contains(&pos[b]),
                false,
            ))
        });
        check_exit_masks(ir, joins, loops)?;
    }
    let mut active = vec![];
    let mut s = String::from("uint block_id = 0u;\n");
    if flat {
        s.push_str("while (true) {\n");
    }
    for (i, &b) in order.iter().enumerate() {
        if let Some(last) = end[i] {
            indented(&mut s, "do {", active.len());
            active.push((b, last));
        }
        let depth = active.len();
        // A guard outside every loop runs exactly once after all possible
        // predecessors. Inside a repeated interval, separate visits can
        // split or merge active masks. A flat sweep repeats every block.
        if flat || depth != 0 {
            if let Some(loc) = super::wave::call_site(&ir.blocks[b]) {
                return Err(super::wave::unstructured(loc));
            }
        }
        selector_block(&mut s, ir, blocks, b, exit, depth)?;
        while active.last().is_some_and(|&(_, last)| last == i) {
            let (head, _) = active.pop().unwrap();
            indented(
                &mut s,
                &format!("}} while (block_id == {head}u);"),
                active.len(),
            );
        }
    }
    // A verified path either takes a real function exit or remains in a
    // source loop. This also tells Metal there is no missing graphics return.
    if flat {
        s.push_str("}\n");
    } else {
        s.push_str("__builtin_unreachable();\n");
    }
    Ok(s)
}

struct Regions<'a> {
    ir: &'a Shader,
    blocks: &'a [String],
    exit: &'a str,
    joins: &'a [Option<usize>],
    loops: BTreeMap<usize, usize>,
    // A structured fragment iteration transfers its exit to the outer
    // quad schedule. A normal loop resumes directly at its break target.
    single_step: bool,
    // A single-step loop may have proved a joint transfer for its latch.
    latch: Option<&'a (usize, String)>,
    emitted: BTreeSet<usize>,
    folded: Vec<usize>,
    gathers: Option<(&'a super::Plan, &'a [Vec<usize>])>,
    text: String,
}

impl<'a> Regions<'a> {
    /// A plain MSL while needs a common break target. Check every loop
    /// in the candidate, whether it spans the whole graph or one nest.
    fn new(
        ir: &'a Shader,
        blocks: &'a [String],
        exit: &'a str,
        joins: &'a [Option<usize>],
        members: impl IntoIterator<Item = (&'a usize, &'a BTreeSet<usize>)>,
    ) -> Option<Self> {
        let mut loops = BTreeMap::new();
        for (&h, set) in members {
            let mut exits = set
                .iter()
                .flat_map(|&b| ir.blocks[b].exit.targets())
                .filter(|n| !set.contains(n));
            let to = exits.next()?;
            if exits.any(|n| n != to) {
                return None;
            }
            loops.insert(h, to);
        }
        Some(Self {
            ir,
            blocks,
            exit,
            joins,
            loops,
            single_step: false,
            latch: None,
            emitted: BTreeSet::new(),
            folded: Vec::new(),
            gathers: None,
            text: String::new(),
        })
    }

    fn edge(
        &mut self,
        from: usize,
        to: usize,
        stop: usize,
        scope: Option<(usize, usize)>,
        depth: usize,
    ) -> Option<()> {
        let mut code = String::new();
        copies(&mut code, self.ir, from, to).ok()?;
        indented(&mut self.text, &code, depth);
        self.region(to, stop, scope, depth)
    }

    fn region(
        &mut self,
        mut b: usize,
        stop: usize,
        scope: Option<(usize, usize)>,
        depth: usize,
    ) -> Option<()> {
        if depth > 64 {
            return None;
        }
        loop {
            if let Some((head, exit)) = scope {
                if b == head {
                    indented(&mut self.text, "continue;", depth);
                    return Some(());
                }
                if b == exit {
                    if self.single_step {
                        indented(&mut self.text, &format!("block_id = {exit}u;"), depth);
                    }
                    indented(&mut self.text, "break;", depth);
                    return Some(());
                }
            }
            if b == stop || b == self.blocks.len() {
                return Some(());
            }
            if let Some(&exit) = self.loops.get(&b) {
                indented(&mut self.text, "while (true) {", depth);
                let next = self.block(b, Some((b, exit)), depth + 1)?;
                self.region(next, self.blocks.len(), Some((b, exit)), depth + 1)?;
                indented(&mut self.text, "}", depth);
                b = exit;
            } else {
                b = self.block(b, scope, depth)?;
            }
        }
    }

    fn block(&mut self, b: usize, scope: Option<(usize, usize)>, depth: usize) -> Option<usize> {
        if !self.emitted.insert(b) {
            return None;
        }
        indented(&mut self.text, &self.blocks[b], depth);
        if let Some(p) = self.ir.sample_joins.priorities.get(&b).filter(|p| {
            !self.single_step
                && self.latch.is_none()
                && self.joins[b] == Some(p.to)
                && p.members().all(|n| self.ir.null_regions.get(n).is_none())
        }) {
            for n in p.members().skip(1) {
                if !self.emitted.insert(n) {
                    return None;
                }
            }
            p.select(&mut self.text, self.ir, self.blocks, depth).ok()?;
            return Some(p.to);
        }
        if let Some(members) = self.ir.null_regions.scheduled(b) {
            // The scheduled head includes both arms and their internal
            // join. Retain the ordinary loop accounting and null exit.
            let region = self.ir.null_regions.get(b)?;
            if !self.single_step || members.iter().any(|&n| !self.emitted.insert(n)) {
                return None;
            }
            region.finish(&mut self.text, depth, false);
            return Some(region.end);
        }
        if let Some((_, updates)) = self.latch.filter(|(from, _)| *from == b) {
            indented(&mut self.text, updates, depth);
            return Some(self.blocks.len());
        }
        match self.ir.blocks[b].exit {
            Exit::Return => {
                indented(&mut self.text, self.exit, depth);
                Some(self.blocks.len())
            }
            Exit::Jump(to) => {
                let mut code = String::new();
                copies(&mut code, self.ir, b, to).ok()?;
                if !code.is_empty() {
                    indented(&mut self.text, "{", depth);
                    indented(&mut self.text, &code, depth + 1);
                    indented(&mut self.text, "}", depth);
                }
                Some(to)
            }
            Exit::Branch { cond, yes, no } => {
                let join = self.joins[b]?;
                indented(
                    &mut self.text,
                    &format!("if ({}) {{", value(self.ir, cond).ok()?),
                    depth,
                );
                self.edge(b, yes, join, scope, depth + 1)?;
                indented(&mut self.text, "} else {", depth);
                self.edge(b, no, join, scope, depth + 1)?;
                indented(&mut self.text, "}", depth);
                if let Some(region) = self.ir.null_regions.get(b) {
                    // A two-diamond interval owns its internal join. Its
                    // last join is the first instruction outside the guard.
                    if !self.single_step
                        || (join != region.end && self.block(join, scope, depth)? != region.end)
                    {
                        return None;
                    }
                    region.finish(&mut self.text, depth, false);
                    return Some(region.end);
                }
                // Both arms already transferred control if the join is a
                // back edge or the enclosing loop's break target.
                Some(if scope.is_some_and(|(h, e)| join == h || join == e) {
                    self.blocks.len()
                } else {
                    join
                })
            }
            // Within a source loop, break must refer to that loop. Use
            // the selector there instead of intercepting break in a switch.
            Exit::Switch { .. } if scope.is_none() => {
                let join = self.joins[b]?;
                if let Some(text) = self.gathers.and_then(|(plan, pred)| {
                    super::gather_runs::selected(self.ir, plan, pred, b, join, depth)
                }) {
                    let Exit::Switch { cases, .. } = &self.ir.blocks[b].exit else {
                        unreachable!()
                    };
                    if cases.iter().any(|&(_, to)| !self.emitted.insert(to)) {
                        return None;
                    }
                    self.folded.push(b);
                    self.text.push_str(&text);
                    return Some(join);
                }
                let mut text = String::new();
                cases(&mut text, self.ir, b, depth, |s, to| {
                    let start = self.text.len();
                    self.edge(b, to, join, None, depth + 1)
                        .ok_or_else(|| invalid("crossing switch arms"))?;
                    s.push_str(&self.text[start..]);
                    self.text.truncate(start);
                    Ok(())
                })
                .ok()?;
                self.text.push_str(&text);
                Some(join)
            }
            Exit::Switch { .. } => None,
        }
    }
}

pub(super) fn write(
    out: &mut String,
    ir: &Shader,
    blocks: &[String],
    exit: &str,
    convergent: bool,
    split: Option<Split>,
    plan: &super::Plan,
    declarations: super::gather_runs::Declarations,
    changes: &mut Vec<super::super::Optimization>,
) -> Result<super::ControlFlow> {
    let order = cfg::order(&ir.blocks)?;
    let pred = cfg::predecessors(&ir.blocks)?;
    let joins = cfg::joins(&ir.blocks, &pred);
    if let Some(natural) = cfg::natural_loops(&ir.blocks, &order, &pred) {
        if let Some(mut regions) =
            Regions::new(ir, blocks, exit, &joins, &natural).filter(|_| split.is_none())
        {
            if plan.gather_switch && !convergent && !plan.memory.group_sync {
                regions.gathers = Some((plan, &pred));
            }
            if regions.region(0, blocks.len(), None, 0).is_some()
                && regions.emitted.len() == order.len()
            {
                // If a later region fails we discard the entire candidate,
                // including its gather decisions. Report only committed folds.
                declarations.commit(out, ir, &regions.folded);
                for block in regions.folded {
                    changes.push(super::super::Optimization {
                        pass: "gather_switch",
                        block,
                        instruction: None,
                        value: None,
                        reason: "select a fixed descriptor for equivalent gather arms".into(),
                    });
                }
                indented(out, &regions.text, 1);
                return Ok(super::ControlFlow::Structured);
            }
        }
        let loop_wave = super::wave::is_compute(ir)
            && natural
                .values()
                .flatten()
                .any(|&b| super::wave::call_site(&ir.blocks[b]).is_some());
        // For other reducible compute shaders, replace the repeated
        // selector only when no instruction observes lane membership.
        // In particular a wave on a side exit may execute on different
        // iterations even when the loop contains no wave operation.
        let independent = plan.branch_regions
            && split.is_none()
            && ir
                .blocks
                .iter()
                .all(|b| super::wave::call_site(b).is_none());
        let after_wave = if plan.branch_regions
            && !convergent
            && !loop_wave
            && !independent
            && split.is_none()
            && natural.len() <= MAX_INTERVALS
        {
            scoped::wave_prefix(ir, &order, &natural, plan.compat_fast)
        } else {
            None
        };
        if convergent || loop_wave || independent || after_wave.is_some() {
            scoped::check_loop_masks(ir, &natural, &joins)?;
            let mode = match (split, after_wave) {
                (Some(site), _)
                    if plan.compat && plan.access.iter().all(|a| !a.guarded_index()) =>
                {
                    scoped::GuardMode::CompatSplit(site)
                }
                (Some(site), _) => scoped::GuardMode::Split(site),
                (_, Some(start))
                    if plan.compat
                        && plan.direct_loop_exits
                        && plan.memory.masked_sync.is_none()
                        && plan.access.iter().all(|a| !a.guarded_index()) =>
                {
                    scoped::GuardMode::CompatAfterWave(start)
                }
                (_, Some(start)) => scoped::GuardMode::AfterWave(start),
                _ if independent
                    && plan.direct_loop_exits
                    && plan.memory.masked_sync.is_none()
                    && plan.access.iter().all(|a| !a.guarded_index()) =>
                {
                    if plan.compat {
                        scoped::GuardMode::CompatDirectExits
                    } else {
                        scoped::GuardMode::DirectExits
                    }
                }
                _ if plan.nested_branches => scoped::GuardMode::NestedBranches,
                _ if plan.branch_regions => scoped::GuardMode::Branches,
                _ if plan.group_guards => scoped::GuardMode::Group,
                _ => scoped::GuardMode::Separate,
            };
            let carry = (independent && plan.carried_exits && plan.memory.masked_sync.is_none())
                .then_some(plan);
            scoped::write(out, ir, blocks, exit, &order, &natural, &joins, mode, carry)?;
            return Ok(super::ControlFlow::Scoped);
        }
    }
    if split.is_some() {
        return Err(invalid("masked rendezvous requires a scoped schedule"));
    }
    indented(out, &dispatch(ir, blocks, exit, &order, &joins)?, 1);
    Ok(super::ControlFlow::BlockSelector)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_dxil::ir::Block;

    #[test]
    fn indentation_preserves_line_boundaries_at_all_region_depths() {
        for depth in 0..=65 {
            for body in ["", "\n", "a", "a\n\nb", "a\r\nb\n", "\r", "x\n\n"] {
                let mut expected = String::from("prefix\n");
                let mut actual = expected.clone();
                for line in body.lines() {
                    writeln!(expected, "{}{line}", "  ".repeat(depth)).unwrap();
                }
                indented(&mut actual, body, depth);
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn crossing_intervals_and_entry_into_the_middle() {
        // Two back edges cross in this order. Either end may be reached on
        // the first sweep. Starting the inner interval only at its header
        // would incorrectly lose the transfer from block 0 directly to 3.
        let blocks = [
            Exit::Branch {
                cond: 0,
                yes: 1,
                no: 3,
            },
            Exit::Jump(2),
            Exit::Jump(3),
            Exit::Branch {
                cond: 0,
                yes: 1,
                no: 4,
            },
            Exit::Branch {
                cond: 0,
                yes: 2,
                no: 5,
            },
            Exit::Return,
        ]
        .into_iter()
        .map(|exit| Block {
            exit,
            ..Default::default()
        })
        .collect();
        let ir = Shader {
            blocks,
            ..Default::default()
        };
        assert_eq!(
            intervals(&ir, &[0, 1, 2, 3, 4, 5]).0,
            [None, Some(4), Some(4), None, None, None]
        );
        let order = cfg::order(&ir.blocks).unwrap();
        let (end, _) = intervals(&ir, &order);
        for (i, &b) in order.iter().enumerate() {
            for to in ir.blocks[b].exit.targets() {
                let j = order.iter().position(|&n| n == to).unwrap();
                assert!(j > i || end[j].is_some_and(|last| last >= i));
            }
            if let Some(last) = end[i] {
                assert!(end[i + 1..=last].iter().flatten().all(|&n| n <= last));
            }
        }
    }
}
