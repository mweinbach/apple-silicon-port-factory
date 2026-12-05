//! A legal bit choice is not a range, alignment, alias or convergence proof.
//! Follow *possible* influence from the affected results, including control,
//! repeated copies and memory. Decline uses that could turn that choice into
//! an unchecked Metal access or a partial integer operation. This analysis
//! can only reject. It never narrows a binding or edits a branch or effect.
use super::*;
use crate::native_dxil::{math, ray_query, wave, Binding};

/// Values, block execution, one node per local allocation, and common
/// device memory. Separate descriptors can refer to the same allocation.
struct Influence {
    users: Vec<Vec<usize>>,
    blocks: usize,
    local: usize,
    device: usize,
    helpers: usize,
}

impl Influence {
    fn new(ir: &Shader, plan: &Plan) -> Self {
        let blocks = ir.values.len();
        let local = blocks + ir.blocks.len();
        let device = local + ir.values.len();
        let helpers = device + 1;
        let mut g = Self {
            users: vec![vec![]; helpers + 1],
            blocks,
            local,
            device,
            helpers,
        };
        for (b, block) in ir.blocks.iter().enumerate() {
            for i in &block.code {
                if let Some(id) = i.result {
                    // Control decides *whether* to execute every instruction.
                    // It can change a PHI's selected arm, lane participation
                    // or a mutable load. A pure operation on invariant inputs
                    // has the same result each time it executes. Any choice
                    // between such definitions has to pass through a PHI.
                    // CBV contents and descriptors are stable for the dispatch
                    // (the same contract used by convergence analysis).
                    let pure = match i.op {
                        Op::Binary { .. }
                        | Op::Cast(_)
                        | Op::Compare { .. }
                        | Op::Extract(_)
                        | Op::Select
                        | Op::Memory(Access::Offset { .. } | Access::Bitcast) => true,
                        Op::Dx { opcode, .. } => {
                            matches!(opcode, 57 | 59 | 101 | 102 | 216..=218)
                                || math::signature(opcode).is_some()
                        }
                        _ => false,
                    };
                    if !pure {
                        g.users[g.blocks + b].push(id);
                    }
                    g.operands(i, id);
                }
                match i.op {
                    Op::Memory(Access::Load | Access::Store | Access::Atomic(_)) => {
                        let storage = g.local + plan.memory.origins[&i.args[0]];
                        if let Some(id) = i.result {
                            g.users[storage].push(id);
                        }
                        if !matches!(i.op, Op::Memory(Access::Load)) {
                            g.inputs(b, i, storage);
                        }
                    }
                    Op::Dx { opcode, .. } => {
                        if matches!(opcode, 67 | 69 | 70 | 78 | 79 | 140) {
                            g.inputs(b, i, g.device);
                            g.users[g.helpers].push(g.device);
                        }
                        if let Some(id) = i.result {
                            if matches!(opcode, 60..=66 | 68 | 70 | 73 | 78 | 79 | 139) {
                                g.users[g.device].push(id);
                            }
                            if wave::is_opcode(opcode) {
                                g.users[g.helpers].push(id);
                            }
                        }
                        if opcode == 82 {
                            g.inputs(b, i, g.helpers);
                        }
                    }
                    _ => (),
                }
            }
        }
        g
    }

    fn inputs(&mut self, b: usize, i: &Inst, dst: usize) {
        self.users[self.blocks + b].push(dst);
        self.operands(i, dst);
    }

    fn operands(&mut self, i: &Inst, dst: usize) {
        for &v in &i.args {
            self.users[v].push(dst);
        }
    }

    fn trace(mut self, ir: &Shader, mut work: Vec<Id>) -> Result<Vec<bool>> {
        let pred = cfg::predecessors(&ir.blocks)?;
        let joins = cfg::joins(&ir.blocks, &pred);
        let loops = cfg::natural_loops(&ir.blocks, &cfg::order(&ir.blocks)?, &pred);
        let mut branches = vec![vec![]; ir.values.len()];
        for (b, block) in ir.blocks.iter().enumerate() {
            if let Some(v) = block.exit.operand() {
                branches[v].push(b);
            }
        }
        let mut seen = vec![false; self.users.len()];
        let mut visited = vec![None; ir.blocks.len()];
        let mut budget = 16_000_000usize;
        while let Some(v) = work.pop() {
            if std::mem::replace(&mut seen[v], true) {
                continue;
            }
            work.append(&mut self.users[v]);
            let Some(sites) = branches.get(v) else {
                continue;
            };
            for &b in sites {
                // Even a constant-valued sibling PHI at the common join
                // can select different inputs. In a loop a changed decision
                // can affect later iterations through the header copies.
                // Without a reducible loop tree, conservatively follow both
                // alternatives all the way to their exits.
                let mut stop = loops.as_ref().and(joins[b]);
                let mut next = ir.blocks[b].exit.targets();
                while let Some(n) = next.pop() {
                    budget = budget
                        .checked_sub(1)
                        .ok_or_else(|| unsupported("undef phi control proof budget"))?;
                    if Some(n) == stop {
                        work.extend(
                            ir.blocks[n]
                                .code
                                .iter()
                                .take_while(|i| matches!(i.op, Op::Phi(_)))
                                .filter_map(|i| i.result),
                        );
                        continue;
                    }
                    if visited[n] == Some(b) {
                        continue;
                    }
                    visited[n] = Some(b);
                    // A path can take a back edge before reaching the join
                    // in a *later* iteration. As for convergence, extend
                    // control dependence to the first join outside the loop.
                    if let (Some(join), Some(members)) =
                        (stop, loops.as_ref().and_then(|l| l.get(&n)))
                    {
                        if members.contains(&join) {
                            next.push(join);
                            while let Some(j) = stop.filter(|j| members.contains(j)) {
                                stop = joins[j];
                            }
                        }
                    }
                    work.push(self.blocks + n);
                    next.extend(ir.blocks[n].exit.targets());
                }
            }
        }
        Ok(seen)
    }
}

