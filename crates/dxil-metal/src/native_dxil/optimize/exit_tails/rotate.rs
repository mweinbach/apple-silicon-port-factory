//! Keep the exact rounded product on loop inputs when every terminal
//! projection needs it. An early exit through a private copy of that
//! projection can then use the current state without a second product.
use super::*;
mod shape;
use shape::Region;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chain {
    seed: Id,
    step: Id,
    header: Id,
    inside: Id,
    output: Id,
}

struct Axis {
    state: Chain,
    first: Id,
    next: Id,
    factor: Id,
    bits: u32,
    flags: u32,
}

pub(in crate::native_dxil) struct Rotation {
    index: Chain,
    offset: Id,
    sums: Vec<(Id, bool)>,
    axes: Vec<Axis>,
    sites: Vec<(Location, Option<Id>, usize, Id)>,
}

fn local(ir: &Shader, b: usize, v: Id) -> Option<&Inst> {
    ir.blocks.get(b)?.code.iter().find(|i| i.result == Some(v))
}

fn incoming(i: &Inst, from: usize) -> Option<Id> {
    let Op::Phi(pred) = &i.op else { return None };
    i.args.get(pred.iter().position(|&p| p == from)?).copied()
}

fn sum(i: &Inst) -> Option<(Id, Id)> {
    let &[a, b] = i.args.as_slice() else {
        return None;
    };
    matches!(i.op, Op::Binary { code: 0, flags: 0 }).then_some((a, b))
}

fn product(i: &Inst) -> Option<(Id, Id, u32)> {
    let Op::Binary { code: 2, flags } = i.op else {
        return None;
    };
    let &[x, k] = i.args.as_slice() else {
        return None;
    };
    Some((x, k, flags))
}

fn untag(ir: &Shader, b: usize, v: Id) -> Option<(Id, bool)> {
    let i = local(ir, b, v)?;
    if matches!(i.op, Op::Phi(_)) {
        return Some((v, false));
    }
    let &[x, mask] = i.args.as_slice() else {
        return None;
    };
    (matches!(i.op, Op::Binary { code: 10, flags: 0 }) && ir.uint(mask).ok()? == i32::MAX as u32)
        .then_some((x, true))
}

fn counts(ir: &Shader, plan: &Plan) -> Vec<usize> {
    let mut uses = vec![0usize; ir.values.len()];
    for block in &ir.blocks {
        for &v in block.code.iter().flat_map(|i| &i.args) {
            uses[v] += 1;
        }
        if let Some(v) = block.exit.operand() {
            uses[v] += 1;
        }
    }
    // Keep compiler-only descriptor dependencies outside the changed state.
    for &v in plan.mip_extents.values() {
        if let Some(u) = uses.get_mut(v) {
            *u = usize::MAX;
        }
    }
    uses
}

fn eligible(plan: &Plan) -> bool {
    plan.memory.masked_sync.is_none()
        && plan.fusions.is_empty()
        && plan
            .access
            .iter()
            .all(|a| a.index_value.is_none() && !a.guarded_index())
}

impl Region {
    /// Reuse the existing tree equivalence proof. If that pass has already
    /// run, these pairs are exactly its new boundary PHIs.
    fn inputs(&self, ir: &Shader, pred: &[Vec<usize>], uses: &[usize]) -> Option<Vec<(Id, Id)>> {
        let (pairs, left, right) = if pred[self.join].len() == 3 {
            let tail = Pair {
                ir,
                uses,
                a: self.out,
                b: self.early,
            }
            .plan(self.join)?;
            (
                tail.inputs,
                tail.left.into_keys().collect::<BTreeSet<_>>(),
                tail.right,
            )
        } else {
            let mut pairs = Vec::new();
            for i in &ir.blocks[self.join].code {
                if !matches!(i.op, Op::Phi(_)) {
                    break;
                }
                if pairs.len() == 8 {
                    return None;
                }
                pairs.push((incoming(i, self.out)?, incoming(i, self.early)?));
            }
            (pairs, BTreeSet::new(), BTreeSet::new())
        };
        // Only one wrapping add is allowed on the private early edge.
        // Do not introduce another product, read or observable instruction
        // from the ordinary exit on that path.
        for (b, tree, normal) in [(self.out, left, true), (self.early, right, false)] {
            let mut rest = 0;
            for i in &ir.blocks[b].code {
                let id = i.result?;
                if uses[id] == usize::MAX {
                    return None;
                }
                if tree.contains(&id) {
                    continue;
                }
                if !scalar(ir, i) {
                    return None;
                }
                if normal {
                    match i.op {
                        Op::Phi(_) => (),
                        Op::Binary {
                            code: 0 | 10,
                            flags: 0,
                        } if ir.ty(id).ok()? == UINT => (),
                        Op::Binary { code: 2, .. } if pairs.iter().any(|&(x, _)| x == id) => (),
                        _ => return None,
                    }
                } else {
                    sum(i)?;
                    rest += 1;
                }
            }
            if !normal && rest != 1 {
                return None;
            }
        }
        Some(pairs)
    }

