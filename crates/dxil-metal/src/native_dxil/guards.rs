//! A missing phi input is legal only if it cannot affect an observation.
//! Follow copies on their actual incoming edges, including back edges. Each
//! new phi starts an independent proof. Facts about one dynamic instance of
//! an SSA definition must never leak into a later iteration.
//! See docs/design/NATIVE_DXIL_DEFINEDNESS.md for the limits and test cases.
use super::{arrays::Bounds, cfg, ir::*, memory::Access, unsupported, Result};
use std::collections::{BTreeMap, BTreeSet};

mod edge;
mod shared;

#[derive(Default)]
pub(super) struct Proof {
    pub leader_only: BTreeSet<Id>,
    /// Metal may evaluate a copy or a total scalar expression before the
    /// guard. Give only these proven unobservable sources backing storage.
    pub carried: BTreeSet<Id>,
    stores: BTreeMap<Id, shared::Guard>,
}

impl Proof {
    /// The corresponding read is gated by this exact flag in every lane.
    pub fn store_condition(&self, i: &Inst) -> Option<(Id, bool)> {
        if !matches!(i.op, Op::Memory(Access::Store)) {
            return None;
        }
        self.stores.get(&i.args[0]).map(|g| (g.flag, g.nonzero))
    }
}

struct Graph<'a> {
    ir: &'a Shader,
    defs: Vec<Option<(usize, &'a Inst)>>,
    order: Vec<usize>,
    position: Vec<usize>,
    children: Vec<Vec<usize>>,
    pred: Vec<Vec<usize>>,
    bounds: Vec<Bounds>,
    stores: BTreeMap<Id, shared::Guard>,
}

impl<'a> Graph<'a> {
    fn new(ir: &'a Shader) -> Result<Self> {
        let mut defs = vec![None; ir.values.len()];
        for (b, block) in ir.blocks.iter().enumerate() {
            for i in &block.code {
                if let Some(id) = i.result {
                    defs[id] = Some((b, i));
                }
            }
        }
        let order = cfg::order(&ir.blocks)?;
        let pred = cfg::predecessors(&ir.blocks)?;
        let parents = cfg::dominators(&order, &pred);
        let stores = shared::guards(ir, &defs, &pred).unwrap_or_default();
        let mut position = vec![usize::MAX; ir.blocks.len()];
        let mut children = vec![vec![]; ir.blocks.len()];
        for (n, &b) in order.iter().enumerate() {
            position[b] = n;
            if b != 0 {
                children[parents[b].unwrap()].push(b);
            }
        }
        Ok(Self {
            ir,
            defs,
            order,
            position,
            children,
            pred,
            bounds: Bounds::analyze(ir),
            stores,
        })
    }
}

/// Only operations total for *every* input in the emitted Metal code may
/// transport an unobserved value. In particular, exclude division, variable
/// shifts, pointer calculations, memory, derivatives and cross-lane calls.
fn transports(i: &Inst) -> bool {
    matches!(
        i.op,
        Op::Binary { code: 0..=2 | 10..=12, .. }
            | Op::Compare { .. }
            | Op::Cast(0..=2 | 5 | 6 | 11)
            | Op::Select
            // fabs, saturate, min/max, multiply-add and dot emit ordinary
            // scalar arithmetic with no implicit reads from other lanes.
            | Op::Dx { opcode: 6 | 7 | 35..=40 | 46 | 48 | 49 | 54..=56, .. }
    )
}

pub(super) fn verify(ir: &Shader) -> Result<Proof> {
    let mut proof = Proof::default();
    let mut edges = vec![];
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            let Op::Phi(pred) = &i.op else { break };
            for (&p, &v) in pred.iter().zip(&i.args) {
                if ir.undef(v) {
                    edges.push((p, b, i));
                }
            }
        }
    }
    if edges.is_empty() {
        return Ok(proof);
    }
    // Charge every new transfer, not just explicit undef operands. A cycle
    // needs one visit per (incoming edge, result). A finite observation
    // would be reachable from at least one of those visits.
    let mut work = ir.values.len().saturating_add(ir.blocks.len());
    for block in &ir.blocks {
        work = work.saturating_add(block.exit.targets().len());
        for i in &block.code {
            work = work.saturating_add(i.args.len() + 1);
        }
    }
    let mut remaining = 16_000_000 / work;
    if edges.len() > remaining {
        return Err(unsupported("guarded phi analysis budget"));
    }
    let graph = Graph::new(ir)?;
    let mut checked = BTreeSet::new();
    for (p, b, i) in edges {
        let id = i.result.unwrap();
        if graph.position[p] == usize::MAX {
            continue;
        }
        if super::wave::leader_input(ir, &graph.defs, p, b, i) {
            proof.leader_only.insert(id);
            continue;
        }
        let mut pending = vec![(p, b, id)];
        while let Some((from, to, value)) = pending.pop() {
            if !checked.insert((from, value)) {
                continue;
            }
            remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| unsupported("guarded phi analysis budget").at(i.loc))?;
            let flow = edge::Flow::new(&graph, from, to);
            let copied = flow
                .follow(&graph, value, &mut pending, &mut proof)
                .map_err(|why| {
                    let via = if value == id && from == p {
                        String::new()
                    } else {
                        format!(" via phi %{value} from block {from}")
                    };
                    unsupported(format!(
                        "possibly live undef for phi %{id} from block {p} (may reach {why}{via})"
                    ))
                    .at(i.loc)
                })?;
            // Only the explicit undef edge omits a copy. Every subsequent
            // transfer in this chain reads a real SSA operand and assigns
            // its destination, including on a back edge.
            if copied && (from, value) == (p, id) {
                proof.carried.insert(value);
            }
        }
    }
    Ok(proof)
}
