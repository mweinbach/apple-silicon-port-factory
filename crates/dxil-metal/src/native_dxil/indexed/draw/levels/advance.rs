//! Skip only lower components of the *current* immutable SampleLevel.
//! The first component of every quotient still reaches LevelRuns and
//! its checked lookup. This is a latch transformation, not loop exit.
use super::{Guard, Id, Inst, Loop, Op, Shader};
use crate::native_dxil::ir::{Exit, FLOAT};
use std::{collections::BTreeSet, fmt::Write};

pub(super) struct Advance {
    sample: Id,
    lane: Id,
    cursor: Id,
    balance: Id,
    cutoff: u32,
    limit: u32,
}

impl Advance {
    pub(super) fn emit(&self, s: &mut String, step: Id) {
        let Self {
            sample,
            lane,
            cursor,
            balance,
            cutoff,
            limit,
        } = self;
        // Bits 1..3 mark channels 0..2 that may change state. Mask out
        // the current (and all higher) channels. Bit zero is a sentinel,
        // so clz yields the remaining count even for an empty subset.
        writeln!(s,"  uint3 pf_marks{step} = select(uint3(2u, 4u, 8u), uint3(0u), v{sample}.xyz <= float3(as_type<float>(0x{cutoff:08x}u)));
  uint pf_keep{step} = 1u | pf_marks{step}.x | pf_marks{step}.y | pf_marks{step}.z;
  v{step} = (v{cursor} + 1u + (v{lane} - select(0u, (31u - clz(pf_keep{step} & ((2u << v{lane}) - 1u))), v{balance} > as_type<float>(0x{limit:08x}u))));").unwrap();
    }
}

fn incoming(i: &Inst, from: usize) -> Option<Id> {
    let Op::Phi(edges) = &i.op else { return None };
    i.args.get(edges.iter().position(|&p| p == from)?).copied()
}

fn constant(ir: &Shader, id: Id) -> Option<f32> {
    (ir.values[id].ty == FLOAT).then_some(f32::from_bits(ir.uint(id).ok()?))
}

fn split(i: &Inst, code: u32) -> Option<(Id, Id)> {
    let &[a, b] = i.args.as_slice() else {
        return None;
    };
    matches!(i.op,Op::Binary{code:c,..} if c==code).then_some((a, b))
}

fn saturate(i: &Inst) -> Option<Id> {
    let &[x] = i.args.as_slice() else { return None };
    matches!(i.op, Op::Dx { opcode: 7, .. }).then_some(x)
}

impl<'a> Loop<'a> {
    fn def(&self, id: Id) -> Option<&'a Inst> {
        Some(self.defs[id]?.1)
    }

    fn same_count(&self, a: Id, b: Id) -> bool {
        if !self.live_in(a) || !self.live_in(b) {
            return false;
        }
        if a == b {
            return true;
        }
        // Duplicate masks in a preheader are common. Use the same
        // operands, not just the same constant or nominal range.
        match (self.def(a), self.def(b)) {
            (Some(x), Some(y)) => {
                matches!((split(x,10),split(y,10)),(Some(pair),Some(other)) if pair==other)
            }
            _ => false,
        }
    }

    fn latch(&self, guard: &Guard, latch: usize) -> Option<Id> {
        let ir = self.ir;
        let Exit::Branch { cond, yes, no } = ir.blocks[latch].exit else {
            return None;
        };
        if no != self.header || self.members.contains(&yes) {
            return None;
        }
        let inc = incoming(self.def(guard.iteration)?, latch)?;
        let cmp = self.def(cond)?;
        if self.defs[inc]?.0 != latch
            || self.defs[cond]?.0 != latch
            || !matches!(cmp.op, Op::Compare { predicate: 32, .. })
            || cmp.args[0] != inc
            || ir.blocks[latch].code.iter().any(|i| {
                !matches!(i.op, Op::Phi(_))
                    && i.result != Some(inc)
                    && i.result != Some(cond)
                    && !self.plan.memory.promoted_channel_lifetime(i)
            })
        {
            return None;
        }
        let (start, cursor) = split(self.def(guard.ordinal)?, 1)?;
        let (count, one_less) = split(self.def(start)?, 0)?;
        if cursor != guard.iteration
            || ir.uint(one_less).ok() != Some(u32::MAX)
            || !self.same_count(count, cmp.args[1])
        {
            return None;
        }
        // The ordinal is count-1-cursor. Extra steps <= ordinal&3
        // cannot jump over the equality exit, even for a wrapping count.
        Some(inc)
    }

