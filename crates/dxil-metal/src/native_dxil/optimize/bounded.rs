//! Saturation on a proved false edge and falling linear ramps.
//!
//! The edge proof only removes an upper bound. In particular, ordered x >= 1
//! being false leaves NaN possible, and x >= 0 would still allow negative zero.
//! Keep the ordered zero test on every such use.
use super::*;

// A precise Metal saturation consumed by arithmetic can still be folded
// into that arithmetic on Apple9. For example, saturate(1 - saturate(x))
// returns 0 for a NaN instead of 1. Allow the intrinsic only on the way
// to a store. An abs, another saturation or a bitcast can pass the result
// along, but any other use of any of those results rules it out.
// Walk unary dependencies backwards once, independent of block order.
pub(super) fn composed(ir: &Shader) -> Vec<bool> {
    let mut used = vec![false; ir.values.len()];
    let mut source = vec![None; ir.values.len()];
    for block in &ir.blocks {
        for i in &block.code {
            if let (Op::Cast(11) | Op::Dx { opcode: 6 | 7, .. }, &[arg], Some(id)) =
                (&i.op, i.args.as_slice(), i.result)
            {
                source[id] = Some(arg);
                continue;
            }
            for (index, &id) in i.args.iter().enumerate() {
                let output = match i.op {
                    Op::Dx { opcode: 5, .. } => index == 3,
                    Op::Dx {
                        opcode: 69 | 140, ..
                    } => (3..7).contains(&index),
                    Op::Dx { opcode: 67, .. } => (4..8).contains(&index),
                    _ => false,
                };
                used[id] |= !output;
            }
        }
        if let Some(id) = block.exit.operand() {
            used[id] = true;
        }
    }
    for id in 0..used.len() {
        if !used[id] {
            continue;
        }
        let mut value = id;
        while let Some(input) = source[value] {
            if std::mem::replace(&mut used[input], true) {
                break;
            }
            value = input;
        }
    }
    used
}

// Each fact is an SSA input whose ordered comparison against one was false.
// Ignore additional facts rather than allocating one set per value per block.
const MAX_FACTS: usize = 8;
const MAX_DEPTH: usize = 4;

#[derive(Clone, Default)]
struct Bounds(Vec<Id>);

impl Bounds {
    fn add(&mut self, x: Id) {
        if self.0.len() < MAX_FACTS && !self.0.contains(&x) {
            self.0.push(x);
        }
    }

