//! Update indexed halfword counters and expand keys to eight-byte records.
//! Each field stays a separate guest access. A counter, an output and a
//! later lookup may all refer to the same backing memory.
use super::control::{Step, Stop};
use super::indexed::Table;
use super::*;

pub(super) struct Normalize(Box<Layout>);

struct Layout {
    record: Address,
    counters: Table,
    bytes: Table,
    words: Table,
    step: Step,
    stop: Stop,
    key: u8,
    value: u8,
    rank: u8,
    shift_base: u8,
    adjustment: u8,
    increment: u16,
}

impl Normalize {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [read, count, inc, put_count, scan, bias, diff, put_shift, shift, sub, put_value, byte, put_byte, word, put_word, next, test] =
            body
        else {
            return None;
        };
        let step = Step::parse(next)?;
        let stop = Stop::parse(test, cc, step)?;
        let (key, value, rank) = (read.r0, count.r0, scan.r0);
        let written = [key, value, rank, 1, step.reg];
        if !distinct(&written) || written.contains(&stop.other()) {
            return None;
        }
        let fixed = |r| r < 16 && !written.contains(&r) && !stop.changed(r);
        let store = |op: &FastOp, w, src| (op.kind, op.w, op.r1) == (K_MOV_MR, w, src);
        if (read.kind, read.w) != (K_MOV_RM, 32)
            || (count.kind, count.w, count.x & 63) != (K_MOVZX_RM, 32, 16)
            || (inc.kind, inc.w, inc.r0, inc.base, inc.index) != (K_LEA, 32, 1, value, RNONE)
            || !store(put_count, 16, 1)
            || (scan.kind, scan.w, scan.r1) != (K_BSR_RR, 32, value)
            || (bias.kind, bias.w, bias.r0) != (K_MOV_RR, 32, 1)
            || !fixed(bias.r1)
            || (diff.kind, diff.w, diff.r0, diff.r1, diff.x) != (K_ALU_RR, 32, 1, rank, A_SUB)
            || !store(put_shift, 8, 1)
            || (shift.kind, shift.w, shift.r0, shift.x) != (K_SHIFT_RCL, 32, value, S_SHL)
            || (sub.kind, sub.w, sub.r0, sub.x) != (K_ALU_RR, 32, value, A_SUB)
            || !fixed(sub.r1)
            || !store(put_value, 16, value)
            || (byte.kind, byte.w, byte.r0, byte.x & 63) != (K_MOVZX_RM, 32, 1, 8)
            || !store(put_byte, 8, 1)
            || (word.kind, word.w, word.r0) != (K_MOV_RM, 32, 1)
            || !store(put_word, 32, 1)
        {
            return None;
        }
        let record = Address::new(put_value)?;
        if [record.base, record.index]
            .into_iter()
            .any(|r| r != RNONE && r != step.reg && !fixed(r))
            || !Address::new(put_byte)?.follows(&record, 2)
            || !Address::new(put_shift)?.follows(&record, 3)
            || !Address::new(read)?.follows(&record, 4)
            || !Address::new(put_word)?.follows(&record, 4)
        {
            return None;
        }
        let table = |op: &FastOp| {
            if stop.changed(op.base) || stop.changed(op.index) {
                return None;
            }
            Table::parse(op, key, &written)
        };
        let counters = table(count)?;
        if !counters.same(table(put_count)?) {
            return None;
        }
        Some(Self(Box::new(Layout {
            record,
            counters,
            bytes: table(byte)?,
            words: table(word)?,
            step,
            stop,
            key,
            value,
            rank,
            shift_base: bias.r1,
            adjustment: sub.r1,
            increment: inc.disp as u16,
        })))
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of::<Layout>()
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let plan = &*self.0;
        let n = plan.stop.trips(cpu, plan.step, limit);
        let first = plan.record.at(cpu);
        let stride = plan.step.delta * plan.record.scale(plan.step.reg);
        if n == 0 || !span(first, stride, 8, n) {
            return 0;
        }
        // Numeric proofs cover every possible loaded key. Do not pre-read
        // records to infer a smaller range. Earlier stores can change a key.
        let max = u64::from(u32::MAX);
        let (Some(counters), Some(bytes), Some(words)) = (
            plan.counters.bind(cpu, max, 2),
            plan.bytes.bind(cpu, max, 1),
            plan.words.bind(cpu, max, 4),
        ) else {
            return 0;
        };
        let shift_base = cpu.gpr[plan.shift_base as usize] as u32;
        let adjustment = cpu.gpr[plan.adjustment as usize] as u32;
        let mut rank = cpu.gpr[plan.rank as usize] as u32;
        let mut ranked = false;
        let (mut key, mut value, mut word) = (0, 0, 0);
        let mut p = first as usize;
        macro_rules! expand {
            ($load:ident,$store:ident) => {
                for _ in 0..n {
                    key = unsafe { mem::$load(p + 4, 32) };
                    let counter = counters.at(key);
                    let old = unsafe { mem::$load(counter, 16) } as u32;
                    let next = (old as u16).wrapping_add(plan.increment);
                    unsafe { mem::$store(counter, 16, u64::from(next)) };
                    // BSR leaves the destination and its ABI width alone on
                    // zero, including after a nonzero value in an earlier trip.
                    if old != 0 {
                        rank = 31 - old.leading_zeros();
                        ranked = true;
                    }
                    let shift = shift_base.wrapping_sub(rank);
                    unsafe { mem::store_rel_aligned(p + 3, 8, u64::from(shift)) };
                    value = old.wrapping_shl(shift).wrapping_sub(adjustment);
                    unsafe { mem::$store(p, 16, u64::from(value)) };
                    let byte = unsafe { mem::load_acq_aligned(bytes.at(key), 8) };
                    unsafe { mem::store_rel_aligned(p + 2, 8, byte) };
                    word = unsafe { mem::$load(words.at(key), 32) };
                    unsafe { mem::$store(p + 4, 32, word) };
                    p += stride as usize;
                }
            };
        }
        if (first | stride) & 3 == 0 && counters.aligned(16) && words.aligned(32) {
            expand!(load_acq_aligned, store_rel_aligned);
        } else {
            expand!(load_acq, store_rel);
        }
        cpu.rset(plan.key, 32, key);
        cpu.rset(plan.value, 32, u64::from(value));
        cpu.rset(1, 32, word);
        if ranked {
            cpu.rset(plan.rank, 32, u64::from(rank));
        }
        plan.stop.finish(cpu, plan.step, n);
        n
    }
}
