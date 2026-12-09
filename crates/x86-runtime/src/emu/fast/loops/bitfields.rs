//! Predicated bit-field reductions. A masked byte is shifted by CL and
//! merged into a partial word. Two SETcc results decide whether to fold
//! the word and reset the state. Replay the final iteration to expose all
//! temporary registers, including partial byte writes.

use super::control::Cursor;
use super::*;

pub(super) struct BitFields {
    addr: Address,
    cursor: Cursor,
    sum: u8,
    word: u8,
    mask: u32,
    factor: u32,
    step: u32,
    threshold: u32,
    negative: bool,
    equal: bool,
    reset_word: u8,
    reset_count: u8,
    tail: Box<[FastOp]>,
}

fn factor(ops: &[FastOp], sum: u8, prev: u8) -> Option<u32> {
    match ops {
        [mul] if (mul.kind, mul.r0, mul.r1, mul.w) == (K_IMUL_RRI, sum, prev, 32) => {
            Some(mul.imm as u32)
        }
        [copy, shift, adjust]
            if (copy.kind, copy.r0, copy.r1, copy.w) == (K_MOV_RR, sum, prev, 32)
                && (shift.kind, shift.r0, shift.x, shift.w) == (K_SHIFT_RI, sum, S_SHL, 32)
                && shift.imm < 32
                && (adjust.kind, adjust.r0, adjust.r1, adjust.w) == (K_ALU_RR, sum, prev, 32) =>
        {
            let scale = 1u32 << shift.imm;
            match adjust.x {
                A_ADD => Some(scale.wrapping_add(1)),
                A_SUB => Some(scale.wrapping_sub(1)),
                _ => None,
            }
        }
        _ => None,
    }
}

impl BitFields {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let (ops, cursor) = Cursor::split(body, cc)?;
        let [save, read, copy, mask, shift, merge, test, sign, cmp, equal, combine, scale @ .., fold, advance, check, reset_word, reset_count, keep] =
            ops
        else {
            return None;
        };
        let (prev, sum, tmp, word, flag) = (save.r0, read.r0, copy.r0, merge.r0, equal.r0);
        let addr = Address::new(read)?;
        let writes = [prev, sum, tmp, word, flag, 1];
        let invariant = |reg| reg < 16 && !writes.contains(&reg) && !cursor.protected(reg);
        if !distinct(&writes)
            || !cursor.valid_address(addr)
            || writes
                .iter()
                .any(|&r| cursor.protected(r) || addr.scale(r) != 0)
            || !invariant(reset_word.r1)
            || !invariant(reset_count.r1)
        {
            return None;
        }

        // The input register doubles as the sum, saved before its overwrite.
        // CL is implicit in K_SHIFT_RCL. A zero count still leaves the fully
        // defined 32-bit result of the preceding AND in the temporary.
        if (save.kind, save.w, save.r1) != (K_MOV_RR, 32, sum)
            || (read.kind, read.x & 63, read.w) != (K_MOVZX_RM, 8, 32)
            || (copy.kind, copy.w, copy.r1) != (K_MOV_RR, 32, sum)
            || (mask.kind, mask.x, mask.w, mask.r0) != (K_ALU_RI, A_AND, 32, tmp)
            || (shift.kind, shift.x, shift.w, shift.r0) != (K_SHIFT_RCL, S_SHL, 32, tmp)
            || (merge.kind, merge.x, merge.w, merge.r1) != (K_ALU_RR, A_OR, 32, tmp)
        {
            return None;
        }
        let byte_test =
            |op: &FastOp, r| (op.kind, op.x, op.w, op.r0, op.r1) == (K_ALU_RR, A_TEST, 8, r, r);
        if !byte_test(test, sum)
            || (sign.kind, sign.w, sign.r0) != (K_SETCC_R, 8, sum)
            || !matches!(sign.x, 9 | 10)
            || (cmp.kind, cmp.x, cmp.w, cmp.r0) != (K_ALU_RI, A_CMP, 32, 1)
            || (equal.kind, equal.w) != (K_SETCC_R, 8)
            || !matches!(equal.x, 5 | 6)
            || (combine.kind, combine.x, combine.w, combine.r0, combine.r1)
                != (K_ALU_RR, A_OR, 8, flag, sum)
        {
            return None;
        }
        let moves = |op: &FastOp, dst, cc| (op.kind, op.w, op.r0, op.x) == (K_CMOV_RR, 32, dst, cc);
        if (fold.kind, fold.x, fold.w, fold.r0, fold.r1) != (K_ALU_RR, A_ADD, 32, sum, word)
            || (advance.kind, advance.x, advance.w, advance.r0) != (K_ALU_RI, A_ADD, 32, 1)
            || !byte_test(check, flag)
            || !moves(reset_word, word, 6)
            || !moves(reset_count, 1, 6)
            || !moves(keep, sum, 5)
            || keep.r1 != prev
        {
            return None;
        }
        Some(Self {
            addr,
            cursor,
            sum,
            word,
            mask: mask.imm as u32,
            factor: factor(scale, sum, prev)?,
            step: advance.imm as u32,
            threshold: cmp.imm as u32,
            negative: sign.x == 9,
            equal: equal.x == 5,
            reset_word: reset_word.r1,
            reset_count: reset_count.r1,
            tail: ops.into(),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.tail)
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.cursor.trips(cpu, limit);
        let first = self.addr.at(cpu);
        let stride = self.addr.scale(self.cursor.step.reg) * self.cursor.step.delta;
        if n == 0 || !span(first, stride, 1, n) {
            return 0;
        }
        if n > 1 {
            let reg = |r: u8| cpu.gpr[r as usize] as u32;
            let (mut word, mut count, mut sum) = (reg(self.word), reg(1), reg(self.sum));
            let (reset_word, reset_count) = (reg(self.reset_word), reg(self.reset_count));
            for i in 0..n - 1 {
                let p = first + stride * u64::from(i);
                let byte = unsafe { mem::load_acq_aligned(p as usize, 8) } as u32;
                word |= (byte & self.mask).wrapping_shl(count);
                let emit =
                    (byte >= 128) == self.negative || (count == self.threshold) == self.equal;
                sum = if emit {
                    sum.wrapping_mul(self.factor).wrapping_add(word)
                } else {
                    sum
                };
                word = if emit { reset_word } else { word };
                count = if emit {
                    reset_count
                } else {
                    count.wrapping_add(self.step)
                };
            }
            cpu.rset(self.word, 32, u64::from(word));
            cpu.rset(1, 32, u64::from(count));
            cpu.rset(self.sum, 32, u64::from(sum));
            self.cursor.finish(cpu, n - 1);
        }
        for op in &self.tail {
            let fx = unsafe { exec(cpu, op) };
            debug_assert!(matches!(fx, Fx::Done));
        }
        self.cursor.finish(cpu, 1);
        n
    }
}
