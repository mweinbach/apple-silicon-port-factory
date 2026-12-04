//! Reconstruct diamonds, switches and natural loops with a single exit. For
//! crossing regions and multiple loop exits, use a guarded block selector.
//! Both paths execute identical SSA edge copies. A wave call in the selector
//! must be outside every repeated interval. Group sync still needs structure.
use super::super::cfg;
use super::{invalid, value, Exit, Op, Result, Shader};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

fn copies(out: &mut String, ir: &Shader, from: usize, to: usize) -> Result<()> {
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
        if ir.undef(i.args[index]) {
            writeln!(out, "// v{id} is unobserved on this edge (verified undef).").unwrap();
            continue;
        }
        writeln!(out, "const auto next{id} = {};", value(ir, i.args[index])?).unwrap();
        ids.push(id);
    }
    for id in ids {
        writeln!(out, "v{id} = next{id};").unwrap();
    }
    Ok(())
}

fn indented(out: &mut String, body: &str, depth: usize) {
    let pad = "  ".repeat(depth);
    for line in body.lines() {
        writeln!(out, "{pad}{line}").unwrap();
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
fn intervals(ir: &Shader, order: &[usize]) -> Vec<Option<usize>> {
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
    end
}

fn dispatch(ir: &Shader, blocks: &[String], exit: &str, order: &[usize]) -> Result<String> {
    let mut end = intervals(ir, order);
    // Bound lexical nesting for the Metal parser. Very large numbers of
    // loops can always use repeated flat sweeps over the guarded blocks.
    let flat = end.iter().flatten().count() > 64;
    if flat {
        end.fill(None);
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
            super::wave::reject_repeated_selector(&ir.blocks[b])?;
        }
        indented(&mut s, &format!("if (block_id == {b}u) {{"), depth);
        indented(&mut s, &blocks[b], depth + 1);
        let edge = |s: &mut String, to: usize, depth: usize| -> Result<()> {
            let mut t = String::new();
            copies(&mut t, ir, b, to)?;
            writeln!(t, "block_id = {to}u;").unwrap();
            indented(s, &t, depth);
            Ok(())
        };
        match ir.blocks[b].exit {
            Exit::Return => indented(&mut s, exit, depth + 1),
            Exit::Jump(to) => edge(&mut s, to, depth + 1)?,
            Exit::Branch { cond, yes, no } => {
                indented(&mut s, &format!("if ({}) {{", value(ir, cond)?), depth + 1);
                edge(&mut s, yes, depth + 2)?;
                indented(&mut s, "} else {", depth + 1);
                edge(&mut s, no, depth + 2)?;
                indented(&mut s, "}", depth + 1);
            }
            Exit::Switch { .. } => cases(&mut s, ir, b, depth + 1, |s, to| edge(s, to, depth + 2))?,
        }
        indented(&mut s, "}", depth);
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

/// Postdominators are dominators of the reversed graph with a common exit.
pub(in super::super) fn joins(ir: &Shader, pred: &[Vec<usize>]) -> Vec<Option<usize>> {
    let end = ir.blocks.len();
    let mut incoming: Vec<_> = ir
        .blocks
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
                ir.blocks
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
    cfg::dominators(&order, &incoming)
}

/// Collect natural loops by following predecessors of each back edge up to
/// its dominating header. A common break target allows a plain MSL while.
fn loops(ir: &Shader, order: &[usize], pred: &[Vec<usize>]) -> Option<BTreeMap<usize, usize>> {
    let parent = cfg::dominators(order, pred);
    let mut members = BTreeMap::<usize, BTreeSet<usize>>::new();
    for &b in order {
        for h in ir.blocks[b].exit.targets() {
            if !cfg::dominates(&parent, h, b) {
                continue;
            }
            let set = members.entry(h).or_default();
            set.insert(h);
            let mut stack = vec![b];
            while let Some(n) = stack.pop() {
                if set.insert(n) {
                    stack.extend(pred[n].iter().copied().filter(|&p| parent[p].is_some()));
                }
            }
        }
    }
    let mut result = BTreeMap::new();
    for (h, set) in members {
        let mut exits = set
            .iter()
            .flat_map(|&b| ir.blocks[b].exit.targets())
            .filter(|n| !set.contains(n));
        let exit = exits.next()?;
        if exits.any(|n| n != exit) {
            return None;
        }
        result.insert(h, exit);
    }
    Some(result)
}

struct Regions<'a> {
    ir: &'a Shader,
    blocks: &'a [String],
    exit: &'a str,
    joins: Vec<Option<usize>>,
    loops: BTreeMap<usize, usize>,
    emitted: BTreeSet<usize>,
    text: String,
}

impl Regions<'_> {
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
) -> Result<super::ControlFlow> {
    let order = cfg::order(&ir.blocks)?;
    let pred = cfg::predecessors(&ir.blocks)?;
    if let Some(loops) = loops(ir, &order, &pred) {
        let mut regions = Regions {
            ir,
            blocks,
            exit,
            joins: joins(ir, &pred),
            loops,
            emitted: BTreeSet::new(),
            text: String::new(),
        };
        if regions.region(0, blocks.len(), None, 0).is_some()
            && regions.emitted.len() == order.len()
        {
            indented(out, &regions.text, 1);
            return Ok(super::ControlFlow::Structured);
        }
    }
    indented(out, &dispatch(ir, blocks, exit, &order)?, 1);
    Ok(super::ControlFlow::BlockSelector)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_dxil::ir::Block;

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
            intervals(&ir, &[0, 1, 2, 3, 4, 5]),
            [None, Some(4), Some(4), None, None, None]
        );
        let order = cfg::order(&ir.blocks).unwrap();
        let end = intervals(&ir, &order);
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
