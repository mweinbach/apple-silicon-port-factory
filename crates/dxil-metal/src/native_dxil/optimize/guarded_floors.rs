//! Remove float-to-uint saturation only inside the true region of a pair of
//! ordered comparisons. Prove a residual recurrence independently. No loads,
//! branches, barriers or wave operations move.
use super::*;
use crate::native_dxil::wave;
use std::collections::BTreeSet;

#[derive(Default, PartialEq, Eq)]
pub(in super::super) struct GuardedFloors {
    casts: BTreeSet<Id>,
    masks: BTreeSet<Id>,
}

struct Analysis<'a> {
    ir: &'a Shader,
    plan: &'a Plan,
    pred: Vec<Vec<usize>>,
    parent: Vec<Option<usize>>,
    defs: Vec<Option<(usize, &'a Inst)>>,
    regions: BTreeMap<Id, Vec<usize>>,
}

impl Analysis<'_> {
    fn def(&self, id: Id) -> Option<&Inst> {
        self.defs.get(id)?.map(|(_, i)| i)
    }

    // A positive conjunction implies each individual comparison. Ignore
    // unrelated leaves. Bound the walk even for shared boolean DAGs.
    fn checks(&self, roots: &[Id]) -> BTreeSet<Id> {
        let mut lower = BTreeSet::new();
        let mut upper = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut stack = roots.to_vec();
        while let Some(id) = stack.pop() {
            if seen.len() >= 64 || !seen.insert(id) {
                continue;
            }
            let Some(i) = self.def(id) else { continue };
            let &[x, y] = i.args.as_slice() else { continue };
            if self.ir.values[id].ty != BOOL {
                continue;
            }
            match i.op {
                Op::Binary { code: 10, flags: 0 } => stack.extend([x, y]),
                Op::Compare { predicate: 3, .. }
                    if self.ir.values[x].ty == FLOAT && bits(&self.ir.values, y) == Some(0) =>
                {
                    lower.insert(x);
                }
                Op::Compare { predicate: 4, .. } if self.ir.values[x].ty == FLOAT => {
                    // uint-to-float may round up to 2^32. Strict < excludes
                    // that endpoint, and ordered comparisons exclude NaNs.
                    if let Some(Inst {
                        op: Op::Cast(5),
                        args,
                        ..
                    }) = self.def(y)
                    {
                        if let &[extent] = args.as_slice() {
                            if self.ir.values[extent].ty == UINT {
                                upper.insert(x);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        lower.retain(|x| upper.contains(x) && self.def(*x).is_some());
        lower
    }

    // Recognize either two successive true edges, or a short-circuit
    // join phi [false, test], [upper, rhs]. The latter may be true only
    // through rhs. A second entry to rhs invalidates that inference.
    fn facts(&self, b: usize, cond: Id) -> BTreeSet<Id> {
        if let [from] = self.pred[b][..] {
            if let Exit::Branch {
                cond: first,
                yes,
                no,
            } = self.ir.blocks[from].exit
            {
                if b != 0 && yes == b && no != b {
                    return self.checks(&[first, cond]);
                }
            }
        }
        if let Some(Inst {
            op: Op::Phi(edges),
            args,
            ..
        }) = self.def(cond)
        {
            if self.defs[cond].is_some_and(|(at, _)| at == b)
                && b != 0
                && self.pred[b].len() == 2
                && edges.len() == 2
                && args.len() == 2
            {
                for k in 0..2 {
                    let (test, rhs) = (edges[k], edges[1 - k]);
                    if test == rhs
                        || test == b
                        || rhs == b
                        || rhs == 0
                        || !self.pred[b].contains(&test)
                        || !self.pred[b].contains(&rhs)
                        || self.pred[rhs] != [test]
                        || bits(&self.ir.values, args[k]) != Some(0)
                        || !matches!(self.ir.blocks[rhs].exit, Exit::Jump(to) if to == b)
                    {
                        continue;
                    }
                    if let Exit::Branch {
                        cond: first,
                        yes,
                        no,
                    } = self.ir.blocks[test].exit
                    {
                        if yes == rhs && no == b {
                            return self.checks(&[first, args[1 - k]]);
                        }
                    }
                }
            }
        }
        self.checks(&[cond])
    }

    fn floor(&self, id: Id) -> Option<Id> {
        let i = self.def(id)?;
        let &[x] = i.args.as_slice() else { return None };
        (matches!(i.op, Op::Dx { opcode: 27, .. })
            && self.ir.values[id].ty == FLOAT
            && self.ir.values[x].ty == FLOAT)
            .then_some(x)
    }

    fn guarded(&self, floor: Id) -> bool {
        let Some(x) = self.floor(floor) else {
            return false;
        };
        let b = self.defs[floor].unwrap().0;
        self.regions.get(&x).is_some_and(|roots| {
            roots
                .iter()
                .any(|&entry| cfg::dominates(&self.parent, entry, b))
        })
    }

    // For finite x >= 0, x - floor(x) is in [0, 1). Below one the
    // subtraction is by zero. Otherwise the two operands are within
    // a factor of two and their difference is exactly representable.
    fn residual(&self, id: Id) -> Option<Id> {
        let i = self.def(id)?;
        let &[x, floor] = i.args.as_slice() else {
            return None;
        };
        (matches!(i.op, Op::Binary { code: 1, .. })
            && self.floor(floor) == Some(x)
            && !self.plan.fusions.contains_key(&id)
            && !self.plan.fusions.contains_key(&x))
        .then_some(floor)
    }

    fn factor(&self, product: Id) -> Option<(Id, u32)> {
        let mul = self.def(product)?;
        let &[input, scale] = mul.args.as_slice() else {
            return None;
        };
        if !matches!(mul.op, Op::Binary { code: 2, .. }) || self.ir.values[scale].ty != FLOAT {
            return None;
        }
        // For a small integer radix r, the largest binary32 below one
        // gives r - r*2^-24. This lies at least one ULP below r at powers
        // of two and strictly below the rounding midpoint otherwise.
        let bits = bits(&self.ir.values, scale)?;
        let radix = (2u32..=32).find(|&r| (r as f32).to_bits() == bits)?;
        Some((input, radix))
    }

    fn digit_max(&self, floor: Id) -> Option<u32> {
        let product = self.floor(floor)?;
        // Rotation changes phi(residuals) * r into phi(residuals * r).
        // Require both real edge products, the same literal radix and
        // the original seed and backedge proof. Never infer a bound
        // merely because a selector is marked as rotated.
        let rotated = self
            .plan
            .rotated_exits
            .as_ref()
            .is_some_and(|r| r.carries(product));
        let (input, radix) = if rotated {
            let phi = self.def(product)?;
            let &seed = phi.args.first()?;
            (product, self.factor(seed)?.1)
        } else {
            self.factor(product)?
        };
        let (header, phi) = self.defs[input]?;
        let Op::Phi(edges) = &phi.op else { return None };
        if header == 0
            || self.pred[header].len() != 2
            || edges.len() != 2
            || phi.args.len() != 2
            || edges[0] == edges[1]
            || edges.iter().any(|e| !self.pred[header].contains(e))
        {
            return None;
        }
        let mut seed = false;
        let mut step = false;
        for (&edge, &value) in edges.iter().zip(&phi.args) {
            let value = if rotated {
                let (v, r) = self.factor(value)?;
                if r != radix || self.plan.fusions.contains_key(&value) {
                    return None;
                }
                v
            } else {
                value
            };
            let base = self.residual(value)?;
            if cfg::dominates(&self.parent, header, edge) {
                if base != floor {
                    return None;
                }
                step = true;
            } else {
                if !self.guarded(base) {
                    return None;
                }
                seed = true;
            }
        }
        (seed && step).then_some(radix - 1)
    }
}

// Propagate inclusive maxima through nonwrapping mixed-radix indices.
// Missing facts (including backedges) leave every mask in place.
fn bound(ir: &Shader, maxima: &BTreeMap<Id, u32>, i: &Inst) -> Option<u32> {
    let &[x, y] = i.args.as_slice() else {
        return None;
    };
    if !maxima.contains_key(&x) && !maxima.contains_key(&y) {
        return None;
    }
    let upper = |v| maxima.get(&v).copied().or_else(|| bits(&ir.values, v));
    let (x, y) = (upper(x)?, upper(y)?);
    match i.op {
        Op::Binary { code: 0, flags: 0 } => x.checked_add(y),
        Op::Binary { code: 2, flags: 0 } => x.checked_mul(y),
        _ => None,
    }
}

impl GuardedFloors {
    pub(in super::super) fn direct(&self, id: Id) -> bool {
        self.casts.contains(&id)
    }

    pub(in super::super) fn omit_mask(&self, id: Id) -> bool {
        self.masks.contains(&id)
    }

    pub(in super::super) fn verify(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        if !(self.casts.is_empty() && self.masks.is_empty())
            && *self != Self::derive(ir, plan, &mut Vec::new())
        {
            return Err(invalid("guarded floor proof changed before emission"));
        }
        Ok(())
    }

    pub(in super::super) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> Self {
        let mut proof = Self::default();
        if ir.disable_optimizations
            || !wave::is_compute(ir)
            || plan.memory.masked_sync.is_some()
            || !ir.refined.is_empty()
        {
            return proof;
        }
        let Ok(order) = cfg::order(&ir.blocks) else {
            return proof;
        };
        let Ok(pred) = cfg::predecessors(&ir.blocks) else {
            return proof;
        };
        let parent = cfg::dominators(&order, &pred);
        let mut a = Analysis {
            ir,
            plan,
            pred,
            parent,
            defs: vec![None; ir.values.len()],
            regions: BTreeMap::new(),
        };
        for &b in &order {
            for i in &ir.blocks[b].code {
                if let Some(id) = i.result {
                    a.defs[id] = Some((b, i));
                }
            }
        }
        for &b in &order {
            if let Exit::Branch { cond, yes, no } = ir.blocks[b].exit {
                if yes != 0 && yes != no && a.pred[yes] == [b] {
                    for x in a.facts(b, cond) {
                        a.regions.entry(x).or_default().push(yes);
                    }
                }
            }
        }
        if a.regions.is_empty() {
            return proof;
        }
        let mut maxima = BTreeMap::new();
        for i in order.iter().flat_map(|&b| &ir.blocks[b].code) {
            let Some(id) = i.result else { continue };
            if ir.values[id].ty != UINT {
                continue;
            }
            let why = match (&i.op, i.args.as_slice()) {
                (Op::Cast(3), &[floor]) => {
                    let reason = if a.guarded(floor) {
                        "ordered interval contains only representable unsigned floors"
                    } else if let Some(limit) = a.digit_max(floor) {
                        maxima.insert(id, limit);
                        "residual backedge preserves a bounded unsigned digit"
                    } else {
                        continue;
                    };
                    proof.casts.insert(id);
                    reason
                }
                (Op::Binary { code: 10, flags: 0 }, &[x, mask]) => {
                    let Some(mask) = bits(&ir.values, mask) else {
                        continue;
                    };
                    if !mask.wrapping_add(1).is_power_of_two()
                        || !maxima.get(&x).is_some_and(|&top| top <= mask)
                    {
                        continue;
                    }
                    proof.masks.insert(id);
                    "checked mixed-radix index already fits the low bits"
                }
                _ => {
                    if let Some(top) = bound(ir, &maxima, i) {
                        maxima.insert(id, top);
                    }
                    continue;
                }
            };
            changes.push(Optimization::inst("guarded_floors", i, why));
        }
        proof
    }
}
