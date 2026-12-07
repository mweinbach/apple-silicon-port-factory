//! Compile weighted byte lookups into affine forms over modular u32s.
//! The key comes from either a separate input stream or the integer part
//! of a fixed-point index. The fractional part may itself scale each tap.
//! No reordering of reads is needed, even for zero or repeated weights.

use super::control::{Count, Cursor};
use super::indexed::{Bound, Table};
use super::*;

const TAPS: usize = 4;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Weight {
    base: u32,
    slope: u32,
}

impl Weight {
    #[inline(always)]
    fn at(self, fraction: u32) -> u32 {
        self.base.wrapping_add(self.slope.wrapping_mul(fraction))
    }
}

// Element zero is the bias. All other entries multiply one real read.
#[derive(Clone, Copy, Default)]
struct Form([Weight; TAPS + 1]);

impl Form {
    fn constant(value: u32) -> Self {
        let mut x = Self::default();
        x.0[0].base = value;
        x
    }

    fn add(mut self, other: Self) -> Self {
        for (x, y) in self.0.iter_mut().zip(other.0) {
            x.base = x.base.wrapping_add(y.base);
            x.slope = x.slope.wrapping_add(y.slope);
        }
        self
    }

    fn scaled(mut self, k: u32) -> Self {
        for x in &mut self.0 {
            x.base = x.base.wrapping_mul(k);
            x.slope = x.slope.wrapping_mul(k);
        }
        self
    }

    fn multiply(self, other: Self) -> Option<Self> {
        // Never approximate products between samples or a squared fraction.
        let scalar = |x: &Self| x.0[1..].iter().all(|&w| w == Weight::default());
        let (k, mut terms) = if scalar(&self) {
            (self.0[0], other)
        } else if scalar(&other) {
            (other.0[0], self)
        } else {
            return None;
        };
        for x in &mut terms.0 {
            if k.slope != 0 && x.slope != 0 {
                return None;
            }
            x.slope = x
                .slope
                .wrapping_mul(k.base)
                .wrapping_add(x.base.wrapping_mul(k.slope));
            x.base = x.base.wrapping_mul(k.base);
        }
        Some(terms)
    }
}

#[derive(Clone, Copy)]
enum Keys {
    Stream {
        address: Address,
        cursor: Cursor,
    },
    Fixed {
        phase: u8,
        delta: u8,
        shift: u8,
        count: Count,
    },
}

impl Keys {
    fn parse(body: &[FastOp], cc: u8) -> Option<(Self, u8, &[FastOp], &[FastOp])> {
        if body.first()?.kind == K_MOVZX_RM {
            let (ops, cursor) = Cursor::split(body, cc)?;
            let (load, rest) = ops.split_first()?;
            let address = Address::new(load)?;
            if load.w != 32
                || load.x & 63 != 8
                || !cursor.valid_address(address)
                || body.last()?.kind == K_INC_R
            {
                return None;
            }
            return Some((Self::Stream { address, cursor }, load.r0, rest, ops));
        }
        let [copy, shift, terms @ .., advance, test] = body else {
            return None;
        };
        let count = Count::parse(test, cc)?;
        let (phase, delta, index) = (copy.r1, advance.r1, copy.r0);
        if (copy.kind, copy.w) != (K_MOV_RR, 32)
            || (shift.kind, shift.x, shift.r0, shift.w) != (K_SHIFT_RI, S_SHR, index, 32)
            || !(1..32).contains(&shift.imm)
            || (advance.kind, advance.x, advance.r0, advance.w) != (K_ALU_RR, A_ADD, phase, 32)
            || !distinct(&[phase, delta, count.reg, index])
        {
            return None;
        }
        Some((
            Self::Fixed {
                phase,
                delta,
                shift: shift.imm as u8,
                count,
            },
            index,
            terms,
            &body[..body.len() - 2],
        ))
    }

    fn protected(self, r: u8) -> bool {
        match self {
            Self::Stream { cursor, .. } => cursor.protected(r),
            Self::Fixed {
                phase,
                delta,
                count,
                ..
            } => r == phase || r == delta || r == count.reg,
        }
    }

    fn finish(self, cpu: &mut Cpu, n: u32) {
        match self {
            Self::Stream { cursor, .. } => cursor.finish(cpu, n),
            Self::Fixed {
                phase,
                delta,
                count,
                ..
            } => {
                let next = (cpu.gpr[phase as usize] as u32)
                    .wrapping_add(n.wrapping_mul(cpu.gpr[delta as usize] as u32));
                cpu.rset(phase, 32, u64::from(next));
                count.finish(cpu, n);
            }
        }
    }
}

