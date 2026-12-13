//! Remove a repeated conditional expression on the way to a mandatory copy.
//!
//! An outer decision either goes straight to a diamond or first evaluates
//! the same diamond and some optional work. Evaluate the mandatory copy
//! before that decision. Keep the two arms separate (including a guarded
//! divide), and leave every resource access on its original path.
use super::*;
use crate::native_dxil::{graphics, memory, ray_query, refactor, wave};
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
struct Diamond {
    head: usize,
    cond: Id,
    // Predecessor of the merge on each arm. A direct edge uses head.
    arms: [usize; 2],
    join: usize,
}

fn pair(xs: &[usize], a: usize, b: usize) -> bool {
    a != b && (xs == [a, b] || xs == [b, a])
}

impl Diamond {
    fn parse(
        ir: &Shader,
        pred: &[Vec<usize>],
        head: usize,
        seen: &mut BTreeSet<usize>,
    ) -> Option<Self> {
        let Exit::Branch { cond, yes, no } = ir.blocks[head].exit else {
            return None;
        };
        if ir.undef(cond) || yes == no || !seen.insert(head) {
            return None;
        }
        let path = |to: usize| {
            if pred[to] == [head] {
                let Exit::Jump(next) = ir.blocks[to].exit else {
                    return None;
                };
                Some((to, next))
            } else {
                Some((head, to))
            }
        };
        let (a, join) = path(yes)?;
        let (b, other) = path(no)?;
        if join != other || !pair(&pred[join], a, b) {
            return None;
        }
        for arm in [a, b] {
            if arm != head && !seen.insert(arm) {
                return None;
            }
        }
        if seen.contains(&join) {
            return None;
        }
        Some(Self {
            head,
            cond,
            arms: [a, b],
            join,
        })
    }

    fn arm(self, ir: &Shader, i: usize) -> &[Inst] {
        if self.arms[i] == self.head {
            &[]
        } else {
            &ir.blocks[self.arms[i]].code
        }
    }
}

fn phis(code: &[Inst]) -> usize {
    code.iter()
        .take_while(|i| matches!(i.op, Op::Phi(_)))
        .count()
}

// Preserve the intrinsic declaration, ordered operands, flags and types.
// No memory, lane identities, derivatives, integer division or conversions.
fn same(a: &Inst, b: &Inst) -> bool {
    match (&a.op, &b.op) {
        (
            Op::Binary {
                code: x @ (0..=2 | 4),
                flags: p,
            },
            Op::Binary { code: y, flags: q },
        ) => x == y && p == q && refactor::fast(*p),
        (
            Op::Compare {
                predicate: x,
                flags: p,
            },
            Op::Compare {
                predicate: y,
                flags: q,
            },
        ) => x == y && p == q,
        (Op::Select, Op::Select) => true,
        (
            Op::Dx {
                opcode: x @ (6 | 7 | 21 | 23..=25 | 35 | 36 | 54..=56),
                callee: p,
            },
            Op::Dx {
                opcode: y,
                callee: q,
            },
        ) => x == y && p == q,
        _ => false,
    }
}

#[derive(Default)]
struct Match {
    // Optional result -> selected, originally mandatory result.
    ids: BTreeMap<Id, Id>,
    // The outer permission is still needed to produce these values.
    delayed: BTreeSet<Id>,
}

impl Match {
    fn value(&self, v: Id) -> Id {
        self.ids.get(&v).copied().unwrap_or(v)
    }
    fn inputs(&self, ir: &Shader, a: Id, b: Id) -> bool {
        !ir.undef(a) && !self.delayed.contains(&b) && self.value(a) == b
    }
    fn record(&mut self, ir: &Shader, a: &Inst, b: &Inst) -> Option<()> {
        let (x, y) = (a.result?, b.result?);
        if !matches!(ir.values[x].ty, FLOAT | BOOL)
            || ir.values[x].ty != ir.values[y].ty
            || matches!(a.op, Op::Binary { .. }) && ir.values[x].ty != FLOAT
            || self.ids.insert(x, y).is_some()
        {
            return None;
        }
        Some(())
    }
    fn equivalent(&self, ir: &Shader, a: &Inst, b: &Inst) -> bool {
        same(a, b)
            && a.args.len() == b.args.len()
            && a.args
                .iter()
                .zip(&b.args)
                .all(|(&x, &y)| self.inputs(ir, x, y))
    }