    fn prove(&self, ir: &Shader, pred: &[Vec<usize>], uses: &[usize]) -> Option<Rotation> {
        let mut axes = Vec::new();
        let mut sums = Vec::new();
        let mut tag = None;
        let mut changed = BTreeSet::new();
        for (x, y) in self.inputs(ir, pred, uses)? {
            if ir.ty(x).ok()? != ir.ty(y).ok()? {
                return None;
            }
            match ir.ty(x).ok()? {
                FLOAT => {
                    let (out, factor, flags) = product(local(ir, self.out, x)?)?;
                    let state = self.chain(ir, out)?;
                    if product(local(ir, self.probe, y)?)? != (state.header, factor, flags)
                        || ir.ty(factor).ok()? != FLOAT
                        || ir.undef(state.seed)
                        || ir.undef(state.step)
                    {
                        return None;
                    }
                    let bits = u32::try_from(ir.bits(factor).ok()?).ok()?;
                    if !f32::from_bits(bits).is_normal() {
                        return None;
                    }
                    // No other consumer can observe that these PHIs now
                    // hold products instead of their unscaled inputs.
                    if uses[x] > 64
                        || uses[y] > 64
                        || uses[state.header] != 2
                        || uses[state.inside] != 1
                        || uses[state.output] != 1
                        || [state.header, state.inside, state.output, x, y]
                            .into_iter()
                            .any(|v| !changed.insert(v))
                    {
                        return None;
                    }
                    axes.push(Axis {
                        state,
                        first: y,
                        next: x,
                        factor,
                        bits,
                        flags,
                    });
                }
                UINT => {
                    let (v, k) = sum(local(ir, self.out, x)?)?;
                    let (raw, masked) = untag(ir, self.out, v)?;
                    let index = self.chain(ir, raw)?;
                    if sum(local(ir, self.early, y)?)? != (index.header, k)
                        || ir.undef(k)
                        || tag.replace((index, k)).is_some_and(|p| p != (index, k))
                    {
                        return None;
                    }
                    sums.push((x, masked));
                }
                _ => return None,
            }
        }
        let (index, offset) = tag?;
        self.nonnegative(ir, index)?;
        let inner = &ir.blocks[self.inner].code;
        if axes.is_empty()
            || inner.len() != axes.len() + 1
            || axes
                .iter()
                .any(|a| changed.contains(&a.state.seed) || changed.contains(&a.state.step))
        {
            return None;
        }
        Some(Rotation {
            index,
            offset,
            sums,
            axes,
            sites: Vec::new(),
        })
    }

    fn apply(&self, ir: &mut Shader, proof: &Rotation) {
        let mut replace = BTreeMap::new();
        for a in &proof.axes {
            replace.insert(a.first, a.state.header);
            replace.insert(a.next, a.state.output);
        }
        // Each replacement PHI dominates the corresponding product. Do
        // this before introducing new uses of the two moved IDs.
        for block in &mut ir.blocks {
            for i in &mut block.code {
                for v in &mut i.args {
                    if let Some(&r) = replace.get(v) {
                        *v = r;
                    }
                }
            }
        }
        for axis in &proof.axes {
            let s = axis.state;
            for (from, to, id, input) in [
                (self.probe, self.gate, axis.first, s.seed),
                (self.out, self.latch, axis.next, s.step),
            ] {
                let code = &mut ir.blocks[from].code;
                let mut i = code.remove(code.iter().position(|i| i.result == Some(id)).unwrap());
                i.args[0] = input;
                ir.blocks[to].code.push(i);
            }
            for (b, id, edge, value) in [
                (self.head, s.header, self.entry, axis.first),
                (self.head, s.header, self.latch, axis.next),
                (self.inner, s.inside, self.latch, axis.next),
                (self.out, s.output, self.gate, axis.first),
            ] {
                let i = ir.blocks[b]
                    .code
                    .iter_mut()
                    .find(|i| i.result == Some(id))
                    .unwrap();
                let Op::Phi(edges) = &i.op else {
                    unreachable!()
                };
                i.args[edges.iter().position(|&p| p == edge).unwrap()] = value;
            }
        }
        // Every ordinary early input is the current loop state. The
        // missing-child edge is now precisely the same parallel copy.
        for i in &mut ir.blocks[self.inner].code {
            let v = incoming(i, self.head).unwrap();
            let Op::Phi(pred) = &mut i.op else {
                unreachable!()
            };
            pred.push(self.probe);
            i.args.push(v);
        }
        let Exit::Branch { yes, .. } = &mut ir.blocks[self.probe].exit else {
            unreachable!()
        };
        *yes = self.inner;
    }
}

