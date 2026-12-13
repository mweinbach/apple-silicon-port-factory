//! Share private scalar expression trees on two forward edges of a
//! multi-input join. Keep the other edge and every original operation on
//! its own path. No assumption about integer tags, alignment or FP inputs.
use super::*;
use crate::native_dxil::{graphics, wave};
use std::collections::BTreeSet;

pub(super) mod rotate;

#[cfg(test)]
mod tests;

/// Both exit transforms require lane-independent compute. A single
/// unconditional shared-memory rendezvous may precede every affected
/// block. Never move control across a barrier or a participant-sensitive
/// operation. The caller separately excludes masked synchronization.
pub(in crate::native_dxil) fn independent_exits(
    ir: &Shader,
    loops: &cfg::Loops,
    order: &[usize],
    pred: &[Vec<usize>],
) -> Option<Vec<bool>> {
    if ir.disable_optimizations
        || !wave::is_compute(ir)
        || !ir.refined.is_empty()
        || order.len() != ir.blocks.len()
    {
        return None;
    }
    let mut barrier = None;
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            if matches!(i.op, Op::Phi(_)) && i.args.iter().any(|&v| ir.undef(v)) {
                return None;
            }
            if let Op::Dx { opcode, .. } = i.op {
                if graphics::derivative(i) || wave::is_opcode(opcode) || matches!(opcode, 244..=246)
                {
                    return None;
                }
                if opcode == 80
                    && (!matches!(i.args.as_slice(), [m] if ir.uint(*m) == Ok(9))
                        || barrier.replace(b).is_some())
                {
                    return None;
                }
            }
        }
    }
    let Some(site) = barrier else {
        return Some(vec![true; ir.blocks.len()]);
    };
    if loops.values().any(|body| body.contains(&site))
        || !cfg::dominates(&cfg::joins(&ir.blocks, pred), site, 0)
    {
        return None;
    }
    let parent = cfg::dominators(order, pred);
    let mut allowed = vec![false; ir.blocks.len()];
    for &b in order {
        allowed[b] = b == site || parent[b].is_some_and(|p| allowed[p]);
    }
    allowed[site] = false;
    Some(allowed)
}

// Restrict each side to small scalar blocks. Nothing may fault, load,
// store or change control between the moved operations and their join.
fn scalar(ir: &Shader, i: &Inst) -> bool {
    if !matches!(i.result.and_then(|id| ir.ty(id).ok()), Some(UINT | FLOAT))
        || i.args.iter().any(|&v| ir.undef(v))
    {
        return false;
    }
    match i.op {
        Op::Phi(_)
        | Op::Cast(5)
        | Op::Binary {
            code: 0..=2 | 10..=12,
            ..
        } => true,
        Op::Binary { code: 7 | 8, .. } => ir.uint(i.args[1]).is_ok_and(|s| s < 32),
        _ => false,
    }
}

fn same(a: &Inst, b: &Inst) -> bool {
    match (&a.op, &b.op) {
        (Op::Binary { code: x, flags: p }, Op::Binary { code: y, flags: q }) => x == y && p == q,
        (Op::Cast(5), Op::Cast(5)) => true,
        _ => false,
    }
}

struct Tail {
    // Each moved result has exactly one use, either a parent in this
    // tree or its original join PHI. Its original left ID remains valid.
    left: BTreeMap<Id, Vec<Id>>,
    right: BTreeSet<Id>,
    inputs: Vec<(Id, Id)>,
    outputs: Vec<Id>,
}

struct Pair<'a> {
    ir: &'a Shader,
    uses: &'a [usize],
    a: usize,
    b: usize,
}

impl Pair<'_> {
    // Each recursion follows a strictly earlier instruction in both
    // arms. The block size limit bounds the stack, even on imported IR.
    fn match_value(&self, tail: &mut Tail, x: Id, y: Id) -> Option<Id> {
        let ir = self.ir;
        let ty = ir.ty(x).ok()?;
        if !matches!(ty, UINT | FLOAT) || ty != ir.ty(y).ok()? || ir.undef(x) || ir.undef(y) {
            return None;
        }
        if x == y {
            return Some(x);
        }
        let local = |b: usize, id| ir.blocks[b].code.iter().find(|i| i.result == Some(id));
        if self.uses[x] == 1 && self.uses[y] == 1 {
            if let (Some(left), Some(right)) = (local(self.a, x), local(self.b, y)) {
                if same(left, right) && left.args.len() == right.args.len() {
                    let mut args = Vec::new();
                    for (&u, &v) in left.args.iter().zip(&right.args) {
                        args.push(self.match_value(tail, u, v)?);
                    }
                    if tail.left.insert(x, args).is_some() || !tail.right.insert(y) {
                        return None;
                    }
                    return Some(x);
                }
            }
        }
        // Do not turn a literal shift, scale or mask into a runtime value.
        // Keep separate inputs when only one side shares a producer.
        if let Some(k) = bits(&ir.values, x).or_else(|| bits(&ir.values, y)) {
            return (bits(&ir.values, x) == Some(k) && bits(&ir.values, y) == Some(k)).then_some(x);
        }
        let index = match tail.inputs.iter().position(|&p| p == (x, y)) {
            Some(index) => index,
            None if tail.inputs.len() < 8 => {
                tail.inputs.push((x, y));
                tail.inputs.len() - 1
            }
            None => return None,
        };
        Some(ir.values.len() + index)
    }

    fn plan(&self, join: usize) -> Option<Tail> {
        let ir = self.ir;
        for arm in [self.a, self.b] {
            let block = &ir.blocks[arm];
            if !(4..=32).contains(&block.code.len()) || !block.code.iter().all(|i| scalar(ir, i)) {
                return None;
            }
        }
        let mut tail = Tail {
            left: BTreeMap::new(),
            right: BTreeSet::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
        };
        for i in &ir.blocks[join].code {
            let Op::Phi(edges) = &i.op else { break };
            if tail.outputs.len() == 4 || !scalar(ir, i) {
                return None;
            }
            let input = |p| edges.iter().position(|&b| b == p).map(|n| i.args[n]);
            let x = input(self.a)?;
            let value = self.match_value(&mut tail, x, input(self.b)?)?;
            if !tail.left.contains_key(&x) {
                return None;
            }
            tail.outputs.push(value);
        }
        // Two incoming jumps and fresh PHIs also have a cost. Do not
        // introduce a new block just to share one or two instructions.
        (tail.left.len() >= tail.inputs.len() + 4).then_some(tail)
    }
}