pub(super) fn check(ir: &Shader, plan: &Plan, mut roots: Vec<Id>) -> Result<()> {
    if ir.refined_control_points {
        // A patch function has its own SSA numbering and may read any
        // output control point written by the hull body in this request.
        roots.extend(
            ir.blocks
                .iter()
                .flat_map(|b| &b.code)
                .filter(|i| matches!(i.op, Op::Dx { opcode: 103, .. }))
                .filter_map(|i| i.result),
        );
    }
    if roots.is_empty() {
        return Ok(());
    }
    let g = Influence::new(ir, plan);
    let blocks = g.blocks;
    let affected = g.trace(ir, roots)?;
    let bounds = Bounds::analyze(ir);
    let mut bases = BTreeSet::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        let control = affected[blocks + b];
        for i in &block.code {
            let a = &i.args;
            let arg = |n: usize| affected[a[n]];
            let any = a.iter().any(|&v| affected[v]);
            if !control && !any {
                continue;
            }
            if control {
                // The handle may have been built *before* the branch. Taking
                // the branch must not expose an out-of-range register even
                // if the index itself is independent of the missing value.
                // Declared ranges intersect the inferred interval. Only the
                // original, unclipped bound proves that subtraction in the
                // emitted table subscript cannot escape that interval.
                for n in a.iter().filter_map(|v| plan.handles.get(v)) {
                    let r = &plan.access[*n];
                    if let (Binding::Table { .. }, Some(v)) = (r.binding, r.index_value) {
                        let b = bounds[v as usize];
                        if b.lo < r.register || r.count.is_some_and(|len| b.hi - r.register >= len)
                        {
                            return Err(unsupported(
                                "undef phi may expose a clipped descriptor selection",
                            )
                            .at(i.loc));
                        }
                    }
                }
            }
            let reason = match i.op {
                Op::Binary {
                    code: code @ 3..=9, ..
                } if ir.ty(a[0])? != FLOAT => {
                    let wide = ir.ty(a[0])? == ULONG;
                    let (lo, hi) = if wide {
                        ir.bits(a[1]).map(|v| (v, v)).unwrap_or((0, u64::MAX))
                    } else {
                        let b = bounds[a[1]];
                        (u64::from(b.lo), u64::from(b.hi))
                    };
                    if code >= 7 {
                        if hi < if wide { 64 } else { 32 } {
                            continue;
                        }
                        "unbounded shift count"
                    } else {
                        // Signed INT_MIN / -1 (also remainder) is partial.
                        let signed = matches!(code, 4 | 6);
                        if lo > 0 && (!signed || hi < u64::from(u32::MAX)) {
                            continue;
                        }
                        "unsafe integer division or remainder"
                    }
                }
                Op::Binary { .. }
                | Op::Compare { .. }
                | Op::Cast(_)
                | Op::Extract(_)
                | Op::Select
                | Op::Phi(_) => continue,
                // A store can change which words are initialized, even
                // when the later load's address and execution are fixed.
                Op::Memory(Access::Store | Access::Load) => {
                    bases.insert(plan.memory.origins[&a[0]]);
                    continue;
                }
                // Even with fixed stores and loads, a conditional lifetime
                // boundary between them can invalidate the earlier writes.
                Op::Memory(Access::Lifetime) => {
                    bases.insert(plan.memory.origins[&a[1]]);
                    continue;
                }
                // These form integer offsets only. Check every eventual
                // dereference through its allocation, including aliases.
                Op::Memory(Access::Offset { .. } | Access::Bitcast) => continue,
                Op::Memory(_) => "storage address or conditional access",
                Op::Dx { opcode, .. } => match opcode {
                    op if math::signature(op).is_some() => continue,
                    // Selection can be clipped to the declared interval in
                    // Plan. That interval does not guard the emitted index.
                    57 | 217 | 218 if any => "descriptor selection",
                    57 | 216..=218 => continue,
                    68 | 69 | 139 | 140 => {
                        let r = &plan.access[plan.handles[&a[0]]];
                        if matches!(r.binding, Binding::Root { .. })
                            && (control || arg(1) || arg(2))
                        {
                            "unchecked root buffer address"
                        } else {
                            continue;
                        }
                    }
                    // A scalar result can be exported. It cannot choose a
                    // mesh count, index, record address or payload launch.
                    171 | 172 if !control && !arg(1) && !arg(4) => continue,
                    168..=173 => "mesh addressing or control",
                    4 | 103 | 104 if any => "stage input address",
                    // makeDouble and splitDouble only join or separate bits.
                    101 | 102 => continue,
                    4 | 5 | 59..=67 | 72 | 73 | 82..=86 | 90..=96 | 100 | 103..=108 | 256 | 257 => {
                        continue
                    }
                    op if wave::is_opcode(op) && !control => continue,
                    op if ray_query::is_opcode(op) => "ray query state",
                    _ => "operation without a safe refinement rule",
                },
                Op::Vector(_) => "unexpanded vector",
            };
            return Err(unsupported(format!("undef phi may affect {reason}")).at(i.loc));
        }
    }
    initialized::check(ir, plan, bases)
}
