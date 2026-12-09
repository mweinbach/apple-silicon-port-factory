//! Scalar byte recurrences. All parameters (including the multiplier,
//! fold mask, table contents and shift count) come from the guest.
//! The table path issues one real data-dependent load per input byte.

use super::control::{Count, Step, Stop};
use super::*;

pub(super) struct Multiply {
    source: Address,
    step: Step,
    stop: Stop,
    mask: u64,
    multiplier: u64,
    factor: u8,
    temp: u8,
    acc: u8,
    width: u8,
    signed: bool,
    temp_mixed: bool,
}

impl Multiply {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        // Accept pointer updates before or after the independent ALU
        // sequence. The load always comes before the update.
        let [load, rest @ .., test] = body else {
            return None;
        };
        if !matches!(load.kind, K_MOVSX_RM | K_MOVZX_RM)
            || load.x & 63 != 8
            || !matches!(load.w, 32 | 64)
            || !writable(load.r0)
        {
            return None;
        }
        let source = Address::new(load)?;
        let mut step = None;
        let mut arithmetic = [load; 3];
        let mut n = 0;
        for op in rest {
            if let Some(update) = Step::parse(op) {
                if step.replace(update).is_some() {
                    return None;
                }
            } else {
                *arithmetic.get_mut(n)? = op;
                n += 1;
            }
        }
        let step = step?;
        let stop = Stop::parse(test, cc, step)?;
        let temp = load.r0;
        let (mask, xor, mul) = match &arithmetic[..n] {
            [xor, mul] => (0, *xor, *mul),
            [fold, xor, mul]
                if fold.kind == K_ALU_RI
                    && fold.x == A_OR
                    && fold.r0 == temp
                    && fold.w == load.w =>
            {
                (fold.imm, *xor, *mul)
            }
            _ => return None,
        };
        let acc = mul.r0;
        let width = mul.w;
        if !matches!(width, 32 | 64)
            || !writable(acc)
            || (load.w != width && !(load.kind == K_MOVZX_RM && load.w == 32 && width == 64))
            || xor.kind != K_ALU_RR
            || xor.x != A_XOR
            || xor.w != width
            || !((xor.r0 == acc && xor.r1 == temp) || (xor.r0 == temp && xor.r1 == acc))
        {
            return None;
        }
        let factor = match mul.kind {
            K_IMUL_RR if xor.r0 == acc && mul.r1 < 16 => mul.r1,
            K_IMUL_RRI if mul.r1 == xor.r0 => RNONE,
            _ => return None,
        };
        let changes = |r| r == step.reg || r == temp || r == acc || stop.changed(r);
        if temp == acc
            || [acc, temp]
                .iter()
                .any(|&r| r == step.reg || r == stop.other())
            || changes(factor)
            || source.scale(step.reg) == 0
            || [source.base, source.index]
                .iter()
                .any(|&r| r != step.reg && changes(r))
        {
            return None;
        }
        Some(Self {
            source,
            step,
            stop,
            mask,
            multiplier: mul.imm,
            factor,
            temp,
            acc,
            width,
            signed: load.kind == K_MOVSX_RM,
            temp_mixed: xor.r0 == temp,
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let first = self.source.at(cpu);
        let delta = self.source.scale(self.step.reg) * self.step.delta;
        if n == 0 || !span(first, delta, 1, n) {
            return 0;
        }
        let mut acc = cpu.rget(self.acc, self.width);
        let mul = if self.factor == RNONE {
            self.multiplier
        } else {
            cpu.rget(self.factor, self.width)
        };
        // Only low bits are observed, so a 64-bit recurrence gives the
        // same low 32 bits at every iteration for the 32-bit form.
        let mut temp = 0;
        let mut mixed = 0;
        for i in 0..n {
            let addr = first + delta * u64::from(i);
            let v = unsafe { mem::load_acq(addr as usize, 8) };
            temp = (if self.signed {
                v as i8 as i64 as u64
            } else {
                v
            }) | self.mask;
            mixed = acc ^ temp;
            acc = mixed.wrapping_mul(mul);
        }
        cpu.rset(
            self.temp,
            self.width,
            if self.temp_mixed { mixed } else { temp },
        );
        cpu.rset(self.acc, self.width, acc);
        self.stop.finish(cpu, self.step, n);
        n
    }
}

pub(super) struct Table {
    source: Address,
    table: Address,
    step: Step,
    count: Count,
    byte: u8,
    index: u8,
    acc: u8,
    shift: u32,
}

impl Table {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [a, b, c, d, e, f, test] = body else {
            return None;
        };
        let count = Count::after(test, cc, &body[..body.len() - 1])?;
        // The two byte reads (input and low accumulator byte) commute
        // only after proving that their destinations do not alias.
        let (load, update, low, xor, shift, mix) = if a.kind == K_MOVZX_RM {
            (a, b, c, d, e, f)
        } else {
            (b, f, a, c, d, e)
        };
        let step = Step::parse(update)?;
        if load.kind != K_MOVZX_RM
            || load.x & 63 != 8
            || !matches!(load.w, 32 | 64)
            || low.kind != K_MOVZX_RR
            || low.x != 8
            || !matches!(low.w, 32 | 64)
            || xor.kind != K_ALU_RR
            || xor.x != A_XOR
            || !matches!(xor.w, 32 | 64)
            || xor.r0 != low.r0
            || xor.r1 != load.r0
            || shift.kind != K_SHIFT_RI
            || shift.x != S_SHR
            || shift.w != 32
            || shift.r0 != low.r1
            || !(1..32).contains(&shift.imm)
            || mix.kind != K_ALU_RM
            || mix.x & 63 != A_XOR
            || mix.w != 32
            || mix.r0 != shift.r0
            || mix.index != low.r0
        {
            return None;
        }
        let source = Address::new(load)?;
        let mut table = Address::new(mix)?;
        table.index = RNONE; // the dynamic index is supplied by the recurrence
        let written = [step.reg, count.reg, load.r0, low.r0, shift.r0];
        if !distinct(&written)
            || written.contains(&table.base)
            || source.scale(step.reg) == 0
            || [source.base, source.index]
                .iter()
                .any(|&r| r != step.reg && written.contains(&r))
        {
            return None;
        }
        Some(Self {
            source,
            table,
            step,
            count,
            byte: load.r0,
            index: low.r0,
            acc: shift.r0,
            shift: shift.imm as u32,
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.count.trips(cpu, limit);
        let first = self.source.at(cpu);
        let delta = self.source.scale(self.step.reg) * self.step.delta;
        let base = self.table.at(cpu);
        // The full possible index range is a numeric bound only. Never
        // sample the table or assume any particular polynomial.
        if !span(first, delta, 1, n) || !is_valid_guest_range(base, (255 << self.table.shift) + 4) {
            return 0;
        }
        let mut acc = cpu.gpr[self.acc as usize] as u32;
        let mut last = 0;
        let mut index = 0;
        for i in 0..n {
            let addr = first + delta * u64::from(i);
            last = unsafe { mem::load_acq(addr as usize, 8) };
            index = last ^ u64::from(acc as u8);
            let addr = base + (index << self.table.shift);
            acc = (acc >> self.shift) ^ unsafe { mem::load_acq(addr as usize, 32) } as u32;
        }
        cpu.rset(self.byte, 32, last);
        cpu.rset(self.index, 32, index);
        cpu.rset(self.acc, 32, u64::from(acc));
        self.step.finish(cpu, n);
        self.count.finish(cpu, n);
        n
    }
}
