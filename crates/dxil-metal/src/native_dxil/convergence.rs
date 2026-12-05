//! Uniformity is relative to the participating threads. Group rendezvous
//! require the entire threadgroup. Fragment gradients need the four lanes
//! of one rasterized primitive, including helpers. A flat input can differ
//! between quads in one SIMD group, so never promote it to a wave broadcast.
use super::{
    bindings::{Plan, ResourceKind},
    cfg, graphics,
    ir::*,
    math, unsupported, wave, Result,
};
use crate::DescriptorRangeType as Class;
use std::collections::BTreeSet;

mod facts;
use facts::Graph;

// Positive list. Unknown sources, mutable memory and ordinary subgroup
// results start varying. Divergent execution can taint even a broadcast.
#[derive(Clone, Copy)]
enum Source {
    Independent,
    Operands,
    Varying,
}

struct Analysis<'a> {
    ir: &'a Shader,
    loops: cfg::Loops,
    sources: Vec<Source>,
}

struct Variation {
    blocks: Vec<bool>,
    values: Vec<bool>,
}

impl<'a> Analysis<'a> {
    fn new(ir: &'a Shader, plan: Option<&Plan>, published: &BTreeSet<Id>) -> Result<Self> {
        let order = cfg::order(&ir.blocks)?;
        let pred = cfg::predecessors(&ir.blocks)?;
        let loops = cfg::natural_loops(&ir.blocks, &order, &pred)
            .ok_or_else(|| unsupported("convergence requires reducible, bounded loop nesting"))?;
        let readonly_buffers = plan.filter(|p| {
            !p.access.iter().any(|r| {
                (r.write || r.atomic)
                    && matches!(
                        r.kind,
                        ResourceKind::Raw
                            | ResourceKind::Structured { .. }
                            | ResourceKind::TypedBuffer { .. }
                    )
            })
        });
        let mut sources = vec![Source::Varying; ir.values.len()];
        for i in order.iter().flat_map(|&b| &ir.blocks[b].code) {
            let Some(id) = i.result else { continue };
            if published.contains(&id) || wave::group_uniform(ir, i) {
                sources[id] = Source::Independent;
                continue;
            }
            let pure = match i.op {
                Op::Binary { .. }
                | Op::Compare { .. }
                | Op::Cast(_)
                | Op::Extract(_)
                | Op::Select
                | Op::Phi(_) => true,
                Op::Dx { opcode, .. } => match opcode {
                    4 => ir.graphics.as_ref().is_some_and(|g| g.flat_input(ir, i)),
                    // CBV and descriptor contents are stable during execution.
                    57 | 59 | 94 | 216..=218 => true,
                    // Do not infer disjointness from registers. A writable
                    // buffer anywhere in the plan invalidates this proof.
                    68 | 139 => readonly_buffers.is_some_and(|p| {
                        let r = &p.access[p.handles[&i.args[0]]];
                        r.class == Class::Srv
                            && matches!(r.kind, ResourceKind::Raw | ResourceKind::Structured { .. })
                    }),
                    93 | 95 => ir
                        .uint(i.args[0])
                        .is_ok_and(|a| ir.threads.get(a as usize) == Some(&1)),
                    _ => math::signature(opcode).is_some(),
                },
                _ => false,
            };
            if pure {
                sources[id] = Source::Operands;
            }
        }
        Ok(Self { ir, loops, sources })
    }

