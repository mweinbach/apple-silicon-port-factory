//! Add to buckets indexed by input bytes or words. The guest may alias the
//! source and bucket table, so each load/add/store completes before the next
//! input. Locked updates are a distinct FastOp and are never admitted.

use super::control::{Step, Stop};
use super::indexed::Table;
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Extract {
    shift: u32,
    mask: u64,
}

impl Extract {
    fn parse(ops: &[FastOp], temp: u8, width: u8, bits: u8) -> Option<Self> {
        let mut shift = 0;
        let mut mask = (1u64 << bits) - 1;
        for op in ops {
            if op.r0 != temp || op.w != width {
                return None;
            }
            match op.kind {
                K_SHIFT_RI if op.x == S_SHR && op.imm < u64::from(width) => {
                    shift = (shift + op.imm as u32).min(63);
                    mask >>= op.imm;
                }
                K_ALU_RI if op.x == A_AND => mask &= op.imm,
                _ => return None,
            }
        }
        Some(Self { shift, mask })
    }
}

pub(super) struct Scatter {
    addr: Address,
    step: Step,
    stop: Stop,
    table: Table,
    extract: Extract,
    bits: u8,
    bucket_bits: u8,
    delta: u64,
    temp: u8,
    width: u8,
    unroll: u32,
}

fn delta(op: &FastOp) -> Option<u64> {
    match op.kind {
        K_INC_M => Some(1),
        K_DEC_M => Some(u64::MAX),
        K_ALU_MI if op.x & 63 == A_ADD => Some(op.imm),
        K_ALU_MI if op.x & 63 == A_SUB => Some(op.imm.wrapping_neg()),
        _ => None,
    }
}

