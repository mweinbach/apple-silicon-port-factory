//! Fold a masked, two-component octahedral decode into two signed minima.
//!
//! For the admitted split multiply and add, the rounded product t is in
//! [0,2]. If t < 1/2 the rounded difference t-1 has magnitude in [1/2,1].
//! Otherwise t itself is a multiple of 2^-24. Either way, x = RN(t-1)
//! is an integer multiple of 2^-24 in [-1,1], with +0 on cancellation.
//! The same holds for y. Thus 1-|x|, 1-|y| and 1-|x|-|y| are exact.
//! On the negative edge the new x magnitude is 1-|y|, strictly smaller
//! than |x|. On the other edge the minimum is |x|, including at equality.
//! Copy the original sign even if the folded magnitude is zero.
//!
//! This argument fails for arbitrary normalized floats and contracted
//! products. Preserve the original arithmetic feeding the condition and
//! require the split schedule. Nothing crosses a resource or wave operation.
use super::*;
use crate::native_dxil::{refactor, wave};

struct Facts<'a> {
    ir: &'a Shader,
    defs: Vec<Option<&'a Inst>>,
}

impl Facts<'_> {
    fn literal(&self, id: Id) -> Option<f32> {
        (self.ir.values[id].ty == FLOAT).then_some(())?;
        bits(&self.ir.values, id).map(f32::from_bits)
    }

    fn binary(&self, id: Id, kind: u32) -> Option<[Id; 2]> {
        let i = self.defs[id]?;
        let Op::Binary { code, flags } = i.op else {
            return None;
        };
        if self.ir.values[id].ty != FLOAT || code != kind || !refactor::fast(flags) {
            return None;
        }
        i.args.as_slice().try_into().ok()
    }

    fn negative(&self, id: Id) -> Option<Id> {
        let i = self.defs[id]?;
        let [x, zero] = i.args[..] else { return None };
        (matches!(i.op, Op::Compare { predicate: 4, .. }) && self.literal(zero)?.to_bits() == 0)
            .then_some(x)
    }

    fn complement(&self, id: Id) -> Option<Id> {
        let [one, value] = self.binary(id, 1)?;
        (self.literal(one)? == 1.).then_some(value)
    }

    fn coordinate(&self, mag: Id) -> Option<Id> {
        let i = self.defs[mag]?;
        if !matches!(i.op, Op::Dx { opcode: 6, .. }) {
            return None;
        }
        let [x] = i.args[..] else { return None };
        let [product, bias] = self.binary(x, 0)?;
        if self.literal(bias)? != -1. {
            return None;
        }
        let [index, scale] = self.binary(product, 2)?;
        let scale = self.literal(scale)?;
        let cast = self.defs[index]?;
        if !matches!(cast.op, Op::Cast(5)) {
            return None;
        }
        let [masked] = cast.args[..] else { return None };
        let and = self.defs[masked]?;
        if !matches!(and.op, Op::Binary { code: 10, flags: 0 }) || self.ir.values[masked].ty != UINT
        {
            return None;
        }
        let [input, mask] = and.args[..] else {
            return None;
        };
        let max = bits(&self.ir.values, mask)?;
        // Monotone over this entire range. The binary32 rounding here is
        // intentional, e.g. an exact product just above 2 can round to 2.
        if self.ir.undef(input)
            || !(1..=0xff_ffff).contains(&max)
            || !scale.is_normal()
            || scale <= 0.
            || max as f32 * scale > 2.
        {
            return None;
        }
        Some(x)
    }

    fn folded(&self, id: Id, x: Id) -> Option<(Id, [Id; 3])> {
        let [sign, other] = self.binary(id, 2)?;
        let i = self.defs[sign]?;
        if !matches!(i.op, Op::Select) {
            return None;
        }
        let [neg, a, b] = i.args[..] else { return None };
        if self.negative(neg)? != x || self.literal(a)? != -1. || self.literal(b)? != 1. {
            return None;
        }
        Some((other, [neg, sign, id]))
    }

    fn region(&self, pred: &[Vec<usize>], from: usize) -> Option<Region> {
        let Exit::Branch {
            cond,
            yes: arm,
            no: join,
        } = self.ir.blocks[from].exit
        else {
            return None;
        };
        if arm == 0
            || join == 0
            || from == join
            || arm == join
            || arm == from
            || pred[arm] != [from]
            || pred[join].len() != 2
            || !matches!(self.ir.blocks[arm].exit,Exit::Jump(to)if to==join)
        {
            return None;
        }
        let [cx, ay] = self.binary(self.negative(cond)?, 1)?;
        let ax = self.complement(cx)?;
        let x = self.coordinate(ax)?;
        let y = self.coordinate(ay)?;
        if x == y {
            return None;
        }
        let [p, q, rest @ ..] = self.ir.blocks[join].code.as_slice() else {
            return None;
        };
        if rest.first().is_some_and(|i| matches!(i.op, Op::Phi(_))) {
            return None;
        }
        let incoming = |phi: &Inst, input: Id| -> Option<Id> {
            let Op::Phi(edges) = &phi.op else { return None };
            let k = edges.iter().position(|&b| b == from)?;
            if edges.len() != 2 || edges[1 - k] != arm || phi.args[k] != input {
                return None;
            }
            Some(phi.args[1 - k])
        };
        let (cy, u) = self.folded(incoming(p, x)?, x)?;
        let (other, v) = self.folded(incoming(q, y)?, y)?;
        if other != cx || self.complement(cy)? != ay {
            return None;
        }
        let code = &self.ir.blocks[arm].code;
        // Account for every instruction in the single-entry arm, including
        // unused results. There must be no other effects or incoming values.
        let mut local = vec![cy];
        local.extend(u);
        local.extend(v);
        local.sort_unstable();
        local.dedup();
        if local.len() != 7
            || code.len() != 7
            || code
                .iter()
                .any(|i| !i.result.is_some_and(|id| local.contains(&id)))
        {
            return None;
        }
        Some(Region {
            from,
            arm,
            join,
            pairs: [[x, ax, cy], [y, ay, cx]],
        })
    }
}