    // A varying branch taints both arms up to their dynamic join. Taint
    // their definitions and the edge-selected phis at the join, then
    // propagate through uses, including loop-carried values, to a fixed point.
    fn variation(&self, g: &Graph) -> Result<Variation> {
        let ir = self.ir;
        let pred = cfg::predecessors(&g.blocks)?;
        let join = cfg::joins(&g.blocks, &pred);
        let mut users = vec![Vec::new(); ir.values.len()];
        let mut branches = vec![Vec::new(); ir.values.len()];
        let mut work = Vec::new();
        for (b, block) in ir
            .blocks
            .iter()
            .enumerate()
            .filter(|(b, _)| g.reachable[*b])
        {
            if join[b].is_none() {
                return Err(unsupported("cannot prove convergence without an exit path"));
            }
            if let Some(id) = g.blocks[b].exit.operand() {
                branches[id].push(b);
            }
            for i in &block.code {
                let Some(id) = i.result else { continue };
                if g.known[id].is_some() || matches!(self.sources[id], Source::Independent) {
                    continue;
                }
                if matches!(self.sources[id], Source::Operands) {
                    for (n, &arg) in i.args.iter().enumerate() {
                        if let Op::Phi(from) = &i.op {
                            if !g.edge(from[n], b) {
                                continue;
                            }
                            if ir.undef(arg) {
                                work.push(id);
                            }
                        }
                        users[arg].push(id);
                    }
                } else {
                    work.push(id);
                }
            }
        }
        let mut values = vec![false; ir.values.len()];
        let mut blocks = vec![false; ir.blocks.len()];
        let mut visited = vec![None; ir.blocks.len()];
        while let Some(id) = work.pop() {
            if g.known[id].is_some() || std::mem::replace(&mut values[id], true) {
                continue;
            }
            work.extend(&users[id]);
            for &branch in &branches[id] {
                let mut stop = join[branch].unwrap();
                let mut stack = g.blocks[branch].exit.targets();
                while let Some(b) = stack.pop() {
                    let block = &ir.blocks[b];
                    if b == stop {
                        // The join itself reconverges. Its incoming edges
                        // can still select different values.
                        work.extend(
                            block
                                .code
                                .iter()
                                .take_while(|i| matches!(i.op, Op::Phi(_)))
                                .filter_map(|i| i.result),
                        );
                        continue;
                    }
                    if visited[b] == Some(branch) {
                        continue;
                    }
                    visited[b] = Some(branch);
                    // If a lane can go around the loop before the join,
                    // postdominance alone can mix *different iterations*.
                    // Carry divergence through the first join outside it.
                    if let Some(members) = self.loops.get(&b).filter(|m| m.contains(&stop)) {
                        stack.push(stop);
                        while members.contains(&stop) {
                            stop = join[stop].unwrap();
                        }
                    }
                    if !std::mem::replace(&mut blocks[b], true) {
                        work.extend(block.code.iter().filter_map(|i| i.result));
                    }
                    stack.extend(g.blocks[b].exit.targets());
                }
            }
        }
        Ok(Variation { values, blocks })
    }
}

/// The mesh checks only need the conservative, unconditional result.
pub(super) fn varying_blocks(ir: &Shader) -> Result<Vec<bool>> {
    Ok(Analysis::new(ir, None, &BTreeSet::new())?
        .variation(&Graph::new(ir, None)?)?
        .blocks)
}

pub(super) fn check_group(
    ir: &Shader,
    plan: &Plan,
    published: &BTreeSet<Id>,
    sync: &[(usize, Location)],
) -> Result<Option<(usize, usize)>> {
    let analysis = Analysis::new(ir, Some(plan), published)?;
    let graph = Graph::new(ir, None)?;
    let base = analysis.variation(&graph)?;
    if sync.iter().all(|&(b, _)| !base.blocks[b]) {
        return Ok(None);
    }
    // An early lane exit may be possible only when a later uniform
    // branch bypasses the barrier entirely. Partition on a group-uniform
    // boolean defined outside every loop. Its value cannot change between
    // uses. Prove both assignments independently, without specializing
    // the emitted shader. Bound the number of extra analyses per function.
    let order = cfg::order(&ir.blocks)?;
    let dom = cfg::dominators(&order, &cfg::predecessors(&ir.blocks)?);
    let mut in_loop = vec![false; ir.blocks.len()];
    for &b in analysis.loops.values().flatten() {
        in_loop[b] = true;
    }
    let mut stable = BTreeSet::new();
    for &b in &order {
        if graph.reachable[b] && !base.blocks[b] && !in_loop[b] {
            stable.extend(
                ir.blocks[b]
                    .code
                    .iter()
                    .filter_map(|i| i.result)
                    .filter(|&id| {
                        ir.values[id].ty == BOOL && graph.known[id].is_none() && !base.values[id]
                    }),
            );
        }
    }
    let mut checked = BTreeSet::new();
    let mut pending = base.blocks.clone();
    for &(site, loc) in sync {
        let mut b = site;
        while pending[site] && b != 0 && checked.len() < 8 {
            b = dom[b].unwrap();
            let Exit::Branch { cond, .. } = ir.blocks[b].exit else {
                continue;
            };
            if !stable.contains(&cond) || !checked.insert(cond) {
                continue;
            }
            let split = |value| analysis.variation(&Graph::new(ir, Some((cond, value)))?);
            let yes = split(true)?;
            let no = split(false)?;
            for &(other, _) in sync {
                pending[other] &= yes.blocks[other] || no.blocks[other];
            }
        }
        if pending[site] {
            if sync.len() == 1 {
                if let Some(n) = masked_rendezvous(ir, &analysis.loops, site)? {
                    return Ok(Some((site, n)));
                }
            }
            return Err(unsupported(
                "group synchronization in potentially nonuniform control flow",
            )
            .at(loc));
        }
    }
    Ok(None)
}