    fn when_false(
        &mut self,
        ir: &Shader,
        definitions: &BTreeMap<Id, &Inst>,
        cond: Id,
        depth: usize,
    ) {
        if depth == 0 {
            return;
        }
        let Some(i) = definitions.get(&cond) else {
            return;
        };
        match (&i.op, i.args.as_slice()) {
            (
                Op::Compare {
                    predicate: 2 | 3, ..
                },
                &[x, one],
            ) if ir.values[x].ty == FLOAT
                && matches!(ir.values[x].data, Data::Result)
                && bits(&ir.values, one) == Some(1.0f32.to_bits()) =>
            {
                self.add(x)
            }
            (Op::Binary { code: 11, flags: 0 }, &[a, b]) if ir.values[cond].ty == BOOL => {
                self.when_false(ir, definitions, a, depth - 1);
                self.when_false(ir, definitions, b, depth - 1);
            }
            // A short-circuit OR can become select(a, a, b). For a
            // different true operand, neither false fact is implied.
            (Op::Select, &[a, yes, b]) if a == yes && !ir.undef(a) => {
                self.when_false(ir, definitions, a, depth - 1);
                self.when_false(ir, definitions, b, depth - 1);
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Edges {
    common: Bounds,
    on_false: Option<(usize, Bounds)>,
}

impl Edges {
    fn to(&self, target: usize) -> &Bounds {
        match &self.on_false {
            Some((b, facts)) if *b == target => facts,
            _ => &self.common,
        }
    }
}

pub(super) fn upper_bounds(
    ir: &Shader,
    plan: &mut Plan,
    changes: &mut Vec<Optimization>,
) -> Result<()> {
    let pred = cfg::predecessors(&ir.blocks)?;
    let mut edges: Vec<_> = (0..ir.blocks.len()).map(|_| Edges::default()).collect();
    // Only trust incoming facts shared by all predecessors. An unvisited
    // predecessor, including a loop back edge, contributes the empty set.
    for b in cfg::order(&ir.blocks)? {
        let block = &ir.blocks[b];
        let mut common = Bounds::default();
        if let Some((&first, rest)) = pred[b].split_first().filter(|_| b != 0) {
            common = edges[first].to(b).clone();
            for &from in rest {
                common.0.retain(|id| edges[from].to(b).0.contains(id));
            }
        }
        let mut definitions = BTreeMap::new();
        for i in &block.code {
            let Some(id) = i.result else { continue };
            common.0.retain(|&x| x != id);
            // Only local boolean definitions can extend the edge proof.
            if ir.values[id].ty == BOOL {
                definitions.insert(id, i);
            }
            if matches!(i.op, Op::Dx { opcode: 7, .. })
                && ir.values[id].ty == FLOAT
                && common.0.contains(&i.args[0])
            {
                plan.bounded_saturates.insert(id);
                changes.push(Optimization::inst(
                    "bounded_saturates",
                    i,
                    "the upper test failed on every incoming path, keep the ordered zero guard",
                ));
            }
        }
        let on_false = match block.exit {
            Exit::Branch { cond, yes, no } if yes != no => {
                let mut facts = common.clone();
                facts.when_false(ir, &definitions, cond, MAX_DEPTH);
                Some((no, facts))
            }
            _ => None,
        };
        edges[b] = Edges { common, on_false };
    }
    Ok(())
}

// The five operations below must form an isolated chain in a single block:
// sat(1 - sat((x - 1/S) * S)). Reuse a previous x*S in that block only.
// Their contraction, sign and NaN behavior need no fast-math assumptions.
struct Ramp {
    product: Id,
    one: Id,
}

fn ramp(values: &[Value], uses: &[u8], prior: &[Inst], chain: &[Inst]) -> Option<Ramp> {
    let [add, mul, inner, sub, outer] = chain else {
        return None;
    };
    if !matches!(outer.op, Op::Dx { opcode: 7, .. })
        || !matches!(sub.op, Op::Binary { code: 1, flags: 31 })
        || !matches!(inner.op, Op::Dx { opcode: 7, .. })
        || !matches!(mul.op, Op::Binary { code: 2, flags: 31 })
        || !matches!(add.op, Op::Binary { code: 0, flags: 31 })
    {
        return None;
    }
    for i in chain {
        if values[i.result?].ty != FLOAT {
            return None;
        }
    }
    for i in &chain[..4] {
        if uses[i.result?] != 1 {
            return None;
        }
    }
    let x = add.args[0];
    let scale = mul.args[1];
    let one = sub.args[0];
    if !matches!(values[x].data, Data::Result)
        || mul.args[0] != add.result?
        || inner.args[0] != mul.result?
        || sub.args[1] != inner.result?
        || outer.args[0] != sub.result?
        || bits(values, one)? != 1.0f32.to_bits()
    {
        return None;
    }
    let s = bits(values, scale)?;
    let exponent = s >> 23;
    if s & 0x007f_ffff != 0
        || !(27..=227).contains(&exponent)
        || bits(values, add.args[1])? != (0x8000_0000 | ((254 - exponent) << 23))
    {
        return None;
    }
    let product = prior.iter().rev().take(16).find_map(|i| {
        if !matches!(i.op, Op::Binary { code: 2, flags: 31 })
            || i.args[0] != x
            || bits(values, i.args[1]) != Some(s)
            || uses[i.result?] == 0
        {
            return None;
        }
        i.result
    })?;
    Some(Ramp { product, one })
}

fn fresh(values: &mut Vec<Value>, ty: Ty, data: Data) -> Id {
    let id = values.len();
    values.push(Value { ty, data });
    id
}

pub(super) fn ramps(ir: &mut Shader, changes: &mut Vec<Optimization>) {
    let mut uses = vec![0u8; ir.values.len()];
    for b in &ir.blocks {
        for id in b
            .code
            .iter()
            .flat_map(|i| i.args.iter().copied())
            .chain(b.exit.operand())
        {
            uses[id] = uses[id].saturating_add(1);
        }
    }
    let mut two = None;
    for b in &mut ir.blocks {
        let mut start = 0;
        while start + 5 <= b.code.len() {
            let (prior, rest) = b.code.split_at_mut(start);
            let chain = &mut rest[..5];
            let Some(Ramp { product, one }) = ramp(&ir.values, &uses, prior, chain) else {
                start += 1;
                continue;
            };
            // s=2^k, |k|<=100. In (1/s, 2/s) both differences are
            // exact, even at the nearest float above 1/s: the smallest
            // positive difference is 2^-123. The power-of-two scaling is
            // exact there too. Outside that interval the endpoints are
            // constant. Ordered product > 1 keeps the NaN result at one.
            //
            // Form ordinary typed SSA for p > 1 ? 2 - (p > 2 ? 2 : p) : 1.
            // This keeps all uses visible to liveness and to the verifier.
            let two = *two.get_or_insert_with(|| {
                fresh(&mut ir.values, FLOAT, Data::Bits(2.0f32.to_bits().into()))
            });
            let [high, cap, fall, above] =
                [BOOL, FLOAT, FLOAT, BOOL].map(|ty| fresh(&mut ir.values, ty, Data::Result));
            let out = chain[4].result.unwrap();
            changes.push(Optimization::inst(
                "falling_ramps",
                &chain[4],
                "reuse a power-of-two product for an exact falling saturated ramp",
            ));
            let cmp = || Op::Compare {
                predicate: 2,
                flags: 0,
            };
            for (i, (result, op, args)) in chain.iter_mut().zip([
                (high, cmp(), vec![product, two]),
                (cap, Op::Select, vec![high, two, product]),
                (fall, Op::Binary { code: 1, flags: 0 }, vec![two, cap]),
                (above, cmp(), vec![product, one]),
                (out, Op::Select, vec![above, fall, one]),
            ]) {
                i.result = Some(result);
                i.op = op;
                i.args = args;
            }
            // A following, disjoint chain may use the output, but
            // none of its original operands can name a fresh value.
            start += 5;
        }
    }
}