impl Scatter {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [ops @ .., update, test] = body else {
            return None;
        };
        let first = ops.first()?;
        let temp = first.r0;
        let width = first.w;
        let bits = first.x & 63;
        if first.kind != K_MOVZX_RM
            || !matches!(bits, 8 | 16)
            || !matches!(width, 32 | 64)
            || !writable(temp)
        {
            return None;
        }
        let addr = Address::new(first)?;
        let step = Step::parse(update)?;
        let stop = Stop::parse(test, cc, step)?;
        if temp == step.reg
            || temp == stop.other()
            || addr.scale(temp) != 0
            || stop.changed(addr.base)
            || stop.changed(addr.index)
        {
            return None;
        }
        let end = ops.iter().position(|op| delta(op).is_some())?;
        if !(1..=3).contains(&end) || ops.len() % (end + 1) != 0 {
            return None;
        }
        let extract = Extract::parse(&ops[1..end], temp, width, bits)?;
        let bucket_bits = ops[end].w;
        let add = delta(&ops[end])?;
        let changed = [step.reg, temp, stop.other()];
        let table = Table::parse(&ops[end], temp, &changed)?;
        if !matches!(bucket_bits, 8 | 16 | 32 | 64) {
            return None;
        }
        for (i, chunk) in ops.chunks_exact(end + 1).enumerate() {
            let load = &chunk[0];
            let store = &chunk[end];
            if load.kind != first.kind
                || load.r0 != temp
                || load.w != width
                || load.x & 63 != bits
                || !Address::new(load)?.follows(&addr, i as u64 * u64::from(bits / 8))
                || Extract::parse(&chunk[1..end], temp, width, bits)? != extract
                || store.w != bucket_bits
                || delta(store)? != add
                || !Table::parse(store, temp, &changed)?.same(table)
            {
                return None;
            }
        }
        let unroll = (ops.len() / (end + 1)) as u32;
        if addr.scale(step.reg) * step.delta != u64::from(unroll) * u64::from(bits / 8) {
            return None;
        }
        Some(Self {
            addr,
            step,
            stop,
            table,
            extract,
            bits,
            bucket_bits,
            delta: add,
            temp,
            width,
            unroll,
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let inputs = n * self.unroll;
        let base = self.addr.at(cpu);
        if n == 0 || !is_valid_guest_range(base, inputs as usize * usize::from(self.bits / 8)) {
            return 0;
        }
        let Some(table) =
            self.table
                .bind(cpu, self.extract.mask, usize::from(self.bucket_bits / 8))
        else {
            return 0;
        };
        let mut last = 0;
        let mut p = base as usize;
        macro_rules! scatter {
            ($bits:literal,$load:ident,$store:ident) => {
                for _ in 0..inputs {
                    let x = if self.bits == 8 {
                        unsafe { mem::load_acq(p, 8) }
                    } else {
                        unsafe { mem::load_acq(p, 16) }
                    };
                    p += usize::from(self.bits / 8);
                    last = (x >> self.extract.shift) & self.extract.mask;
                    let dest = table.at(last);
                    let old = unsafe { mem::$load(dest, $bits) };
                    unsafe { mem::$store(dest, $bits, old.wrapping_add(self.delta)) };
                }
            };
        }
        match (self.bucket_bits, table.aligned(u32::from(self.bucket_bits))) {
            (8, _) => scatter!(8, load_acq_aligned, store_rel_aligned),
            (16, true) => scatter!(16, load_acq_aligned, store_rel_aligned),
            (32, true) => scatter!(32, load_acq_aligned, store_rel_aligned),
            (64, true) => scatter!(64, load_acq_aligned, store_rel_aligned),
            (16, false) => scatter!(16, load_acq, store_rel),
            (32, false) => scatter!(32, load_acq, store_rel),
            (64, false) => scatter!(64, load_acq, store_rel),
            _ => unreachable!(),
        }
        cpu.rset(self.temp, self.width, last);
        self.stop.finish(cpu, self.step, n);
        n
    }
}

/// Scatter consecutive narrow inputs to two masked positions per trip.
/// The increment between trips need not equal twice the lane separation.
/// All position arithmetic wraps at 32 bits, including the first index.
pub(super) struct Spread {
    input: Address,
    table: Table,
    step: Step,
    stop: Stop,
    position: u8,
    slot: u8,
    value: u8,
    mask: u8,
    distance: u8,
    increment: u8,
    bits: u8,
}

impl Spread {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [copy, first, read, store, sum, second, next, save, advance, wrap, update, test] = body
        else {
            return None;
        };
        let step = Step::parse(update)?;
        let stop = Stop::parse(test, cc, step)?;
        let (position, slot, value) = (copy.r1, copy.r0, read.r0);
        let writes = [position, slot, value, step.reg];
        if !distinct(&writes) || writes.contains(&stop.other()) {
            return None;
        }
        let distance = if sum.base == position {
            sum.index
        } else if sum.index == position {
            sum.base
        } else {
            return None;
        };
        let (mask, increment) = (first.r1, advance.r1);
        let fixed = |r| r < RNONE && !writes.contains(&r) && !stop.changed(r);
        let masked = |op: &FastOp, reg| {
            (op.kind, op.x, op.w, op.r0, op.r1) == (K_ALU_RR, A_AND, 32, reg, mask)
        };
        if (copy.kind, copy.w) != (K_MOV_RR, 32)
            || (sum.kind, sum.w, sum.r0, sum.x >> 6, sum.disp) != (K_LEA, 32, slot, 0, 0)
            || (advance.kind, advance.x, advance.w, advance.r0) != (K_ALU_RR, A_ADD, 32, position)
            || ![mask, distance, increment].into_iter().all(fixed)
            || !masked(first, slot)
            || !masked(second, slot)
            || !masked(wrap, position)
        {
            return None;
        }
        let bits = read.x & 63;
        let bytes = u64::from(bits / 8);
        let input = Address::new(read)?;
        if !matches!(bits, 8 | 16)
            || ![read, next]
                .iter()
                .all(|op| (op.kind, op.x & 63, op.w, op.r0) == (K_MOVZX_RM, bits, 32, value))
            || !Address::new(next)?.follows(&input, bytes)
            || input.scale(step.reg) * step.delta != 2 * bytes
            || [position, slot, value].iter().any(|&r| input.scale(r) != 0)
            || stop.changed(input.base)
            || stop.changed(input.index)
            || ![store, save]
                .iter()
                .all(|op| (op.kind, op.w, op.r1) == (K_MOV_MR, 32, value))
        {
            return None;
        }
        let unstable = [position, slot, value, step.reg, stop.other()];
        let table = Table::parse(store, slot, &unstable)?;
        if !table.same(Table::parse(save, slot, &unstable)?) {
            return None;
        }
        Some(Self {
            input,
            table,
            step,
            stop,
            position,
            slot,
            value,
            mask,
            distance,
            increment,
            bits,
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let base = self.input.at(cpu);
        let bytes = usize::from(self.bits / 8);
        if n == 0 || !is_valid_guest_range(base, n as usize * 2 * bytes) {
            return 0;
        }
        let mask = cpu.gpr[self.mask as usize] as u32;
        let distance = cpu.gpr[self.distance as usize] as u32;
        let increment = cpu.gpr[self.increment as usize] as u32;
        let Some(table) = self.table.bind(cpu, u64::from(mask), 4) else {
            return 0;
        };
        let mut pos = cpu.gpr[self.position as usize] as u32;
        let (mut slot, mut value) = (0, 0);
        let mut p = base as usize;
        // The first store can change the next input or address the same
        // entry as the second. Preserve all four accesses in guest order.
        macro_rules! spread {
            ($bits:literal, $store:ident) => {
                for _ in 0..n {
                    let x = unsafe { mem::load_acq(p, $bits) };
                    unsafe { mem::$store(table.at(u64::from(pos & mask)), 32, x) };
                    slot = pos.wrapping_add(distance) & mask;
                    value = unsafe { mem::load_acq(p + bytes, $bits) };
                    unsafe { mem::$store(table.at(u64::from(slot)), 32, value) };
                    pos = pos.wrapping_add(increment) & mask;
                    p += bytes * 2;
                }
            };
        }
        match (self.bits, table.aligned(32)) {
            (8, true) => spread!(8, store_rel_aligned),
            (8, false) => spread!(8, store_rel),
            (16, true) => spread!(16, store_rel_aligned),
            (16, false) => spread!(16, store_rel),
            _ => unreachable!(),
        }
        cpu.rset(self.position, 32, u64::from(pos));
        cpu.rset(self.slot, 32, u64::from(slot));
        cpu.rset(self.value, 32, value);
        self.stop.finish(cpu, self.step, n);
        n
    }
}

/// A multiplicative hash followed by a conditional min/max update.
/// Some compilers schedule the next input before the previous store.
/// This schedule is observable even for ordinary, unlocked guest memory.
pub(super) struct Extrema {
    addr: Address,
    step: Step,
    stop: Stop,
    table: Table,
    factor: u32,
    shift: u32,
    flip: u32,
    regs: [u8; 3],
    unroll: u32,
    pipeline: bool,
}

impl Extrema {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [ops @ .., update, test] = body else {
            return None;
        };
        if ops.is_empty() || ops.len() % 7 != 0 || ops.iter().any(|op| op.w != 32) {
            return None;
        }
        let step = Step::parse(update)?;
        let stop = Stop::parse(test, cc, step)?;
        let unroll = (ops.len() / 7) as u32;
        let first = &ops[0];
        let addr = Address::new(first)?;
        let (key, index, best) = (first.r0, ops[1].r0, ops[3].r0);
        let regs = [key, index, best];
        if !distinct(&regs)
            || regs
                .iter()
                .any(|&r| r == step.reg || r == stop.other() || addr.scale(r) != 0)
            || stop.changed(addr.base)
            || stop.changed(addr.index)
            || addr.scale(step.reg) * step.delta != u64::from(unroll) * 4
        {
            return None;
        }
        let factor = ops[1].imm as u32;
        let shift = ops[2].imm;
        if !(1..32).contains(&shift) {
            return None;
        }
        let changed = [step.reg, stop.other(), key, index, best];
        let table = Table::parse(&ops[3], index, &changed)?;
        let (flip, _) = aggregate::selection(&ops[4], &ops[5], key, best, 32)?;
        let pipeline = ops[6].kind == K_MOV_RM;
        let input = |load: &FastOp, i: u32| -> Option<()> {
            (load.kind == K_MOV_RM
                && load.r0 == key
                && Address::new(load)?.follows(&addr, u64::from(i) * 4))
            .then_some(())
        };
        let mut rest = ops;
        for i in 0..unroll {
            if i == 0 || !pipeline {
                let (load, tail) = rest.split_first()?;
                input(load, i)?;
                rest = tail;
            }
            let [mul, shr, read, cmp, select, tail @ ..] = rest else {
                return None;
            };
            if (mul.kind, mul.r0, mul.r1, mul.imm as u32) != (K_IMUL_RRI, index, key, factor)
                || (shr.kind, shr.x, shr.r0, shr.imm) != (K_SHIFT_RI, S_SHR, index, shift)
                || (read.kind, read.r0) != (K_MOV_RM, best)
                || !Table::parse(read, index, &changed)?.same(table)
                || aggregate::selection(cmp, select, key, best, 32)?.0 != flip
            {
                return None;
            }
            rest = tail;
            if pipeline && i + 1 < unroll {
                let (load, tail) = rest.split_first()?;
                input(load, i + 1)?;
                rest = tail;
            }
            let (store, tail) = rest.split_first()?;
            if (store.kind, store.r1) != (K_MOV_MR, best)
                || !Table::parse(store, index, &changed)?.same(table)
            {
                return None;
            }
            rest = tail;
        }
        rest.is_empty().then_some(Self {
            addr,
            step,
            stop,
            table,
            factor,
            shift: shift as u32,
            flip: flip as u32,
            regs,
            unroll,
            pipeline,
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let base = self.addr.at(cpu);
        let bytes = 4 * self.unroll as usize;
        if n == 0 || !is_valid_guest_range(base, bytes * n as usize) {
            return 0;
        }
        let Some(table) = self.table.bind(cpu, u64::from(u32::MAX >> self.shift), 4) else {
            return 0;
        };
        let mut p = base as usize;
        let mut last = [0u32; 3];
        macro_rules! update {
            ($load:ident, $store:ident, $ahead:literal, $width:expr) => {
                for _ in 0..n {
                    let mut key = unsafe { mem::$load(p, 32) } as u32;
                    for i in 0..$width {
                        let index = key.wrapping_mul(self.factor) >> self.shift;
                        let dest = table.at(u64::from(index));
                        let old = unsafe { mem::$load(dest, 32) } as u32;
                        let best = (old ^ self.flip).max(key ^ self.flip) ^ self.flip;
                        last = [key, index, best];
                        p += 4;
                        if $ahead && i + 1 < $width {
                            key = unsafe { mem::$load(p, 32) } as u32;
                        }
                        unsafe { mem::$store(dest, 32, u64::from(best)) };
                        if !$ahead && i + 1 < $width {
                            key = unsafe { mem::$load(p, 32) } as u32;
                        }
                    }
                }
            };
        }
        // A two-key pipelined update can keep the next key in a
        // register instead of branching inside every guest iteration.
        // Keep its load before the first store, including on collisions.
        match (
            base & 3 == 0 && table.aligned(32),
            self.pipeline,
            self.unroll,
        ) {
            (true, true, 2) => update!(load_acq_aligned, store_rel_aligned, true, 2),
            (true, true, width) => update!(load_acq_aligned, store_rel_aligned, true, width),
            (true, false, width) => update!(load_acq_aligned, store_rel_aligned, false, width),
            (false, true, width) => update!(load_acq, store_rel, true, width),
            (false, false, width) => update!(load_acq, store_rel, false, width),
        }
        for (&r, x) in self.regs.iter().zip(last) {
            cpu.rset(r, 32, u64::from(x));
        }
        self.stop.finish(cpu, self.step, n);
        n
    }
}