/// A single shared-only rendezvous can be made unconditional when the
/// entry either goes straight to the common empty return or must reach
/// that site exactly once. Even the bypassing lanes stay in the kernel
/// until after the barrier. All other instructions retain their guards.
/// For a whole-group exit the extra shared fence has no observer. D3D
/// leaves a partially reached GroupMemoryBarrierWithGroupSync undefined.
fn masked_rendezvous(ir: &Shader, loops: &cfg::Loops, site: usize) -> Result<Option<usize>> {
    if !wave::is_compute(ir) || site == 0 || loops.values().any(|m| m.contains(&site)) {
        return Ok(None);
    }
    let Exit::Branch { yes, no, .. } = ir.blocks[0].exit else {
        return Ok(None);
    };
    let order = cfg::order(&ir.blocks)?;
    let mut returns = order
        .iter()
        .copied()
        .filter(|&b| matches!(ir.blocks[b].exit, Exit::Return));
    let Some(end) = returns.next() else {
        return Ok(None);
    };
    if returns.next().is_some() || !ir.blocks[end].code.is_empty() {
        return Ok(None);
    }
    let active = match (yes == end, no == end) {
        (true, false) => no,
        (false, true) => yes,
        _ => return Ok(None),
    };
    let joins = cfg::joins(&ir.blocks, &cfg::predecessors(&ir.blocks)?);
    if !cfg::dominates(&joins, site, active) {
        return Ok(None);
    }
    Ok(ir.blocks[site]
        .code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 80, .. }) && ir.uint(i.args[0]) == Ok(9)))
}

/// Directly reconstructed branches retain the DXIL contract for derivatives
/// and for descriptors declared wave-uniform. For a new guarded schedule
/// prove every derivative site. For a NonUniformResourceIndex sample, also
/// prove that neither selection can split a quad at the emitted null test.
/// Neither proof licenses a wave broadcast or a change in sampling order.
pub(super) fn check_derivatives(ir: &Shader, plan: &Plan, scoped: bool) -> Result<()> {
    if ir.graphics.is_none() || (!scoped && !plan.access.iter().any(|r| r.nonuniform)) {
        return Ok(());
    }
    let mut analysis = None;
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in block.code.iter().filter(|i| graphics::derivative(i)) {
            let pair = if matches!(
                i.op,
                Op::Dx {
                    opcode: 60 | 61 | 64,
                    ..
                }
            ) {
                Some([
                    &plan.access[plan.handles[&i.args[0]]],
                    &plan.access[plan.handles[&i.args[1]]],
                ])
            } else {
                None
            };
            if !scoped && !pair.is_some_and(|p| p.iter().any(|r| r.nonuniform)) {
                continue;
            }
            if analysis.is_none() {
                analysis = Some(
                    Analysis::new(ir, Some(plan), &BTreeSet::new())?
                        .variation(&Graph::new(ir, None)?)?,
                );
            }
            let v = analysis.as_ref().unwrap();
            if pair.is_some_and(|p| {
                p.iter()
                    .any(|r| r.index_value.is_some_and(|id| v.values[id as usize]))
            }) {
                return Err(unsupported("nonuniform sampling with implicit derivatives").at(i.loc));
            }
            if v.blocks[b] {
                return Err(unsupported(
                    "fragment derivatives in potentially nonuniform control flow",
                )
                .at(i.loc));
            }
        }
    }
    Ok(())
}