struct Region {
    from: usize,
    arm: usize,
    join: usize,
    pairs: [[Id; 3]; 2],
}

impl Region {
    fn apply(self, ir: &mut Shader, callee: Id, changes: &mut Vec<Optimization>) {
        let Self {
            from,
            arm,
            join,
            pairs,
        } = self;
        let sign = ir.values.len();
        ir.values.push(Value {
            ty: UINT,
            data: Data::Bits(1 << 31),
        });
        let mut code = std::mem::take(&mut ir.blocks[arm].code);
        let complement = code.swap_remove(
            code.iter()
                .position(|i| i.result == Some(pairs[0][2]))
                .unwrap(),
        );
        changes.push(Optimization::inst(
            "octahedral_coordinates",
            &complement,
            "retain masked coordinate signs and fold the opposite magnitudes with exact minima",
        ));
        ir.blocks[from].code.push(complement);
        let phis = ir.blocks[join].code.drain(..2).collect::<Vec<_>>();
        for (mut phi, [x, mag, other]) in phis.into_iter().zip(pairs) {
            let mut emit = |ty, op, args| {
                let id = ir.values.len();
                ir.values.push(Value {
                    ty,
                    data: Data::Result,
                });
                ir.blocks[from].code.push(Inst {
                    loc: phi.loc,
                    result: Some(id),
                    op,
                    args,
                });
                id
            };
            let small = emit(FLOAT, Op::Dx { opcode: 36, callee }, vec![mag, other]);
            let raw = emit(UINT, Op::Cast(11), vec![x]);
            let negative = emit(UINT, Op::Binary { code: 10, flags: 0 }, vec![raw, sign]);
            let value = emit(UINT, Op::Cast(11), vec![small]);
            let signed = emit(
                UINT,
                Op::Binary { code: 11, flags: 0 },
                vec![value, negative],
            );
            phi.op = Op::Cast(11);
            phi.args = vec![signed];
            ir.blocks[from].code.push(phi);
        }
        ir.blocks[from].exit = Exit::Jump(join);
    }
}

pub(super) fn fold(ir: &mut Shader, changes: &mut Vec<Optimization>) -> Result<bool> {
    if ir.disable_optimizations
        || !wave::is_compute(ir)
        || !ir.can_refactor_float
        || !ir.refined.is_empty()
    {
        return Ok(false);
    }
    // Reuse a verified float binary declaration. Do not invent an import.
    let mut fmin = None;
    let mut defs = vec![None; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Some(id) = i.result {
            defs[id] = Some(i);
            if let Op::Dx { opcode: 36, callee } = i.op {
                if ir.values[id].ty == FLOAT {
                    fmin = Some(callee);
                }
            }
        }
    }
    let Some(callee) = fmin else { return Ok(false) };
    let facts = Facts { ir, defs };
    let pred = cfg::predecessors(&ir.blocks)?;
    let safe = safe_suffix(ir, &pred);
    for from in cfg::order(&ir.blocks)? {
        if safe[from] {
            if let Some(region) = facts.region(&pred, from) {
                region.apply(ir, callee, changes);
                return Ok(true);
            }
        }
    }
    Ok(false)
}
