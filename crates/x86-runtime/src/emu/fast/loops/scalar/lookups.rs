//! Recognize repeated bit-stream and table operations in an already
//! encoded scalar prefix. Only replace the first token of each sequence.
//! Entering at any later instruction still uses its own decoded operands.

use super::*;

fn distinct<const N: usize>(regs: [u8; N]) -> bool {
    // encode() already validated every register in this prefix.
    regs.into_iter()
        .fold(0u16, |mask, reg| mask | (1 << reg))
        .count_ones() as usize
        == N
}

// A relative table ending in JMP can pass the computed sum directly to
// the link validator. Allow one ordinary qword spill before the jump.
// Keep all original rows so a failed guard still has an exact resume IP.
pub(super) fn relative_jump(ops: &[FastOp], rows: &mut [u16], jump: &FastOp) {
    let spill = rows.last().is_some_and(|&row| row as u8 == 105);
    let Some(i) = rows.len().checked_sub(3 + usize::from(spill)) else {
        return;
    };
    if rows[i] as u8 == (41 | VARIANT)
        && rows[i] >> 12 == 1
        && ops[i + 2].r0 == jump.r0
        // A cached predecessor may forward the index across this LEA.
        && ops[i + 1].index != ops[i].r0
    {
        // Source bit 1 marks the terminal form. Bit 0 now means spill.
        // Direct links alone may set bits 2 (live compare input)
        // and 3 (live source for the trailing store).
        rows[i] = (rows[i] & 0x0fff) | ((2 + u16::from(spill)) << 12);
    }
}

