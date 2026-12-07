//! Preselect a small interpreter handler for each straight-line integer op.
//! The decoder and the handler stream are immutable for a burst. An opcode
//! selects one of 128 fixed rows in the signed image. Guest data cannot
//! choose a target or introduce executable bytes.

use super::*;
use crate::emu::block_cache::zeroed_slice;

mod chain;
mod dispatch;
mod pending;
pub(in crate::emu) use chain::{prepare_edges, run_chain};
use pending::Pending;

// Bits 0..4 give the count. Bit 5 distinguishes a scalar prefix from the
// older register-only handler. Bit 6 means the following instruction
// unconditionally overwrites all arithmetic flags without observing them.
pub(in crate::emu) const FIRST: u8 = BLK_MAX_INSNS as u8;
pub(in crate::emu) const KILLED: u8 = FIRST * 2;
pub(in crate::emu) const LAST: u8 = FIRST | KILLED | (FIRST - 1);
const _: () = assert!(BLK_MAX_INSNS == 32 && LAST < VECTOR_TAG);

const MEMORY: u8 = 40;
const LOAD: u8 = MEMORY + 2;

// Bit 7 of a token selects a variant inside its row. It never contributes
// to the indirect branch address. Conditional writes are tracked by the
// dispatcher itself, so a guard also returns their exact completed subset.
const VARIANT: u8 = 128;
// RSP's mask bit selects ordered width replay. It covers narrow writes
// and explicit frame adjustments. Implicit stack updates leave it alone.
const MIXED_WIDTHS: u16 = 1 << 4;