pub(super) struct Weighted {
    keys: Keys,
    taps: Box<[Table]>,
    form: Form,
    acc: u8,
    shift: u8,
    tail: Box<[FastOp]>,
}

impl Weighted {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (keys, index, terms, tail) = Keys::parse(body, cc)?;
        let (sum, mut ops) = terms.split_last()?;
        let acc = sum.r0;
        if !distinct(&[index, acc])
            || keys.protected(index)
            || keys.protected(acc)
            || (sum.kind, sum.x, sum.w) != (K_ALU_RR, A_ADD, 32)
            || sum.r1 >= 16
        {
            return None;
        }
        let mut output_shift = 0;
        if let Some(last) = ops.last() {
            if (last.kind, last.x, last.w, last.r0) == (K_SHIFT_RI, S_SHR, 32, sum.r1) {
                if !(1..32).contains(&last.imm) {
                    return None;
                }
                output_shift = last.imm as u8;
                ops = &ops[..ops.len() - 1];
            }
        }
        // Precompute the complete clobber set before accepting any table
        // base. An invariant must also survive the backedge.
        let mut changed = [false; 16];
        changed[acc as usize] = true;
        changed[index as usize] = true;
        for op in ops {
            if !writable(op.r0) || op.w != 32 || op.r0 == acc || keys.protected(op.r0) {
                return None;
            }
            changed[op.r0 as usize] = true;
        }
        let mut mutable = [0u8; 16];
        let mut used = 0;
        for r in 0..16 {
            if changed[r] {
                if let Keys::Stream { address, .. } = keys {
                    if address.scale(r as u8) != 0 {
                        return None;
                    }
                }
            }
            if changed[r] || keys.protected(r as u8) {
                mutable[used] = r as u8;
                used += 1;
            }
        }
        let mut values = [None; 16];
        let mut taps = Vec::new();
        let mut index_live = true;
        for op in ops {
            let read = |r: u8| *values.get(r as usize)?;
            let value = match op.kind {
                K_MOVZX_RM if index_live && op.x & 63 == 8 && taps.len() < TAPS => {
                    taps.push(Table::parse(op, index, &mutable[..used])?);
                    let mut x = Form::default();
                    x.0[taps.len()].base = 1;
                    x
                }
                K_MOVZX_RR => {
                    let Keys::Fixed { phase, shift, .. } = keys else {
                        return None;
                    };
                    if op.r1 != phase || !matches!(shift, 8 | 16) || op.x & 63 != shift {
                        return None;
                    }
                    let mut x = Form::default();
                    x.0[0].slope = 1;
                    x
                }
                K_MOV_RI => Form::constant(op.imm as u32),
                K_MOV_RR => read(op.r1)?,
                K_IMUL_RRI => read(op.r1)?.scaled(op.imm as u32),
                K_IMUL_RR => read(op.r0)?.multiply(read(op.r1)?)?,
                K_SHIFT_RI if op.x == S_SHL && op.imm < 32 => read(op.r0)?.scaled(1 << op.imm),
                K_ALU_RR | K_ALU_RI if matches!(op.x, A_ADD | A_SUB) => {
                    let y = if op.kind == K_ALU_RR {
                        read(op.r1)?
                    } else {
                        Form::constant(op.imm as u32)
                    };
                    read(op.r0)?.add(if op.x == A_SUB { y.scaled(u32::MAX) } else { y })
                }
                K_LEA => {
                    let address = Address::new(op)?;
                    let mut x = Form::constant(address.disp as u32);
                    if address.base != RNONE {
                        x = x.add(read(address.base)?);
                    }
                    if address.index != RNONE {
                        x = x.add(read(address.index)?.scaled(1 << address.shift));
                    }
                    x
                }
                _ => return None,
            };
            values[op.r0 as usize] = Some(value);
            index_live &= op.r0 != index;
        }
        if taps.is_empty() {
            return None;
        }
        Some(Self {
            keys,
            taps: taps.into(),
            form: values[sum.r1 as usize]?,
            acc,
            shift: output_shift,
            tail: tail.into(),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.taps) + core::mem::size_of_val(&*self.tail)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let (n, max) = match self.keys {
            Keys::Stream { cursor, .. } => (cursor.trips(cpu, limit), 255),
            Keys::Fixed { count, shift, .. } => {
                (count.trips(cpu, limit), u64::from(u32::MAX >> shift))
            }
        };
        if n == 0 {
            return 0;
        }
        let Some(first) = self.taps[0].bind(cpu, max, 1) else {
            return 0;
        };
        let mut table = [first; TAPS];
        for (slot, tap) in table.iter_mut().zip(&self.taps).skip(1) {
            let Some(bound) = tap.bind(cpu, max, 1) else {
                return 0;
            };
            *slot = bound;
        }
        let mut total = cpu.gpr[self.acc as usize] as u32;
        match self.keys {
            Keys::Stream { address, cursor } => {
                let start = address.at(cpu);
                let step = address.scale(cursor.step.reg) * cursor.step.delta;
                if !span(start, step, 1, n) {
                    return 0;
                }
                let key = move |i: u32| {
                    let p = start + step * u64::from(i);
                    (unsafe { mem::load_acq_aligned(p as usize, 8) }, 0)
                };
                total = unsafe { self.reduce(total, table, n - 1, key) };
            }
            Keys::Fixed {
                phase,
                delta,
                shift,
                ..
            } => {
                let p = cpu.gpr[phase as usize] as u32;
                let inc = cpu.gpr[delta as usize] as u32;
                let [bias, left, right, ..] = self.form.0;
                if self.taps.len() == 2
                    && bias.slope == 0
                    && left.slope == u32::MAX
                    && right == (Weight { base: 0, slope: 1 })
                    && table[0].unit_stride()
                    && table[1].unit_stride()
                {
                    // Complementary coefficients give (L-f)*a + f*b =
                    // L*a + f*(b-a) in the same modular arithmetic. Keep
                    // both guest reads even for f=0 or equal addresses.
                    let [first, second, ..] = table.map(|t| t.at(0));
                    let mut phase = p;
                    let mask = (1u32 << shift) - 1;
                    for _ in 1..n {
                        let idx = (phase >> shift) as usize;
                        let a = unsafe { mem::load_acq_aligned(first + idx, 8) } as u32;
                        let b = unsafe { mem::load_acq_aligned(second + idx, 8) } as u32;
                        let v = bias
                            .base
                            .wrapping_add(left.base.wrapping_mul(a))
                            .wrapping_add((phase & mask).wrapping_mul(b.wrapping_sub(a)));
                        total = total.wrapping_add(v >> self.shift);
                        phase = phase.wrapping_add(inc);
                    }
                } else {
                    let key = move |i: u32| {
                        let x = p.wrapping_add(i.wrapping_mul(inc));
                        (u64::from(x >> shift), x & ((1u32 << shift) - 1))
                    };
                    total = unsafe { self.reduce(total, table, n - 1, key) };
                }
            }
        }
        if n > 1 {
            cpu.rset(self.acc, 32, u64::from(total));
            self.keys.finish(cpu, n - 1);
        }
        // Only the last iteration writes observable temporary values.
        // Consume its original ordered accesses exactly once.
        for op in &self.tail {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done));
        }
        self.keys.finish(cpu, 1);
        n
    }

    #[inline(always)]
    unsafe fn reduce(
        &self,
        seed: u32,
        table: [Bound; TAPS],
        n: u32,
        key: impl Fn(u32) -> (u64, u32),
    ) -> u32 {
        #[inline(never)]
        unsafe fn fold<const N: usize>(
            plan: &Weighted,
            mut sum: u32,
            table: [Bound; TAPS],
            n: u32,
            key: impl Fn(u32) -> (u64, u32),
        ) -> u32 {
            for i in 0..n {
                let (index, fraction) = key(i);
                let mut value = plan.form.0[0].at(fraction);
                for (j, tap) in table[..N].iter().enumerate() {
                    let x = unsafe { mem::load_acq_aligned(tap.at(index), 8) } as u32;
                    value = value.wrapping_add(x.wrapping_mul(plan.form.0[j + 1].at(fraction)));
                }
                sum = sum.wrapping_add(value >> plan.shift);
            }
            sum
        }
        unsafe {
            match self.taps.len() {
                1 => fold::<1>(self, seed, table, n, key),
                2 => fold::<2>(self, seed, table, n, key),
                3 => fold::<3>(self, seed, table, n, key),
                4 => fold::<4>(self, seed, table, n, key),
                _ => unreachable!(),
            }
        }
    }
}
