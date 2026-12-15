//! Schedule a bounded tree of fast scalar products for output data.
//!
//! Order terms by their definitions and nest from the last pair towards
//! the first. Each consumed product has one use. Retain all input loads,
//! the last rounded product, and the verified SSA for other analyses.
use super::*;
use crate::native_dxil::{bindings::Plan, wave};
use crate::DescriptorRangeType as Class;

#[derive(Clone, Debug)]
pub(in crate::native_dxil) struct Chain {
    products: Vec<[Id; 2]>,
    last: Id,
}

impl Chain {
    pub(in crate::native_dxil) fn expression(&self, ir: &Shader) -> Result<String> {
        let mut text = value(ir, self.last)?;
        for &[a, b] in self.products.iter().rev() {
            text = format!("fma({}, {}, {text})", value(ir, a)?, value(ir, b)?);
        }
        Ok(text)
    }
}

const OUTPUT: u8 = 1;
const OTHER: u8 = 2;

#[derive(Default, Clone, Copy)]
struct Usage {
    count: usize,
    sinks: u8,
    summed: bool,
}

// Mark *all* uses backwards, independent of block order. This permits
// merges on the way to a store. Comparisons, addresses, masks, precise
// operations, wave inputs, and unknown consumers veto a shared producer.
// A cycle with no path to an output is also ineligible.
fn usages(ir: &Shader) -> Vec<Usage> {
    let mut uses = vec![Usage::default(); ir.values.len()];
    let mut through: Vec<&[Id]> = vec![&[]; uses.len()];
    let mut work = Vec::new();
    for b in &ir.blocks {
        for i in &b.code {
            let forward = i.result.filter(|&v| match i.op {
                Op::Cast(11) => ir.values[v].ty == UINT && ir.values[i.args[0]].ty == FLOAT,
                Op::Phi(_)
                | Op::Dx {
                    opcode: 35 | 36, ..
                } => ir.values[v].ty == FLOAT,
                Op::Binary { code: 0..=2, flags } => ir.values[v].ty == FLOAT && fast(flags),
                _ => false,
            });
            if let Some(v) = forward {
                through[v] = &i.args;
            }
            for (k, &v) in i.args.iter().enumerate() {
                uses[v].count += 1;
                uses[v].summed |= matches!(i.op, Op::Binary { code: 0, .. });
                if forward.is_some() {
                    continue;
                }
                let data = match i.op {
                    Op::Dx { opcode: 67, .. } => (4..8).contains(&k),
                    Op::Dx {
                        opcode: 69 | 140, ..
                    } => {
                        (3..7).contains(&k)
                            && ir.uint(i.args[7]).is_ok_and(|m| m & (1 << (k - 3)) != 0)
                    }
                    _ => false,
                };
                work.push((v, if data { OUTPUT } else { OTHER }));
            }
        }
        if let Some(v) = b.exit.operand() {
            uses[v].count += 1;
            work.push((v, OTHER));
        }
    }
    while let Some((v, kind)) = work.pop() {
        if uses[v].sinks & kind == 0 {
            uses[v].sinks |= kind;
            for &src in through[v] {
                work.push((src, kind));
            }
        }
    }
    uses
}

struct Node {
    pos: usize,
    code: u32,
    args: [Id; 2],
}

type Nodes = BTreeMap<Id, Node>;

#[derive(Default)]
struct Tree {
    sums: Vec<Id>,
    terms: Vec<Id>,
}

impl Tree {
    // Stop before descending into the ninth term. The count of internal
    // nodes also bounds recursion on a skewed sum.
    fn collect(&mut self, nodes: &Nodes, uses: &[Usage], v: Id) -> bool {
        let Some(node) = nodes.get(&v) else {
            return false;
        };
        if !self.sums.is_empty() && uses[v].count != 1 {
            return false;
        }
        match node.code {
            2 => {
                self.terms.push(v);
                true
            }
            0 if self.sums.len() < 7 => {
                self.sums.push(v);
                node.args.iter().all(|&src| self.collect(nodes, uses, src))
            }
            _ => false,
        }
    }

