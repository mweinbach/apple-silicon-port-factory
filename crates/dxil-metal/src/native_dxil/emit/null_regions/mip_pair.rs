//! Schedule a pair of equivalent mip neighborhoods within a proven closed
//! null region. The two conditions cover each other only for an ordered
//! fraction. Preserve the exact blend, even at an integral level.
use super::{Exit, Id, Inst, NullRegions, Op, Plan, Region, Shader, FLOAT};
use crate::native_dxil::ir::{Data, Value, BOOL, UINT};
use std::collections::BTreeMap;
use std::fmt::Write;

#[derive(Debug)]
pub(in crate::native_dxil::emit) struct Pair {
    members: [usize; 3],
    first_mix: Id,
    low: Id,
    high: Id,
    take_high: Id,
    take_low: Id,
    first: Id,
    upper: Id,
    second: Id,
    mixed: Id,
    result: Id,
}

fn inputs(i: &Inst, expected: &[Id]) -> Option<Id> {
    (i.args == expected).then_some(i.result?)
}

// The emitter keeps the operand order encoded by each individual DXIL
// instruction. Accept either source order where both operands are known.
fn uses(i: &Inst, x: Id, y: Id) -> bool {
    i.args == [x, y] || i.args == [y, x]
}

fn incoming(i: &Inst, edge: usize) -> Option<Id> {
    let Op::Phi(preds) = &i.op else { return None };
    preds.iter().position(|&p| p == edge).map(|n| i.args[n])
}

fn constant(ir: &Shader, id: Id, bits: u64) -> bool {
    match ir.values[id] {
        Value {
            ty: FLOAT,
            data: Data::Zero,
        } => bits == 0,
        Value {
            ty: FLOAT,
            data: Data::Bits(word),
        } => word == bits,
        _ => false,
    }
}

// NullRegions has checked that both lists are straight-line pure computations
// over one read-only view. Compare every operation, flag, type and input
// position. Only local results and the actual mip operand may differ.
fn same_op(a: &Op, b: &Op) -> bool {
    match (a, b) {
        (Op::Binary { code, flags }, Op::Binary { code: c, flags: f }) => (code, flags) == (c, f),
        (
            Op::Compare { predicate, flags },
            Op::Compare {
                predicate: p,
                flags: f,
            },
        ) => (predicate, flags) == (p, f),
        (Op::Cast(x), Op::Cast(y)) | (Op::Extract(x), Op::Extract(y)) => x == y,
        (
            Op::Dx { opcode, callee },
            Op::Dx {
                opcode: o,
                callee: c,
            },
        ) => (opcode, callee) == (o, c),
        _ => false,
    }
}

fn same_reads(ir: &Shader, plan: &Plan, a: &[Inst], b: &[Inst], high: Id, low: Id) -> Option<()> {
    if a.len() != b.len() {
        return None;
    }
    let mut mapped = BTreeMap::new();
    let mut reads = 0;
    for (x, y) in a.iter().zip(b) {
        let (u, v) = (x.result?, y.result?);
        if ir.values[u].ty != ir.values[v].ty
            || !same_op(&x.op, &y.op)
            || x.args.len() != y.args.len()
            || plan.quad_read_loops.rank(u).is_some()
            || plan.quad_read_loops.rank(v).is_some()
            || plan.load_lanes.get(&u) != plan.load_lanes.get(&v)
        {
            return None;
        }
        for (k, (&arg, &other)) in x.args.iter().zip(&y.args).enumerate() {
            if k == 1
                && matches!(
                    x.op,
                    Op::Dx {
                        opcode: 66 | 72,
                        ..
                    }
                )
            {
                if (arg, other) != (high, low) {
                    return None;
                }
            } else if arg == high
                || other == high
                || mapped.get(&arg).copied().unwrap_or(arg) != other
            {
                return None;
            }
        }
        reads += usize::from(matches!(x.op, Op::Dx { opcode: 66, .. }));
        mapped.insert(u, v);
    }
    (reads != 0).then_some(())
}

