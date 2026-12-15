//! Prove unobserved phi inputs first. For legal scalar inputs that may be
//! observed, record a choice only on the original incoming edge.
//! Follow copies on their actual incoming edges, including back edges. Each
//! new phi starts an independent proof. Facts about one dynamic instance of
//! an SSA definition must never leak into a later iteration.
//! See docs/design/NATIVE_DXIL_DEFINEDNESS.md for the strict proof and
//! docs/design/NATIVE_DXIL_PHI_REFINEMENT.md for permitted choices.
use super::{
    arrays::Bounds, bindings::Plan, cfg, invalid, ir::*, memory::Access, unsupported, Result,
};
use std::collections::{BTreeMap, BTreeSet};

mod edge;
mod initialized;
mod safety;
mod shared;

/// One explicit LLVM undef operand for which non-observation was not
/// proved. Locations and IDs refer to the imported scalar SSA before
/// optional passes. Repeated switch edges share one choice. The reason
/// names a conservative observation, which a given invocation may avoid.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PhiRefinement {
    pub entry: String,
    pub block: usize,
    pub instruction: usize,
    pub phi: usize,
    pub predecessor: usize,
    /// LLVM scalar spelling. A supported `half` uses minimum precision.
    pub ty: &'static str,
    /// Exact bits assigned when taking this edge.
    pub bits: u64,
    pub reason: String,
}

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
    predicates: edge::Predicates<'a>,
    uses: Vec<edge::PhiUses>,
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
        let predicates = edge::Predicates::new(ir, &defs, &stores);
        let uses = edge::PhiUses::collect(ir, &order);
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
            predicates,
            uses,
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

/// A transfer is identified by the predecessor and the destination SSA
/// result. Several missing inputs may reach a shared suffix, even a cycle.
/// Propagate failures backwards to *all* roots. A visited suffix alone is
/// never proof of non-observation.
type Edge = (usize, Id);

fn analyze(ir: &Shader) -> Result<(Proof, Vec<PhiRefinement>)> {
    let mut proof = Proof::default();
    let mut roots = Vec::new();
    let mut unique = BTreeSet::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            let Op::Phi(pred) = &i.op else { break };
            for (&p, &v) in pred.iter().zip(&i.args) {
                if !ir.undef(v) {
                    continue;
                }
                let id = i.result.ok_or_else(|| invalid("void phi").at(i.loc))?;
                if let Some(choice) = ir.refined.get(&v) {
                    // Block numbers can change after pruning. Result IDs cannot.
                    if choice.phi != id || ir.ty(v)? != ir.ty(id)? {
                        return Err(invalid("misplaced phi refinement").at(i.loc));
                    }
                } else if unique.insert((p, id)) {
                    roots.push((p, b, i));
                }
            }
        }
    }
    if roots.is_empty() {
        return Ok((proof, vec![]));
    }
    // Charge every distinct transfer, including loop-carried uses.
    let mut work = ir.values.len().saturating_add(ir.blocks.len());
    for block in &ir.blocks {
        work = work.saturating_add(block.exit.targets().len());
        for i in &block.code {
            work = work.saturating_add(i.args.len() + 1);
        }
    }
    let mut remaining = 16_000_000 / work;
    if roots.len() > remaining {
        return Err(unsupported("guarded phi analysis budget"));
    }
    let graph = Graph::new(ir)?;
    let mut pending = vec![];
    for &(p, b, i) in &roots {
        let id = i.result.unwrap();
        if graph.position[p] == usize::MAX {
            continue;
        }
        if super::wave::leader_input(ir, &graph.defs, p, b, i) {
            proof.leader_only.insert(id);
        } else {
            pending.push((p, b, id));
        }
    }
    let mut checked = BTreeSet::new();
    let mut parents = BTreeMap::<Edge, Vec<Edge>>::new();
    let mut observations = Vec::new();
    // Sibling phis often arrive together, interleaved across two or more
    // predecessors. Only the immutable reachability facts depend solely on
    // the block pair. Keep a bounded window local to this exact SSA graph.
    let mut flows = Vec::new();
    while let Some((from, to, value)) = pending.pop() {
        let edge = (from, value);
        if !checked.insert(edge) {
            continue;
        }
        remaining = remaining
            .checked_sub(1)
            .ok_or_else(|| unsupported("guarded phi analysis budget"))?;
        let first = pending.len();
        let key = (from, to);
        let flow = match flows.iter().find(|(pair, _)| *pair == key) {
            Some((_, flow)) => flow,
            None => {
                if flows.len() == 4 {
                    flows.remove(0);
                }
                flows.push((key, edge::Flow::new(&graph, from, to)));
                &flows.last().unwrap().1
            }
        };
        // Still charge and follow each value separately, in original order.
        match flow.follow(&graph, value, &mut pending, &mut proof) {
            Ok(true) if unique.contains(&edge) => {
                proof.carried.insert(value);
            }
            Ok(_) => (),
            Err(why) => observations.push((edge, why)),
        }
        for &(p, _, id) in &pending[first..] {
            parents.entry((p, id)).or_default().push(edge);
        }
    }
    let mut reaches = BTreeMap::new();
    for (index, &(edge, _)) in observations.iter().enumerate() {
        let mut stack = vec![edge];
        while let Some(e) = stack.pop() {
            if let std::collections::btree_map::Entry::Vacant(slot) = reaches.entry(e) {
                slot.insert(index);
                stack.extend(parents.remove(&e).unwrap_or_default());
            }
        }
    }
    let mut choices = vec![];
    for (p, b, i) in roots {
        let id = i.result.unwrap();
        let Some(&n) = reaches.get(&(p, id)) else {
            continue;
        };
        let ((from, value), why) = &observations[n];
        let via = if (*from, *value) == (p, id) {
            String::new()
        } else {
            format!(" via phi %{value} from block {from}")
        };
        let ty = match ir.ty(id)? {
            BOOL => "i1",
            UINT => "i32",
            ULONG => "i64",
            FLOAT => "float",
            DOUBLE => "double",
            MIN_FLOAT => "half",
            _ => return Err(unsupported("non-scalar undef phi input").at(i.loc)),
        };
        choices.push(PhiRefinement {
            entry: ir.entry.clone(),
            block: b,
            instruction: i.loc.instruction,
            phi: id,
            predecessor: p,
            ty,
            bits: 0,
            reason: format!(
                "{}: possibly live undef for phi %{id} from block {p} (may reach {why}{via})",
                i.loc
            ),
        });
    }
    Ok((proof, choices))
}

