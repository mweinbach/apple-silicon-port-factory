//! Strict packed arithmetic in a bounded register loop. Every lane goes
//! through every guest operation, in order, under the current FPCR.

mod series;

use super::*;
use crate::emu::jit::xmm::{xh, yh};

impl Tr<'_> {
    pub(super) fn batch_packed_fp(&mut self, end: usize, wide: bool, count: u32) -> bool {
        use fast::*;
        let ops = &self.ops[..end];
        if self.fast_nan || self.live[0] != 0 {
            return false;
        }
        if self.packed_series(end, wide, count) {
            return true;
        }
        if ops[0].kind != K_VFP_RR {
            return false;
        }
        let mode = ops[0].w & 3;
        let double = ops[0].x & 63 >= VF_ADDPD;
        let first = if double { VF_ADDPD } else { VF_ADDPS };
        let halves = if mode == VM_V256 { 2 } else { 1 };
        let mut modified = 0u16;
        let mut inputs = 0u16;
        for op in ops {
            // Only destructive ADD/SUB/MUL/DIV with the same precision and
            // lane layout. A NaN, once produced, must survive to the end in
            // that lane. A rewrite, min/max or shuffle would break the proof.
            if op.kind != K_VFP_RR
                || op.w & 3 != mode
                || mode > VM_V256
                || (op.x & 63).wrapping_sub(first) >= 4
                || op.r0 != ((op.imm >> 8) & 15) as u8
                || op.r1 >= 16
                || halves == 2 && (yh(op.r0).is_none() || yh(op.r1).is_none())
            {
                return false;
            }
            modified |= 1 << op.r0;
            inputs |= 1 << op.r1;
        }
        let lanes = modified.count_ones() * halves;
        if lanes > 8
            || mode != VM_LEG && modified & !self.zmm_clean != 0
            || mode == VM_V128 && modified & !self.ymm_clean != 0
        {
            return false;
        }

        let pinned = |reg: u8, half: u32| if half == 0 { xh(reg) } else { yh(reg).unwrap() };
        let work = |reg: u8, half: u32| {
            if modified & (1u16 << reg) == 0 {
                pinned(reg, half)
            } else {
                (modified & ((1u16 << reg) - 1)).count_ones() * halves + half
            }
        };
        let copies = if end <= 2 {
            4
        } else if end <= 4 {
            2
        } else {
            1
        };
        let mut fallback = vec![self.register_batch(wide, count, 4, copies)];
        let guard = |a: &mut Asm, v| {
            a.v_fcmeq(double, 7, v, v);
            a.v_uminv_s(7, 7);
            a.fmov_fg(false, T2, 7);
            a.cbz(false, T2)
        };

        // A loop carrying a NaN must not repeatedly speculate a full window.
        for reg in 0..16 {
            if (inputs | modified) & (1u16 << reg) != 0 {
                for half in 0..halves {
                    fallback.push(guard(&mut self.a, pinned(reg, half)));
                }
            }
        }
        let exact = if end == 1 && halves == 1 && !double && ops[0].r0 != ops[0].r1 {
            Some(packed_progression(
                &mut self.a,
                xh(ops[0].r0),
                xh(ops[0].r1),
                (ops[0].x & 63) - first,
            ))
        } else {
            None
        };
        for reg in 0..16 {
            if modified & (1u16 << reg) != 0 {
                for half in 0..halves {
                    self.a.v_mov(work(reg, half), pinned(reg, half));
                }
            }
        }
        self.a.mov_rr(false, T1, XA);
        let top = self.a.pos;
        for _ in 0..copies {
            for op in ops {
                for half in 0..halves {
                    let d = work(op.r0, half);
                    self.a
                        .v_farith(double, (op.x & 63) - first, d, d, work(op.r1, half));
                }
            }
        }
        self.a.addsub_ri(false, true, true, T1, T1, copies, false);
        let more = self.a.bcond(NE);
        self.a.patch(more, top);

        // Check v7 first if all eight scratch vectors are occupied. Preserve
        // its value in scratch GPRs while v7 holds the comparison masks.
        if lanes == 8 {
            self.a.v_umov_d(T3, 7, 0);
            self.a.v_umov_d(T4, 7, 1);
        }
        for v in (0..lanes).rev() {
            fallback.push(guard(&mut self.a, v));
        }
        if lanes == 8 {
            self.a.v_ins_d(7, 0, T3);
            self.a.v_ins_d(7, 1, T4);
        }
        if let Some(exact) = exact {
            self.a.bind(exact);
        }
        for reg in 0..16 {
            if modified & (1u16 << reg) != 0 {
                for half in 0..halves {
                    self.a.v_mov(pinned(reg, half), work(reg, half));
                }
            }
        }
        // At least one ordinary iteration remains. It publishes all width,
        // dirty and arithmetic flag state. Rejection leaves the original
        // inputs, count and budget intact for exact NaN handling.
        self.a.addsub_rr(true, true, false, XBUD, XBUD, T0, 0);
        self.a.addsub_rr(wide, true, false, count, count, XA, 0);
        for branch in fallback {
            self.a.bind(branch);
        }
        true
    }
}