// Fuse only already encodable rows. The original token stream remains
// available to track completed writes, including on a declined lookup.
pub(super) fn fuse(ops: &[FastOp], rows: &mut [u16]) {
    // Two adjacent byte reads feed a variable-width 32-bit accumulator.
    for (row, window) in rows.iter_mut().zip(ops.windows(9)) {
        let [lo, amount, shift, merge, hi, next, shift_hi, advance, sum] = window else {
            unreachable!()
        };
        let (ptr, count, tmp, bits) = (lo.base, amount.r1, lo.r0, hi.r0);
        if (lo.kind, lo.w, lo.x, lo.index, lo.disp) == (K_MOVZX_RM, 32, 8, RNONE, 0)
            && ptr < RNONE
            && (amount.kind, amount.w, amount.r0) == (K_MOV_RR, 32, 1)
            && distinct([ptr, count, tmp, bits, 1])
            && (shift.kind, shift.w, shift.x, shift.r0) == (K_SHIFT_RCL, 32, S_SHL, tmp)
            && (merge.kind, merge.w, merge.x, merge.r0, merge.r1)
                == (K_ALU_RR, 32, A_ADD, tmp, bits)
            && (hi.kind, hi.w, hi.x, hi.base, hi.index, hi.disp)
                == (K_MOVZX_RM, 32, 8, ptr, RNONE, 1)
            && (next.kind, next.w, next.r0, next.base, next.index, next.disp)
                == (K_LEA, 32, 1, count, RNONE, 8)
            && (shift_hi.kind, shift_hi.w, shift_hi.x, shift_hi.r0)
                == (K_SHIFT_RCL, 32, S_SHL, bits)
            && (advance.kind, advance.w, advance.x, advance.r0, advance.imm)
                == (K_ALU_RI, 64, A_ADD, ptr, 2)
            && (sum.kind, sum.w, sum.x, sum.r0, sum.r1) == (K_ALU_RR, 32, A_ADD, bits, tmp)
        {
            *row = u16::from_le_bytes([70 | VARIANT, ptr | (count << 4)]);
        }
    }
    // Index fixed-width entries, shift the stream and read the tag.
    for (row, window) in rows.iter_mut().zip(ops.windows(8)) {
        let [copy, mask, read, shift, slot, subtract, tag, test] = window else {
            unreachable!()
        };
        let (bits, index, base, ptr, count) = (copy.r1, copy.r0, read.base, slot.r0, subtract.r0);
        if (copy.kind, copy.w) == (K_MOV_RR, 32)
            && base < RNONE
            && (mask.kind, mask.w, mask.x, mask.r0) == (K_ALU_RR, 32, A_AND, index)
            && (read.kind, read.w, read.r0, read.index, read.x, read.disp)
                == (K_MOVZX_RM, 32, 1, index, (2 << 6) | 8, 1)
            && (shift.kind, shift.w, shift.x, shift.r0) == (K_SHIFT_RCL, 32, S_SHR, bits)
            && (
                slot.kind,
                slot.w,
                slot.base,
                slot.index,
                slot.x >> 6,
                slot.disp,
            ) == (K_LEA, 64, base, index, 2, 0)
            && (subtract.kind, subtract.w, subtract.x, subtract.r1) == (K_ALU_RR, 32, A_SUB, 1)
            && (
                tag.kind, tag.w, tag.r0, tag.base, tag.index, tag.x, tag.disp,
            ) == (K_MOVZX_RM, 32, 1, base, index, (2 << 6) | 8, 0)
            && matches!(test.kind, K_CMPJ_RR | K_ALU_RR)
            && (test.w, test.x, test.r0, test.r1) == (8, A_TEST, 1, 1)
            && distinct([bits, index, mask.r1, base, ptr, count, 1])
        {
            *row = u16::from_le_bytes([66 | VARIANT, bits | (mask.r1 << 4)]);
        }
    }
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
    // A table supplies a base value and a byte count. Fuse the
    // surrounding extraction only when its mask and final add are
    // the exact consumers of both ordered reads.
    for (i, window) in ops.windows(13).enumerate() {
        // Reuse the nine-op proof above, including both CL writes.
        if rows[i + 3] as u8 != (90 | VARIANT) {
            continue;
        }
        let [read, width, add, pos, _, copy, _, mask, count, _, _, _, sum] = window else {
            unreachable!()
        };
        let (Some(first), Some(next)) = (Address::new(read), Address::new(width)) else {
            continue;
        };
        let (field, amount, cursor, dst) = (read.r0, width.r0, add.r0, mask.r0);
        if read.kind == K_MOVZX_RM
            && read.w == 32
            && read.x & 63 == 16
            && read.base < RNONE
            && read.index < RNONE
            && ![read.base, read.index].contains(&field)
            && (width.kind, width.w, width.x & 63) == (K_MOVZX_RM, 32, 8)
            && next.follows(&first, 3)
            && (add.kind, add.w, add.x, add.r1) == (K_ALU_RR, 32, A_ADD, amount)
            && pos.r1 == cursor
            && count.r1 == amount
            && (sum.kind, sum.w, sum.x, sum.r0, sum.r1) == (K_ALU_RR, 64, A_ADD, dst, field)
            && distinct([field, amount, cursor, 1, copy.r0, copy.r1, dst])
        {
            rows[i] = u16::from_le_bytes([106 | VARIANT, field | read.base << 4]);
        }
    }
    for (row, window) in rows.iter_mut().zip(ops.windows(3)) {
        let [base, load, add] = window else {
            unreachable!()
        };
        // Relative pointer table: LEA rB,[rip+disp]; MOVSXD rD,[rB+4*rI];
        // ADD rD,rB. The variant's source nibble is free. A later
        // pass can also recognize a terminal transfer of this sum.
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
    for (row, window) in rows.iter_mut().zip(ops.windows(3)) {
        let [shift, count, tag] = window else {
            unreachable!()
        };
        // Count trailing zeros in the shifted word and set a tag in
        // the result. The final OR supersedes every intermediate flag.
        if (shift.kind, shift.w, shift.x) == (K_SHIFT_RI, 64, S_SHR)
            && (count.kind, count.w, count.r1) == (K_TZCNT_RR, 32, shift.r0)
            && (tag.kind, tag.w, tag.r0, tag.x) == (K_ALU_RI, 32, count.r0, A_OR)
        {
            *row = u16::from_le_bytes([67 | VARIANT, count.r0 | (shift.r0 << 4)]);
        }
    }
    // Convert a bit count to bytes, retreat and publish a memory cursor,
    // reload the bit reservoir and realign it by the remaining low bits.
    for (i, row) in rows.iter_mut().enumerate() {
        let [copy, shr, rest @ ..] = &ops[i..] else {
            break;
        };
        let (stash, tail) = match rest {
            [save, rest @ ..] if save.kind == K_MOV_RR => (Some(save), rest),
            _ => (None, rest),
        };
        let [old, sub, save, load, set, mask, shift, ..] = tail else {
            continue;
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
            let selector = if let Some(mov) = stash {
                // Preserve the old value of the register used for the
                // new cursor. Only reorder across independent registers.
                if mov.w != 64 || mov.r1 != ptr || [bytes, ptr, old.base, 1].contains(&mov.r0) {
                    continue;
                }
                68
            } else {
                MEMORY
            };
            *row = u16::from_le_bytes([selector | VARIANT, bytes | (old.base << 4)]);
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
