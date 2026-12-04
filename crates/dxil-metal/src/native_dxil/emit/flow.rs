//! Reconstruct diamonds and natural loops with a single exit. If a graph has
//! crossing regions, multiple loop exits or a switch, use an explicit block
//! selector. Both paths execute identical SSA edge copies. The selector is only
//! suitable for operations independent of subgroup convergence.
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

fn dispatch(ir: &Shader, blocks: &[String], exit: &str, order: &[usize]) -> Result<String> {
    let mut s = String::from("uint block_id = 0u;\nwhile (true) {\n  switch (block_id) {\n");
    for &b in order {
        writeln!(s, "  case {b}u: {{").unwrap();
        indented(&mut s, &blocks[b], 2);
        let edge = |to: usize| -> Result<String> {
            let mut t = String::new();
            copies(&mut t, ir, b, to)?;
            writeln!(t, "block_id = {to}u;\ncontinue;").unwrap();
            Ok(t)
        };
        match &ir.blocks[b].exit {
            Exit::Return => indented(&mut s, exit, 2),
            Exit::Jump(to) => indented(&mut s, &edge(*to)?, 2),
            Exit::Branch { cond, yes, no } => {
                writeln!(s, "    if ({}) {{", value(ir, *cond)?).unwrap();
                indented(&mut s, &edge(*yes)?, 3);
                s.push_str("    } else {\n");
                indented(&mut s, &edge(*no)?, 3);
                s.push_str("    }\n");
            }
            Exit::Switch {
                selector,
                default,
                cases,
            } => {
                writeln!(s, "    switch ({}) {{", value(ir, *selector)?).unwrap();
                for &(literal, to) in cases {
                    writeln!(s, "    case {literal}u: {{").unwrap();
                    indented(&mut s, &edge(to)?, 3);
                    s.push_str("    }\n");
                }
                s.push_str("    default: {\n");
                indented(&mut s, &edge(*default)?, 3);
                s.push_str("    }\n    }\n");
            }
        }
        s.push_str("  }\n");
    }
    // The verified graph admits no other value of block_id.
    s.push_str("  }\n}\n");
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