    fn join(&mut self, ir: &Shader, a: Diamond, b: Diamond) -> Option<()> {
        if !self.inputs(ir, a.cond, b.cond) {
            return None;
        }
        for k in 0..2 {
            let (x, y) = (a.arm(ir, k), b.arm(ir, k));
            if x.len() != y.len() || x.len() > 16 {
                return None;
            }
            for (i, j) in x.iter().zip(y) {
                if !self.equivalent(ir, i, j) {
                    return None;
                }
                self.record(ir, i, j)?;
            }
        }
        let (x, y) = (&ir.blocks[a.join].code, &ir.blocks[b.join].code);
        if phis(x) != 1 || phis(y) != 1 {
            return None;
        }
        let edge = |i: &Inst, p| {
            let Op::Phi(from) = &i.op else { return None };
            i.args.get(from.iter().position(|&k| k == p)?).copied()
        };
        for k in 0..2 {
            if !self.inputs(ir, edge(&x[0], a.arms[k])?, edge(&y[0], b.arms[k])?) {
                return None;
            }
        }
        self.record(ir, &x[0], &y[0])
    }
}

struct Fold {
    from: usize,
    early: Diamond,
    late: Diamond,
    end: usize,
    // Number of loads/extracts retained, then the two merge prefixes.
    keep: usize,
    remove: usize,
    lift: usize,
    matched: Match,
}

impl Fold {
    fn derive(
        ir: &Shader,
        pred: &[Vec<usize>],
        from: usize,
        optional: usize,
        mandatory: usize,
    ) -> Option<Self> {
        if optional == mandatory || pred[optional] != [from] || pred[mandatory].len() != 2 {
            return None;
        }
        let mut seen = BTreeSet::from([0, from]);
        let late = Diamond::parse(ir, pred, mandatory, &mut seen)?;
        seen.insert(late.join);
        let early = Diamond::parse(ir, pred, optional, &mut seen)?;
        // Prove postdominance structurally, including termination. A
        // second diamond can become the next candidate after pruning.
        let end = match ir.blocks[early.join].exit {
            Exit::Jump(_) => early.join,
            Exit::Branch { .. } => Diamond::parse(ir, pred, early.join, &mut seen)?.join,
            _ => return None,
        };
        if !matches!(ir.blocks[end].exit,Exit::Jump(to) if to==mandatory)
            || !pair(&pred[mandatory], from, end)
        {
            return None;
        }

        let mut matched = Match::default();
        let opt = &ir.blocks[optional].code;
        let req = &ir.blocks[mandatory].code;
        if opt.len() > 128 || req.len() > 128 {
            return None;
        }
        let split = phis(req);
        for i in &req[..split] {
            matched.delayed.insert(i.result?);
        }
        // These texture fetches remain conditional. Neither the common
        // computation nor its branch can depend on any of them.
        let keep = opt
            .iter()
            .take_while(|i| matches!(i.op, Op::Dx { opcode: 66, .. } | Op::Extract(_)))
            .count();
        let mut rest = req[split..].iter();
        let mut outstanding = Vec::new();
        for i in &opt[keep..] {
            let mut j = rest.next()?;
            while !matched.equivalent(ir, i, j) {
                outstanding.push(j);
                j = rest.next()?;
            }
            matched.record(ir, i, j)?;
        }
        outstanding.extend(rest);
        matched.join(ir, early, late)?;

        // The mandatory copy can schedule independent operations before
        // the condition instead of after the merge. Match those as well.
        // Every lifted instruction must have an exact counterpart.
        let mut remove = 1;
        let mut lift = 1;
        let mut extra = outstanding.into_iter().peekable();
        if end == early.join {
            let suffix = &ir.blocks[late.join].code;
            for i in ir.blocks[end].code.iter().skip(1).take(128) {
                let j = if extra.peek().is_some_and(|j| matched.equivalent(ir, i, j)) {
                    extra.next()?
                } else if let Some(j) = suffix.get(lift).filter(|j| matched.equivalent(ir, i, j)) {
                    lift += 1;
                    j
                } else {
                    break;
                };
                matched.record(ir, i, j)?;
                remove += 1;
            }
        }
        if extra.next().is_some() {
            return None;
        }
        Some(Self {
            from,
            early,
            late,
            end,
            keep,
            remove,
            lift,
            matched,
        })
    }

