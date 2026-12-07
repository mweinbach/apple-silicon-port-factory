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