    // A failed gate must be a pure identity on every other carried
    // value. Only those exact latch results may be observed after exit.
    fn isolated(&self, latch: usize, cursor: Id, residual: Id, sample: Id, channel: Id) -> bool {
        let mut visible = BTreeSet::new();
        for i in &self.ir.blocks[self.header].code {
            match &i.op {
                Op::Phi(_) => {
                    let Some(id) = i.result else { return false };
                    if id == cursor || id == residual {
                        continue;
                    }
                    let Some(carry) = incoming(i, latch) else {
                        return false;
                    };
                    let Some((b, join)) = self.defs[carry] else {
                        return false;
                    };
                    if b != latch || incoming(join, self.header) != Some(id) {
                        return false;
                    }
                    visible.insert(carry);
                }
                Op::Dx { opcode: 62, .. } if i.result == Some(sample) => {}
                Op::Dx {
                    opcode: 7 | 57 | 216 | 217,
                    ..
                }
                | Op::Binary { .. }
                | Op::Compare { .. }
                | Op::Select
                | Op::Extract(_) => {}
                Op::Memory(_) if self.plan.memory.promoted_channel_access(i, channel) => {}
                _ => return false,
            }
        }
        for (b, block) in self.ir.blocks.iter().enumerate() {
            if self.members.contains(&b) {
                // Reordering channels across lanes must not change
                // wave membership, gradients, or any external write.
                if b != latch
                    && block
                        .exit
                        .targets()
                        .iter()
                        .any(|to| !self.members.contains(to) || *to == self.header)
                {
                    return false;
                }
                if b == self.header || b == latch {
                    continue;
                }
                if block.code.iter().any(|i| match i.op {
                    Op::Dx {
                        opcode: 6..=57 | 59 | 62 | 63 | 66 | 68 | 72 | 139 | 216 | 217,
                        ..
                    } => false,
                    Op::Dx { .. } | Op::Memory(_) => true,
                    _ => false,
                }) {
                    return false;
                }
            } else if block
                .code
                .iter()
                .flat_map(|i| &i.args)
                .copied()
                .chain(block.exit.operand())
                .any(|arg| {
                    self.defs[arg].is_some_and(|(def, _)| self.members.contains(&def))
                        && !visible.contains(&arg)
                })
            {
                return false;
            }
        }
        true
    }

    pub(super) fn advance(&self, sample: Id, guard: &Guard) -> Option<(Id, Advance)> {
        let ir = self.ir;
        if guard.mask != 3
            || !self.plan.ordered_saturate
            || self.plan.native_saturates.is_some()
            || self.plan.load_lanes.get(&sample).is_some_and(|&m| m != 15)
        {
            return None;
        }
        let Exit::Branch {
            cond,
            yes,
            no: latch,
        } = ir.blocks[self.header].exit
        else {
            return None;
        };
        if yes == latch || !self.members.contains(&latch) || latch == self.header {
            return None;
        }
        let inc = self.latch(guard, latch)?;
        let test = self.def(cond)?;
        if !matches!(test.op, Op::Compare { predicate: 2, .. }) {
            return None;
        }
        let limit = constant(ir, test.args[1])?;
        if !limit.is_normal() || !(0.0..1.0).contains(&limit) {
            return None;
        }
        let (gain, residual) = split(self.def(test.args[0])?, 2)?;
        let (value, scale) = split(self.def(saturate(self.def(gain)?)?)?, 2)?;
        let scale = constant(ir, scale)?;
        if !scale.is_normal() || scale < 1.0 || scale.to_bits() & 0x7fffff != 0 {
            return None;
        }
        let cutoff = limit / scale;
        if !cutoff.is_normal() {
            return None;
        }
        let (src, lane) = self.plan.memory.sampled_channel(value)?;
        let (ord, mask) = split(self.def(lane)?, 10)?;
        if src != sample
            || ord != guard.ordinal
            || ir.uint(mask).ok() != Some(3)
            || self.defs[value]?.0 != self.header
            || self.defs[lane]?.0 != self.header
        {
            return None;
        }
        let (b, phi) = self.defs[residual]?;
        let Op::Phi(edges) = &phi.op else { return None };
        if b != self.header || edges.len() != 2 {
            return None;
        }
        let seed = phi.args[edges.iter().position(|p| !self.members.contains(p))?];
        if constant(ir, seed)? != 1.0 {
            return None;
        }
        let balance = incoming(phi, latch)?;
        let (factor, previous) = split(self.def(balance)?, 2)?;
        if previous != residual || self.defs[balance]?.0 != self.header {
            return None;
        }
        let (one, inner) = split(self.def(saturate(self.def(factor)?)?)?, 1)?;
        let (delta, slope) = split(self.def(saturate(self.def(inner)?)?)?, 2)?;
        let (x, bias) = split(self.def(delta)?, 0)?;
        let slope = constant(ir, slope)?;
        let bias = constant(ir, bias)?;
        // Gain = sat(x * scale). The normal cutoff times the power
        // of two is exactly the limit. For x <= cutoff the gate fails
        // and sat(1 - sat((x + bias) * slope)) is exactly one.
        // A NaN stays marked. Larger values always take the original path.
        if constant(ir, one)? != 1.0
            || x != value
            || !bias.is_finite()
            || bias > -cutoff
            || !slope.is_normal()
            || slope < 0.0
            || !self.isolated(latch, guard.iteration, residual, sample, value)
        {
            return None;
        }
        // Both saturated factors are in [0,1], so the residual cannot
        // increase. Below the threshold no later gain can pass and the
        // residual itself is dead at exit. Never skip a quotient boundary.
        Some((
            inc,
            Advance {
                sample,
                lane,
                cursor: guard.iteration,
                balance,
                cutoff: cutoff.to_bits(),
                limit: limit.to_bits(),
            },
        ))
    }
}