fn writes_register(op: &FastOp) -> bool {
    match op.kind {
        K_NOP | K_PUSH_R | K_MOV_MR | K_MOV_MI | K_ALU_MI | K_ALU_MR | K_MUL1_R => false,
        K_SHIFT_RCL | K_CMOV_RR if op.w == 64 => false,
        K_BSR_RR | K_BSF_RR | K_TZCNT_RR | K_LZCNT_RR => false,
        K_HI8 => op.r0 != 0x40,
        K_CMPJ_RR | K_CMPJ_RI | K_CMPJ_RM | K_BT_RR | K_BT_RI => false,
        K_ALU_RR | K_ALU_RI | K_ALU_RM => !matches!(op.x & 63, A_CMP | A_TEST),
        _ => true,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Comparison {
    None,
    Sub32,
    General,
}

/// CMOV and SETcc can use saved operands only while the last producer is
/// known. Nothing after a variable shift can depend on this proof because
/// a zero shift preserves whichever flags were previously live.
fn comparison(op: &FastOp, previous: Comparison) -> Comparison {
    match op.kind {
        K_ALU_RR | K_ALU_RI | K_ALU_RM | K_ALU_MI | K_ALU_MR
            if matches!(op.x & 63, A_CMP | A_SUB | A_TEST) && matches!(op.w, 8 | 16 | 32 | 64) =>
        {
            if op.w == 32 && op.x & 63 != A_TEST {
                Comparison::Sub32
            } else {
                Comparison::General
            }
        }
        K_ALU_RR | K_ALU_RI | K_ALU_RM | K_ALU_MI | K_ALU_MR | K_SHIFT_RI | K_SHIFT_RCL
        | K_MUL1_R | K_NEG_R | K_BSR_RR | K_BSF_RR | K_TZCNT_RR | K_LZCNT_RR | K_IMUL_RR
        | K_IMUL_RRI | K_BT_RR | K_BT_RI => Comparison::None,
        _ => previous,
    }
}

fn encode(op: &FastOp, compare: Comparison) -> Option<(u16, u16)> {
    let sub = op.x & 63;
    let wide = u8::from(op.w == 64);
    let mut dst = op.r0;
    let mut src = op.r1;
    let writes = writes_register(op);
    let id = match op.kind {
        K_NOP => 39,
        // The index is masked by the operand width. BT is read-only
        // and can use SP as either input. The memory forms stay out.
        K_BT_RR if matches!(op.w, 16 | 32 | 64) => 91 | VARIANT,
        K_BT_RI if matches!(op.w, 16 | 32 | 64) => {
            src = 0;
            93 | VARIANT
        }
        K_SETCC_R
            if compare != Comparison::None
                && matches!(op.x, 1..=10 | 13..=16)
                && op.w == 8
                && writable(dst) =>
        {
            src = sub - 1;
            33 | VARIANT
        }
        // DIV writes the implicit pair directly, preserving the previous
        // width metadata and arithmetic flags exactly as FastOp does.
        K_MUL1_R if op.x == 2 && matches!(op.w, 32 | 64) => {
            src = wide;
            63 | VARIANT
        }
        K_PUSH_R if op.w == 64 => 27 | VARIANT,
        K_POP_R if op.w == 64 && writable(dst) => 94 | VARIANT,
        K_ALU_RI if dst == 4 && op.w == 64 && matches!(sub, A_ADD | A_SUB) => 22 + sub,
        K_MOV_MR => {
            dst = op.r1;
            46 + size(op.w)?
        }
        K_HI8 if op.r0 == 0x40 && (0x80..=0x83).contains(&op.r1) && op.w == 8 && sub == 0 => {
            dst = op.r1 & 15;
            46 | VARIANT
        }
        K_ALU_RR | K_ALU_RI | K_ALU_RM | K_CMPJ_RR | K_CMPJ_RI | K_CMPJ_RM
            if matches!(sub, A_CMP | A_TEST) =>
        {
            let width = size(op.w)?;
            match op.kind {
                K_ALU_RR | K_CMPJ_RR => 64,
                K_ALU_RI | K_CMPJ_RI => 65,
                _ => 66 + width,
            }
        }
        K_MOV_MI => 70 + size(op.w)?,
        K_ALU_MI if matches!(sub, A_ADD | A_SUB | A_OR | A_AND) => {
            // Memory-immediate operations have no register destination.
            // Share each ordered read/write row with a logical operation.
            dst = u8::from(matches!(sub, A_OR | A_AND));
            74 + u8::from(matches!(sub, A_SUB | A_AND)) * 4 + size(op.w)?
        }
        K_ALU_MI if matches!(sub, A_CMP | A_TEST) => 82 + size(op.w)?,
        K_ALU_MR if matches!(sub, A_CMP | A_TEST | A_ADD) => {
            dst = op.r1;
            (if sub == A_ADD { 124 } else { 86 }) + size(op.w)?
        }
        _ if writable(dst) && matches!(op.w, 8 | 16) => {
            let row = match op.kind {
                K_ALU_RR if sub < A_CMP => sub,
                K_MOV_RR => 5,
                K_NEG_R => 6,
                K_NOT_R => 7,
                K_ALU_RI if sub < A_CMP => 16 + sub,
                K_MOV_RI => 21,
                _ => return None,
            };
            row | VARIANT
        }
        _ if !writable(dst) || !matches!(op.w, 32 | 64) => return None,
        K_ALU_RR if sub < A_CMP => 8 * wide + sub,
        K_MOV_RR => 8 * wide + 5,
        K_ALU_RI if compare != Comparison::None && matches!(sub, A_ADC | A_SBB) && op.imm == 0 => {
            // The source nibble describes width and add vs subtract. The
            // handler snapshots the original carry as the second operand.
            src = wide | (u8::from(sub == A_SBB) << 1);
            61 | VARIANT
        }
        K_IMUL_RR => 14 | VARIANT,
        K_IMUL_RRI => 15 | VARIANT,
        K_NEG_R => 8 * wide + 6,
        K_NOT_R => 8 * wide + 7,
        K_ALU_RI if sub < A_CMP => 16 + 6 * wide + sub,
        K_MOV_RI => 16 + 6 * wide + 5,
        K_SHIFT_RI if sub <= S_SAR && (1..u64::from(op.w)).contains(&op.imm) => 28 + 3 * wide + sub,
        K_SHIFT_RCL if sub <= S_SAR => (34 + sub) | (wide << 7),
        K_HI8 if matches!(sub, 1 | 2) && (0x80..=0x83).contains(&op.r1) => {
            src = op.r1 & 15;
            (if sub == 1 { 37 } else { 60 + 2 * wide }) | VARIANT
        }
        K_MOVZX_RR if matches!(sub, 8 | 16) => 37 + size(sub)?,
        K_BSR_RR | K_BSF_RR | K_TZCNT_RR | K_LZCNT_RR if op.r1 < 16 => {
            // The handler reads the source register from FastOp. The
            // selector nibble carries width, reverse, scan and high index.
            src = wide
                | match op.kind {
                    K_TZCNT_RR => 2,
                    K_BSF_RR => 2 | 4,
                    K_BSR_RR => 4 | 8,
                    _ => 0,
                };
            38 | VARIANT
        }
        K_LEA if wide != 0 && op.base == RNONE && op.index == RNONE => {
            // The decoder has already resolved an IP-relative displacement.
            41 | VARIANT
        }
        K_LEA => MEMORY + wide,
        K_MOVZX_RM if matches!(sub, 8 | 16) => LOAD + size(sub)?,
        // A resolved IP-relative MOV has no base or index. Keep the
        // address in FastOp and use the source nibble for the load width.
        K_MOV_RM if op.base == RNONE && op.index == RNONE => 92 | VARIANT,
        K_MOV_RM => LOAD + 2 + wide,
        K_ALU_RM if sub < A_CMP => 50 + 5 * wide + sub,
        K_MOVSX_RR if matches!(sub, 8 | 16) => 60 + 2 * wide + size(sub)?,
        K_MOVSX_RM if matches!(sub, 8 | 16) => 90 + 2 * wide + size(sub)?,
        K_MOVSX_RR if sub == 32 && wide != 0 => 94,
        K_MOVSX_RM if sub == 32 && wide != 0 => 95,
        // A 32-bit conditional move always zero-extends the result and
        // updates last_bits, including when the condition is false.
        K_CMOV_RR if compare != Comparison::None => {
            let cc = match sub {
                1..=10 => sub - 1,
                13..=16 => sub - 3,
                _ => return None,
            };
            (96 + u8::from(compare == Comparison::General) * 14 + cc) | (wide << 7)
        }
        _ => return None,
    };
    if matches!(id & !VARIANT, MEMORY..=59 | 66..=93 | 95 | 124..=127)
        && !matches!(op.kind, K_BT_RR | K_BT_RI)
    {
        if op.index > RNONE {
            return None;
        }
        src = if id == (41 | VARIANT) {
            0
        } else if id == (92 | VARIANT) {
            wide
        } else {
            op.base
        };
    }
    if dst >= 16 || src >= 16 {
        return None;
    }
    let token = u16::from_le_bytes([id, dst | (src << 4)]);
    let mask = if !writes {
        0
    } else if op.w < 32 {
        MIXED_WIDTHS
    } else {
        1 << dst
    };
    Some((token, mask))
}

fn size(w: u8) -> Option<u8> {
    match w {
        8 => Some(0),
        16 => Some(1),
        32 => Some(2),
        64 => Some(3),
        _ => None,
    }
}

// Fuse only already encodable rows. The original token stream remains
// available to track completed writes, including on a declined lookup.
fn fuse_lookups(ops: &[FastOp], rows: &mut [u16]) {
    // Extract a variable-width field with a negated bit position. CL is
    // overwritten by the width. Both shifted registers remain observable.
    for (row, window) in rows.iter_mut().zip(ops.windows(9)) {
        let [pos, neg, bits, right, ones, width, left, invert, keep] = window else {
            unreachable!()
        };
        let (temp, mask) = (bits.r0, ones.r0);
        if (pos.kind, pos.w, pos.r0) == (K_MOV_RR, 32, 1)
            && (neg.kind, neg.w, neg.r0) == (K_NEG_R, 8, 1)
            && (bits.kind, bits.w) == (K_MOV_RR, 64)
            && bits.r1 != 1
            && temp != 1
            && mask != 1
            && temp != mask
            && (right.kind, right.w, right.r0, right.x) == (K_SHIFT_RCL, 64, temp, S_SHR)
            && (ones.kind, ones.w, ones.imm) == (K_MOV_RI, 64, u64::MAX)
            && (width.kind, width.w, width.r0) == (K_MOV_RR, 32, 1)
            && ![1, temp, mask].contains(&width.r1)
            && (left.kind, left.w, left.r0, left.x) == (K_SHIFT_RCL, 64, mask, S_SHL)
            && (invert.kind, invert.w, invert.r0) == (K_NOT_R, 64, mask)
            && (keep.kind, keep.w, keep.r0, keep.r1, keep.x) == (K_ALU_RR, 64, mask, temp, A_AND)
        {
            *row = u16::from_le_bytes([90 | VARIANT, pos.r1 | (bits.r1 << 4)]);
        }
    }
    for (row, window) in rows.iter_mut().zip(ops.windows(3)) {
        let [base, load, add] = window else {
            unreachable!()
        };
        // Relative pointer table: LEA rB,[rip+disp]; MOVSXD rD,[rB+4*rI];
        // ADD rD,rB. LEA's variant has a spare source nibble. Do not
        // speculate a destination or consume the subsequent transfer.
        if *row as u8 == (41 | VARIANT)
            && (load.kind, load.w, load.x, load.base, load.disp)
                == (K_MOVSX_RM, 64, (2 << 6) | 32, base.r0, 0)
            && load.index < 16
            && load.r0 != base.r0
            && (add.kind, add.w, add.x, add.r0, add.r1) == (K_ALU_RR, 64, A_ADD, load.r0, base.r0)
        {
            *row |= 1 << 12;
        }
    }
    // Convert a bit count to bytes, retreat and publish a memory cursor,
    // reload the bit reservoir and realign it by the remaining low bits.
    for (row, window) in rows.iter_mut().zip(ops.windows(9)) {
        let [copy, shr, old, sub, save, load, set, mask, shift] = window else {
            unreachable!()
        };
        let (bytes, ptr, out) = (copy.r0, old.r0, load.r0);
        if (copy.kind, copy.w, copy.r1) == (K_MOV_RR, 32, 1)
            && (shr.kind, shr.w, shr.r0, shr.x, shr.imm) == (K_SHIFT_RI, 32, bytes, S_SHR, 3)
            && (old.kind, old.w, old.index) == (K_MOV_RM, 64, RNONE)
            && old.base < RNONE
            && ![bytes, ptr].contains(&old.base)
            && bytes != ptr
            && ![bytes, ptr, out].contains(&1)
            && (sub.kind, sub.w, sub.r0, sub.r1, sub.x) == (K_ALU_RR, 64, ptr, bytes, A_SUB)
            && (save.kind, save.w, save.r1, save.base, save.index, save.disp)
                == (K_MOV_MR, 64, ptr, old.base, RNONE, old.disp)
            && (load.kind, load.w, load.base, load.index, load.disp)
                == (K_MOV_RM, 64, ptr, RNONE, 0)
            && (set.kind, set.w, set.r0, set.x, set.imm) == (K_ALU_RI, 64, out, A_OR, 1)
            && (mask.kind, mask.w, mask.r0, mask.x, mask.imm) == (K_ALU_RI, 8, 1, A_AND, 7)
            && (shift.kind, shift.w, shift.r0, shift.x) == (K_SHIFT_RCL, 64, out, S_SHL)
        {
            *row = u16::from_le_bytes([MEMORY | VARIANT, bytes | (old.base << 4)]);
        }
    }
    // Index a table with the high bits of a stream. Publish the low word
    // and use the upper half of the same read to advance the stream. The
    // load may overlap the output, but neither address can use the new CL.
    for (row, window) in rows.iter_mut().zip(ops.windows(7)) {
        let [copy, right, load, store, count, high, left] = window else {
            unreachable!()
        };
        let bits = copy.r1;
        let word = load.r0;
        if (copy.kind, copy.w, copy.r0) == (K_MOV_RR, 64, 1)
            && bits != 1
            && (right.kind, right.w, right.r0, right.x) == (K_SHIFT_RI, 64, 1, S_SHR)
            && (load.kind, load.w, load.x, load.index, load.disp) == (K_MOV_RM, 32, 2 << 6, 1, 0)
            && load.base < RNONE
            && load.base != 1
            && word != 1
            && word != bits
            && (store.kind, store.w, store.r1, store.index, store.disp)
                == (K_MOV_MR, 16, word, RNONE, 0)
            && store.base != 1
            && store.base != word
            && (count.kind, count.w, count.r0, count.r1) == (K_MOV_RR, 32, 1, word)
            && (high.kind, high.w, high.r0, high.x, high.imm) == (K_SHIFT_RI, 32, 1, S_SHR, 16)
            && (left.kind, left.w, left.r0, left.x) == (K_SHIFT_RCL, 64, bits, S_SHL)
        {
            *row = u16::from_le_bytes([30 | VARIANT, bits | (load.base << 4)]);
        }
    }
    // The upper bits of a stream word index a table. The low byte of the
    // returned word supplies CL for the shift, and the high byte is often
    // stored by the following instruction.
    for (row, window) in rows.iter_mut().zip(ops.windows(4)) {
        let [copy, right, load, left] = window else {
            unreachable!()
        };
        if (copy.kind, copy.w, copy.r0) == (K_MOV_RR, 64, 1)
            && copy.r1 != 1
            && (right.kind, right.w, right.r0, right.x) == (K_SHIFT_RI, 64, 1, S_SHR)
            && (load.kind, load.r0, load.x, load.index) == (K_MOVZX_RM, 1, (1 << 6) | 16, 1)
            && load.base != 1
            && (left.kind, left.w, left.r0, left.x) == (K_SHIFT_RCL, 64, copy.r1, S_SHL)
        {
            *row = u16::from_le_bytes([39 | VARIANT, copy.r1 | (load.base << 4)]);
        }
    }
}

fn kills_flags(op: &FastOp) -> bool {
    matches!(op.kind, K_CMPJ_RR | K_CMPJ_RI | K_NEG_R)
        || op.kind == K_SHIFT_RI && op.imm != 0
        || matches!(op.kind, K_ALU_RR | K_ALU_RI) && op.x & 63 <= A_TEST
}

pub(in crate::emu) fn prepare(
    arena: &[FastOp],
    tokens: &mut Box<[u16]>,
    off: usize,
    len: usize,
) -> Option<(u8, u16)> {
    if len < 2 || !mem::tso() {
        return None;
    }
    let block = &arena[off..off + len];
    let mut mask = 0;
    let mut n = 0;
    let mut compare = Comparison::None;
    let mut rows = [0; BLK_MAX_INSNS];
    let mut stack_start = 0;
    for pair in block.windows(2) {
        if pair[1].kind == K_GENERIC {
            break;
        }
        let Some((token, writes)) = encode(&pair[0], compare) else {
            break;
        };
        rows[n] = token;
        if matches!(pair[0].kind, K_PUSH_R | K_POP_R) {
            // Stack rows have no second register. The first row names up to
            // fifteen further identical operations. Preserve every row for
            // exact restart if only the beginning of the span is accessible.
            rows[n] &= !0xf000;
            if n != 0 && n - stack_start < 16 && block[n - 1].kind == pair[0].kind {
                rows[stack_start] += 1 << 12;
            } else {
                stack_start = n;
            }
        }
        compare = comparison(&pair[0], compare);
        mask |= writes;
        n += 1;
    }
    // Even a short prefix can link to a stamped branch target. For
    // partial blocks, amortize dispatch over at least four operations.
    let complete = n + 1 == len
        && matches!(
            block[n].kind,
            K_JCC | K_JMP | K_JMP_R | K_CALL | K_CALL_R | K_RET
        );
    if n == 0 || (n < 4 && !complete) {
        return None;
    }
    fuse_lookups(&block[..n], &mut rows[..n]);
    if tokens.is_empty() {
        // SAFETY: every bit pattern of u16 is valid. Shared with the
        // register-only interpreter, never allocated for compiled blocks.
        *tokens = unsafe { zeroed_slice(arena.len()) };
    }
    tokens[off..off + n].copy_from_slice(&rows[..n]);
    tokens[off + n] = if complete {
        dispatch::links::tail(&block[..n], &block[n])
    } else {
        0
    };
    let dead = kills_flags(&block[n]);
    Some((FIRST | n as u8 | if dead { KILLED } else { 0 }, mask))
}

#[inline]
pub(in crate::emu) fn count(tag: u8) -> usize {
    usize::from(tag & (FIRST - 1))
}

#[inline(never)]
fn flags(cpu: &mut Cpu, op: &FastOp, lhs: u64, rhs: u64) {
    match op.kind {
        K_SHIFT_RI | K_SHIFT_RCL => {
            cpu.shift(op.x & 63, lhs, rhs as u32, op.w);
        }
        K_NEG_R => {
            cpu.update_flags_sub(0, lhs, op.w as u32);
        }
        // With a zero immediate, ADC and SBB are exactly ADD and SUB of
        // the saved input carry (including at signed and unsigned wrap).
        K_ALU_RI if op.x & 63 == A_ADC => {
            cpu.update_flags_add(lhs, rhs, op.w as u32);
        }
        K_ALU_RI if op.x & 63 == A_SBB => {
            cpu.update_flags_sub(lhs, rhs, op.w as u32);
        }
        _ => {
            cpu.alu(op.x & 63, lhs, rhs, op.w as u32);
        }
    }
}

/// # Safety
/// The caller must have validated the arena, matching token span and
/// following instruction in this epoch, with sufficient step budget.
#[inline(always)]
unsafe fn finish(
    cpu: &mut Cpu,
    ops: *const FastOp,
    tag: u8,
    mut writes: u16,
    pending: &mut Pending,
    (left, conditional): (usize, u16),
) -> usize {
    let n = count(tag);
    let done = n - left;
    if cpu.jx.lb_on != 0 {
        if done < n || writes & MIXED_WIDTHS != 0 {
            // Replay metadata only, never guest operations. A narrow
            // write clears any earlier conditional write in the dispatcher.
            writes = 0;
            for op in unsafe { core::slice::from_raw_parts(ops, done) } {
                if writes_register(op) {
                    cpu.last_bits[op.r0 as usize] = W_LAST[(op.w >> 4) as usize];
                }
            }
        }
        writes |= conditional;
        while writes != 0 {
            cpu.last_bits[writes.trailing_zeros() as usize] = 64;
            writes &= writes - 1;
        }
    }
    if done == n && tag & KILLED != 0 {
        pending.clear();
    }
    done
}

#[cfg(test)]
pub(in crate::emu) unsafe fn run(
    cpu: &mut Cpu,
    ops: *const FastOp,
    tokens: *const u16,
    tag: u8,
    writes: u16,
) -> usize {
    let mut pending = Pending::default();
    let progress = unsafe {
        dispatch::run(
            &mut cpu.gpr,
            ops,
            tokens,
            count(tag),
            &mut pending,
            core::ptr::null(),
            &mut dispatch::links::Cursor::default(),
        )
    };
    let done = unsafe { finish(cpu, ops, tag, writes, &mut pending, progress) };
    unsafe { pending.commit(cpu) };
    done
}