/// Check all four lanes using the uniform-spacing argument in
/// fast::loops::recurrence::scalar. Only the first and last operations
/// use floating point. Integer encodings describe the intermediate grid.
/// Success jumps to the caller's commit with the result in v0. Failure
/// falls through to ordered execution from the unchanged pinned inputs.
/// Uses v0..v5 and T1. Both operands are outside that scratch set.
fn packed_progression(a: &mut Asm, dst: u32, rhs: u32, op: u8) -> usize {
    use crate::emu::fast::loops::recurrence::WINDOW;
    const _: () = assert!(WINDOW == 256);
    debug_assert!(dst >= 6 && rhs >= 6 && dst != rhs);
    a.addsub_ri(false, true, true, ZR, XA, WINDOW, false);
    let partial = a.bcond(NE);

    a.v_farith(false, op, 0, dst, rhs);
    a.neon_3same(true, 2, 16, 1, 0, dst); // step = next - start
    a.v_shl_i(32, 2, 1, WINDOW.trailing_zeros());
    a.neon_3same(false, 2, 16, 2, 2, dst); // end = start + WINDOW * step

    // The start, first output and proposed end must have the same
    // exponent and sign. Only then does the scaled step fit in i32.
    a.v_eor(3, dst, 0);
    a.v_eor(4, dst, 2);
    a.v_orr(3, 3, 4);
    a.v_shr_i(true, 32, 3, 3, 23);
    // Reject exponent 0, 1, 254 or 255 and binade edges. As in the
    // scalar proof this keeps the final probe clear of range boundaries.
    a.v_shl_i(32, 4, dst, 1);
    a.v_shr_i(true, 32, 4, 4, 25);
    a.v_cmeq0(2, 5, 4);
    a.v_orr(3, 3, 5);
    a.mov_imm(false, T1, 127);
    a.v_dup(2, 5, T1);
    a.v_eor(4, 4, 5);
    a.v_cmeq0(2, 4, 4);
    a.v_orr(3, 3, 4);
    for reg in [dst, 2] {
        a.v_shl_i(32, 4, reg, 9);
        a.v_cmeq0(2, 4, 4);
        a.v_orr(3, 3, 4);
    }
    let valid = |a: &mut Asm| {
        a.v_cmeq0(2, 3, 3);
        a.v_uminv_s(3, 3);
        a.fmov_fg(false, T1, 3);
    };
    valid(a);
    let edge = a.cbz(false, T1);

    // Check the last add/sub/mul/div in the live guest rounding mode.
    // A constant halfway tie with an odd stride cannot pass both ends
    // of this even-sized window. Check bits, including the sign.
    a.neon_3same(true, 2, 16, 0, 2, 1);
    a.v_farith(false, op, 0, 0, rhs);
    a.v_eor(3, 0, 2);
    valid(a);
    let exact = a.cbnz(false, T1);
    a.bind(edge);
    a.bind(partial);
    exact
}