pub(super) fn verify(ir: &Shader) -> Result<Proof> {
    let (proof, choices) = analyze(ir)?;
    if let Some(edge) = choices.first() {
        return Err(unsupported(&edge.reason));
    }
    Ok(proof)
}

/// Check the actual graph again after each rewrite. A pruned incoming
/// operand remains in the source report but cannot influence this graph.
pub(super) fn recheck(ir: &Shader, plan: &Plan) -> Result<()> {
    verify(ir)?;
    if !ir.refined.is_empty() || ir.refined_control_points {
        let roots = ir
            .blocks
            .iter()
            .flat_map(|b| &b.code)
            .filter(|i| {
                matches!(i.op, Op::Phi(_)) && i.args.iter().any(|v| ir.refined.contains_key(v))
            })
            .filter_map(|i| i.result)
            .collect();
        safety::check(ir, plan, roots)?;
    }
    Ok(())
}

/// LLVM 3.7 allows a particular bit pattern at a use of undef. DXC permits
/// this operand on PHIs. Never mutate a shared constant (it can also denote
/// absent intrinsic operands), or feed the choice to any proof as a fact.
pub(super) fn refine(ir: &mut Shader, plan: &Plan) -> Result<()> {
    let (_, choices) = analyze(ir)?;
    safety::check(ir, plan, choices.iter().map(|e| e.phi).collect())?;
    for choice in choices {
        let ty = ir.ty(choice.phi)?;
        let i = ir.blocks[choice.block]
            .code
            .get_mut(choice.instruction)
            .ok_or_else(|| invalid("missing instruction for refinement"))?;
        let Op::Phi(pred) = &i.op else {
            return Err(invalid("missing phi for refinement"));
        };
        let fresh = ir.values.len();
        let mut found = false;
        for (&p, v) in pred.iter().zip(&mut i.args) {
            if p == choice.predecessor {
                if i.result != Some(choice.phi)
                    || ir.values[*v].ty != ty
                    || !matches!(ir.values[*v].data, Data::Undef)
                {
                    return Err(invalid("expected explicit typed undef phi operand").at(i.loc));
                }
                *v = fresh;
                found = true;
            }
        }
        if !found {
            return Err(invalid("missing predecessor for refinement").at(i.loc));
        }
        ir.values.push(Value {
            ty,
            data: Data::Undef,
        });
        ir.refined.insert(fresh, choice);
    }
    Ok(())
}