impl Pair {
    // Called only after the two diamonds share a validated, closed null
    // region. Its head and intermediate join produce no escaping values.
    pub(super) fn derive(
        ir: &Shader,
        plan: &Plan,
        region: Region,
        head: usize,
        members: [usize; 3],
    ) -> Option<Self> {
        let [a, mid, b] = members;
        let block = &ir.blocks[head];
        let Exit::Branch {
            cond: take_high,
            yes,
            no,
        } = block.exit
        else {
            return None;
        };
        if (yes, no) != (a, mid) {
            return None;
        }
        let middle = &ir.blocks[mid];
        let Exit::Branch {
            cond: take_low,
            yes,
            no,
        } = middle.exit
        else {
            return None;
        };
        if (yes, no) != (b, region.end) {
            return None;
        }
        let start = block
            .code
            .iter()
            .rposition(|i| i.result == Some(region.query))?;
        let code = &block.code[start..];
        let def = |id| code.iter().find(|i| i.result == Some(id));
        let either = def(take_high)?;
        let [eq, gt] = either.args[..] else {
            return None;
        };
        let test = def(eq)?;
        let [low, high] = test.args[..] else {
            return None;
        };
        let positive = def(gt)?;
        let [frac, zero] = positive.args[..] else {
            return None;
        };
        if !matches!(either.op, Op::Binary { code: 11, flags: 0 })
            || ir.values[take_high].ty != BOOL
            || !matches!(
                test.op,
                Op::Compare {
                    predicate: 32,
                    flags: 0
                }
            )
            || !matches!(positive.op, Op::Compare { predicate: 2, .. })
            || !constant(ir, zero, 0)
            || low == high
            || [low, high]
                .iter()
                .any(|&id| ir.values[id].ty != UINT || def(id).is_none())
        {
            return None;
        }
        // Reuse the finite-input proof for this exact fraction. In
        // particular, max(q,0) alone still allows positive infinity.
        if !matches!(def(frac)?.op, Op::Dx { opcode: 22, .. })
            || !plan.coordinate_fractions.contains(&frac)
        {
            return None;
        }
        let [phi, ne, lt, both] = middle.code.as_slice() else {
            return None;
        };
        let [x, one] = lt.args[..] else {
            return None;
        };
        if !matches!(
            ne.op,
            Op::Compare {
                predicate: 33,
                flags: 0
            }
        ) || inputs(ne, &[low, high]).is_none()
            || !matches!(lt.op, Op::Compare { predicate: 4, .. })
            || x != frac
            || !constant(ir, one, 0x3f800000)
            || !matches!(both.op, Op::Binary { code: 10, flags: 0 })
            || inputs(both, &[ne.result?, lt.result?])? != take_low
            || !constant(ir, incoming(phi, head)?, 0)
        {
            return None;
        }
        let upper = phi.result?;
        let first = incoming(phi, a)?;
        let left = &ir.blocks[a].code;
        let [right @ .., sub, mul, add] = ir.blocks[b].code.as_slice() else {
            return None;
        };
        let second = right.last()?.result?;
        let out = ir.blocks[region.end].code.first()?;
        let mixed = add.result?;
        if left.last()?.result? != first
            || ir.values[first].ty != FLOAT
            || !matches!(sub.op, Op::Binary { code: 1, .. })
            || inputs(sub, &[upper, second]).is_none()
            || !matches!(mul.op, Op::Binary { code: 2, .. })
            || !uses(mul, sub.result?, frac)
            || !matches!(add.op, Op::Binary { code: 0, .. })
            || !uses(add, mul.result?, second)
            || incoming(out, b)? != mixed
            || incoming(out, mid)? != upper
        {
            return None;
        }
        same_reads(ir, plan, left, right, high, low)?;
        Some(Self {
            members,
            first_mix: sub.result?,
            low,
            high,
            take_high,
            take_low,
            first,
            upper,
            second,
            mixed,
            result: region.result,
        })
    }
}

impl NullRegions {
    pub(in crate::native_dxil::emit) fn scheduled(&self, head: usize) -> Option<[usize; 3]> {
        self.pairs.get(&head).map(|p| p.members)
    }

    // Split only at the first typed blend instruction. The ordinary emitter
    // still emits every instruction using the original binding and math plans.
    pub(in crate::native_dxil::emit) fn splits(&self) -> BTreeMap<Id, String> {
        self.pairs
            .values()
            .map(|p| (p.first_mix, String::new()))
            .collect()
    }

    pub(in crate::native_dxil::emit) fn schedule(
        &self,
        blocks: &mut [String],
        mut prefixes: BTreeMap<Id, String>,
    ) -> super::Result<()> {
        use super::super::flow::indented;
        for (&head, pair) in &self.pairs {
            let &Pair {
                members: [a, mid, b],
                first_mix,
                low,
                high,
                take_high,
                take_low,
                first,
                upper,
                second,
                mixed,
                result,
            } = pair;
            let lower = prefixes
                .remove(&first_mix)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| super::invalid("missing mip neighborhood prefix"))?;
            let tests = std::mem::take(&mut blocks[mid]);
            let first_body = std::mem::take(&mut blocks[a]);
            let mix = std::mem::take(&mut blocks[b]);
            let s = &mut blocks[head];
            s.push_str(&tests);
            // The old high level has no remaining consumers except these
            // mip operands. When the upper guard fails, read the lower
            // neighborhood here. Otherwise preserve the original read order.
            writeln!(
                s,
                "v{high} = select(v{low}, v{high}, v{take_high}); // first required mip"
            )
            .unwrap();
            s.push_str(&first_body);
            writeln!(s, "v{upper} = select(0.0f, v{first}, v{take_high});").unwrap();
            writeln!(s, "if (v{take_high} & v{take_low}) {{").unwrap();
            indented(s, &lower, 1);
            writeln!(s, "}} else {{\n  v{second} = v{first};\n}}").unwrap();
            s.push_str(&mix);
            writeln!(s, "v{result} = select(v{first}, v{mixed}, v{take_low});").unwrap();
        }
        Ok(())
    }
}