    fn apply(self, ir: &mut Shader, changes: &mut Vec<Optimization>) {
        let Self {
            from,
            early: a,
            late: b,
            end,
            keep,
            remove,
            lift,
            matched,
        } = self;
        let blocks = &mut ir.blocks;
        changes.push(Optimization::inst(
            "repeated_diamonds",
            &blocks[a.join].code[0],
            format!(
                "reuse {} ordered scalar results and their guard from a mandatory diamond",
                matched.ids.len()
            ),
        ));
        let mut delayed = std::mem::take(&mut blocks[b.head].code);
        let body = delayed.split_off(phis(&delayed));
        let mut common: Vec<_> = blocks[b.join].code.drain(..lift).collect();
        let remap = |code: &mut [Inst], old, new| {
            for i in code {
                let Op::Phi(edges) = &mut i.op else { break };
                for edge in edges {
                    if *edge == old {
                        *edge = new;
                    }
                }
            }
        };
        // Keep the mandatory merge's original outgoing edges. Its PHI
        // moves to the old mandatory head, followed by the outer test.
        remap(&mut common, b.head, from);
        remap(&mut delayed, from, b.head);
        blocks[from].code.extend(body);
        blocks[b.head].code = common;
        blocks[b.join].code.splice(..0, delayed);

        let Exit::Branch { cond, yes, .. } = blocks[from].exit else {
            unreachable!()
        };
        let [taken, other] = b.arms.map(|arm| {
            if arm == b.head {
                b.head
            } else {
                blocks[arm].exit = Exit::Jump(b.head);
                arm
            }
        });
        blocks[from].exit = Exit::Branch {
            cond: b.cond,
            yes: taken,
            no: other,
        };
        let (yes, no) = if yes == a.head {
            (a.join, b.join)
        } else {
            (b.join, a.join)
        };
        blocks[b.head].exit = Exit::Branch { cond, yes, no };
        let prefix: Vec<_> = blocks[a.head].code.drain(..keep).collect();
        blocks[a.join].code.splice(..remove, prefix);
        blocks[end].exit = Exit::Jump(b.join);

        // Inputs can occur on either side of a loop back-edge.
        for block in blocks {
            for i in &mut block.code {
                for v in &mut i.args {
                    *v = matched.value(*v);
                }
            }
            match &mut block.exit {
                Exit::Branch { cond, .. } | Exit::Switch { selector: cond, .. } => {
                    *cond = matched.value(*cond)
                }
                _ => {}
            }
        }
    }
}

// A completed prefix can contain wave votes and barriers. Reject any
// candidate from which a lane-sensitive instruction is still reachable,
// including through a loop back-edge. Keep memory order and participation.
fn safe_suffix(ir: &Shader, pred: &[Vec<usize>]) -> Vec<bool> {
    let mut safe = vec![true; pred.len()];
    let mut stack = Vec::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        if block.code.iter().any(|i| match i.op {
            Op::Dx { opcode, .. } => {
                wave::is_opcode(opcode)
                    || ray_query::is_opcode(opcode)
                    || graphics::derivative(i)
                    || matches!(opcode,70|78..=80|244..=246)
            }
            Op::Memory(memory::Access::Atomic(_)) => true,
            _ => false,
        }) {
            stack.push(b)
        }
    }
    while let Some(b) = stack.pop() {
        if std::mem::replace(&mut safe[b], false) {
            stack.extend(pred[b].iter().copied());
        }
    }
    safe
}

pub(super) fn fold(ir: &mut Shader, changes: &mut Vec<Optimization>) -> Result<bool> {
    if ir.disable_optimizations
        || !wave::is_compute(ir)
        || !ir.can_refactor_float
        || !ir.refined.is_empty()
    {
        return Ok(false);
    }
    let pred = cfg::predecessors(&ir.blocks)?;
    let safe = safe_suffix(ir, &pred);
    for from in cfg::order(&ir.blocks)? {
        let Exit::Branch { cond, yes, no } = ir.blocks[from].exit else {
            continue;
        };
        if !safe[from] || !matches!(ir.values[cond].data, Data::Result) {
            continue;
        }
        for (a, b) in [(yes, no), (no, yes)] {
            if let Some(fold) = Fold::derive(ir, &pred, from, a, b) {
                fold.apply(ir, changes);
                return Ok(true);
            }
        }
    }
    Ok(false)
}