impl Tail {
    fn apply(self, ir: &mut Shader, a: usize, b: usize, join: usize) {
        let shared = ir.blocks.len();
        let loc = ir.blocks[join].code[0].loc;
        let mut code = Vec::new();
        for (x, y) in self.inputs {
            let id = ir.values.len();
            ir.values.push(Value {
                ty: ir.values[x].ty,
                data: Data::Result,
            });
            code.push(Inst {
                loc,
                result: Some(id),
                op: Op::Phi(vec![a, b]),
                args: vec![x, y],
            });
        }
        // Emit the left-hand tree in its original topological order.
        // Every operand is a same-ID value, an earlier operation, or a
        // simultaneous selection of exactly the original pair of inputs.
        for mut i in std::mem::take(&mut ir.blocks[a].code) {
            if let Some(args) = self.left.get(&i.result.unwrap()) {
                i.args.clone_from(args);
                code.push(i);
            } else {
                ir.blocks[a].code.push(i);
            }
        }
        ir.blocks[b]
            .code
            .retain(|i| !self.right.contains(&i.result.unwrap()));
        ir.blocks[a].exit = Exit::Jump(shared);
        ir.blocks[b].exit = Exit::Jump(shared);
        for (phi, value) in ir.blocks[join].code.iter_mut().zip(self.outputs) {
            let Op::Phi(pred) = &mut phi.op else {
                unreachable!()
            };
            let xi = pred.iter().position(|&p| p == a).unwrap();
            let yi = pred.iter().position(|&p| p == b).unwrap();
            pred[xi] = shared;
            phi.args[xi] = value;
            pred.remove(yi);
            phi.args.remove(yi);
        }
        ir.blocks.push(Block {
            code,
            exit: Exit::Jump(join),
        });
    }
}

pub(super) fn fold(
    ir: &mut Shader,
    original: &mut Vec<usize>,
    changes: &mut Vec<Optimization>,
) -> Result<bool> {
    // Keep within cfg::verify's block limit. Split at most one pair per
    // shader and always reverify before any subsequent transformation.
    if ir.blocks.len() >= 4096 || !wave::is_compute(ir) {
        return Ok(false);
    }
    let pred = cfg::predecessors(&ir.blocks)?;
    if !pred.iter().any(|p| p.len() == 3) {
        return Ok(false);
    }
    let order = cfg::order(&ir.blocks)?;
    let Some(loops) = cfg::natural_loops(&ir.blocks, &order, &pred) else {
        return Ok(false);
    };
    let Some(eligible) = independent_exits(ir, &loops, &order, &pred) else {
        return Ok(false);
    };
    let mut uses = vec![0usize; ir.values.len()];
    for block in &ir.blocks {
        for v in block
            .code
            .iter()
            .flat_map(|i| i.args.iter().copied())
            .chain(block.exit.operand())
        {
            uses[v] += 1;
        }
    }
    for join in order {
        if !eligible[join] || pred[join].len() != 3 || loops.contains_key(&join) {
            continue;
        }
        let arms: Vec<_> = pred[join]
            .iter()
            .copied()
            .filter(|&p| matches!(ir.blocks[p].exit, Exit::Jump(j) if j == join))
            .collect();
        let [a, b] = arms[..] else { continue };
        if [a, b].iter().any(|arm| {
            !eligible[*arm]
                || loops.contains_key(arm)
                || loops
                    .values()
                    .any(|body| body.contains(arm) != body.contains(&join))
        }) {
            continue;
        }
        let pair = Pair {
            ir,
            uses: &uses,
            a,
            b,
        };
        let Some(tail) = pair.plan(join) else {
            continue;
        };
        changes.push(Optimization::inst(
            "shared_exit_tails",
            &ir.blocks[join].code[0],
            format!(
                "share {} private operations with {} input PHIs",
                tail.left.len(),
                tail.inputs.len()
            ),
        ));
        tail.apply(ir, a, b, join);
        original.push(original[join]);
        return Ok(true);
    }
    Ok(false)
}