impl Rotation {
    pub(in crate::native_dxil) fn carries(&self, id: Id) -> bool {
        self.axes.iter().any(|a| a.state.header == id)
    }

    // Record the exact uses of each replacement, including operand order.
    // A changed floor input might still have an independent guard, so
    // verifying just the range proof cannot certify the substitution.
    fn sites(&self, ir: &Shader) -> Vec<(Location, Option<Id>, usize, Id)> {
        let mut sites = Vec::new();
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            for (n, &v) in i.args.iter().enumerate() {
                if self
                    .axes
                    .iter()
                    .any(|a| v == a.state.header || v == a.state.output)
                {
                    sites.push((i.loc, i.result, n, v));
                }
            }
        }
        sites
    }

    pub(in crate::native_dxil::optimize) fn seal(&mut self, ir: &Shader) {
        self.sites = self.sites(ir);
    }

    fn valid(&self, ir: &Shader, r: &Region, uses: &[usize]) -> Option<()> {
        if r.chain(ir, self.index.output)? != self.index || self.sites(ir) != self.sites {
            return None;
        }
        r.nonnegative(ir, self.index)?;
        for &(id, masked) in &self.sums {
            let (v, off) = sum(local(ir, r.out, id)?)?;
            if off != self.offset || untag(ir, r.out, v)? != (self.index.output, masked) {
                return None;
            }
        }
        for a in &self.axes {
            let s = a.state;
            if uses[a.first] != 2
                || uses[a.next] != 2
                || uses[s.inside] != 1
                || uses[s.header] == usize::MAX
                || uses[s.output] == usize::MAX
                || [
                    s.seed, s.step, s.header, s.inside, s.output, a.first, a.next, a.factor,
                ]
                .into_iter()
                .any(|v| ir.ty(v).ok() != Some(FLOAT) || ir.undef(v))
                || r.chain(ir, s.output)?
                    != (Chain {
                        seed: a.first,
                        step: a.next,
                        ..s
                    })
                || ir.bits(a.factor).ok()? != u64::from(a.bits)
                || product(local(ir, r.gate, a.first)?)? != (s.seed, a.factor, a.flags)
                || product(local(ir, r.latch, a.next)?)? != (s.step, a.factor, a.flags)
            {
                return None;
            }
        }
        Some(())
    }

    pub(in crate::native_dxil) fn verify(&self, ir: &Shader, plan: &Plan) -> Result<()> {
        let msg = || invalid("rotated exit proof changed before emission");
        if !eligible(plan) {
            return Err(msg());
        }
        let order = cfg::verify(ir)?;
        let pred = cfg::predecessors(&ir.blocks)?;
        let loops = cfg::natural_loops(&ir.blocks, &order, &pred).ok_or_else(msg)?;
        let allowed = independent_exits(ir, &loops, &order, &pred).ok_or_else(msg)?;
        let head = loops
            .keys()
            .copied()
            .find(|&b| local(ir, b, self.index.header).is_some())
            .ok_or_else(msg)?;
        let region = Region::find(ir, &loops, &pred, &allowed, head, true).ok_or_else(msg)?;
        self.valid(ir, &region, &counts(ir, plan)).ok_or_else(msg)
    }
}

pub(in crate::native_dxil::optimize) fn fold(
    ir: &mut Shader,
    plan: &Plan,
    log: &mut Vec<Optimization>,
) -> Result<Option<Rotation>> {
    if !eligible(plan)
        || !wave::is_compute(ir)
        || ir.blocks.iter().any(|b| {
            b.exit
                .operand()
                .is_some_and(|v| bits(&ir.values, v).is_some())
        })
    {
        return Ok(None);
    }
    let pred = cfg::predecessors(&ir.blocks)?;
    let order = cfg::order(&ir.blocks)?;
    let Some(loops) = cfg::natural_loops(&ir.blocks, &order, &pred) else {
        return Ok(None);
    };
    let Some(allowed) = independent_exits(ir, &loops, &order, &pred) else {
        return Ok(None);
    };
    let uses = counts(ir, plan);
    for &head in loops.keys() {
        let Some(region) = Region::find(ir, &loops, &pred, &allowed, head, false) else {
            continue;
        };
        let Some(proof) = region.prove(ir, &pred, &uses) else {
            continue;
        };
        log.push(Optimization::inst(
            "rotated_exits",
            &ir.blocks[head].code[0],
            format!(
                "carry {} exact products through a shared loop exit",
                proof.axes.len()
            ),
        ));
        region.apply(ir, &proof);
        return Ok(Some(proof));
    }
    Ok(None)
}