    fn plan(
        nodes: &Nodes,
        uses: &[Usage],
        root: Id,
        actions: &mut BTreeMap<Id, Action>,
    ) -> Option<usize> {
        let mut tree = Self::default();
        if !tree.collect(nodes, uses, root) || tree.terms.len() < 4 {
            return None;
        }
        tree.terms.sort_unstable_by_key(|id| nodes[id].pos);
        // Bound the additional lifetime of the multiplicands.
        if nodes[&root].pos - nodes[&tree.terms[0]].pos > 96 {
            return None;
        }
        let last = tree.terms.pop()?;
        let n = tree.terms.len();
        let products = tree.terms.iter().map(|v| nodes[v].args).collect();
        for v in tree.terms {
            actions.insert(v, Action::Product);
        }
        for v in tree.sums.into_iter().skip(1) {
            actions.insert(v, Action::Intermediate);
        }
        actions.insert(root, Action::Chain(Chain { products, last }));
        Some(n)
    }
}

// Prefer extending a dependent multiply-add chain. Break ties in
// definition order. Subtraction preserves which operand is negated.
fn pair(nodes: &Nodes, uses: &[Usage], sum: &Node) -> Option<(Id, Fused)> {
    let (side, product) = sum
        .args
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, v)| uses[v].count == 1 && nodes.get(&v).is_some_and(|n| n.code == 2))
        .min_by_key(|&(_, v)| {
            let term = &nodes[&v];
            let chained = term
                .args
                .iter()
                .any(|a| nodes.get(a).is_some_and(|n| n.code < 2));
            (!chained, term.pos)
        })?;
    let [x, y] = nodes[&product].args;
    let z = sum.args[1 - side];
    let sign = match (sum.code, side) {
        (0, _) => Sign::Add,
        (_, 0) => Sign::SubtractAddend,
        _ => Sign::SubtractProduct,
    };
    Some((product, Fused { x, y, z, sign }))
}

pub(in crate::native_dxil) fn derive(
    ir: &Shader,
    plan: &Plan,
    changes: &mut Vec<Optimization>,
) -> BTreeMap<Id, Action> {
    let mut actions = BTreeMap::new();
    if !ir.can_refactor_float
        || ir.disable_optimizations
        || !wave::is_compute(ir)
        || !ir.refined.is_empty()
        // A later load can turn a stored bit into an address or branch
        // condition. Even distinct UAV selections can name the same data.
        || plan.access.iter().any(|r| {
            r.class == Class::Uav
                && (r.read || r.atomic || r.globally_coherent || r.index_value.is_some()
                    || r.guarded_index() || r.nonuniform)
        })
    {
        return actions;
    }
    let uses = usages(ir);
    let mut consumed = vec![0usize; uses.len()];
    for b in &ir.blocks {
        let mut nodes = Nodes::new();
        for (pos, i) in b.code.iter().enumerate() {
            let (
                Some(v),
                Op::Binary {
                    code: code @ 0..=2,
                    flags,
                },
                &[x, y],
            ) = (i.result, &i.op, i.args.as_slice())
            else {
                continue;
            };
            if ir.values[v].ty == FLOAT
                && fast(*flags)
                && uses[v].sinks == OUTPUT
                && !ir.undef(x)
                && !ir.undef(y)
            {
                nodes.insert(
                    v,
                    Node {
                        pos,
                        code: *code,
                        args: [x, y],
                    },
                );
            }
        }
        if nodes.len() < 7 {
            continue;
        }
        // An operand belongs to the nested computation only if all of its
        // users are already in the selected trees in this block. In
        // particular a shared intermediate cannot change another result.
        for i in b.code.iter().rev() {
            let Some(v) = i.result else { continue };
            let Some(n) = nodes.get(&v) else { continue };
            if n.code == 0 && !uses[v].summed {
                if let Some(count) = Tree::plan(&nodes, &uses, v, &mut actions) {
                    changes.push(Optimization::inst(
                        "ordered_products",
                        i,
                        format!("contract {count} products in a store-only scalar sum"),
                    ));
                }
            }
            if !actions.contains_key(&v) {
                if consumed[v] == 0 || consumed[v] != uses[v].count {
                    continue;
                }
                if n.code < 2 {
                    if let Some((p, sum)) = pair(&nodes, &uses, n) {
                        actions.insert(p, Action::Product);
                        actions.insert(v, Action::Sum(sum));
                        changes.push(Optimization::inst(
                            "ordered_products",
                            i,
                            format!("contract private product v{p} in a scalar sum input"),
                        ));
                    }
                }
            }
            for &a in &n.args {
                if nodes.contains_key(&a) {
                    consumed[a] += 1;
                }
            }
        }
    }
    actions
}
