//! Strict packed arithmetic in a bounded register loop. Keep each guest
//! rounding under the active FPCR, including the ordered fallback.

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
        let exact = if !double && inputs & modified == 0 {
            independent_progressions(&mut self.a, ops, modified, halves, pinned)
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
        for reg in 0..16 {
            if modified & (1u16 << reg) != 0 {
                for half in 0..halves {
                    self.a.v_mov(pinned(reg, half), work(reg, half));
                }
            }
        }
        if let Some(exact) = exact {
            self.a.bind(exact);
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

/// Destructive operations on independent destinations with fixed inputs.
/// A source written anywhere in the loop is ineligible. Repeated operations
/// on a destination must all have the same operator and source. Prove every
/// half before writing any pinned register, even when all eight are live.
fn independent_progressions(
    a: &mut Asm,
    ops: &[FastOp],
    modified: u16,
    halves: u32,
    pinned: impl Fn(u8, u32) -> u32,
) -> Option<usize> {
    use crate::emu::fast::loops::recurrence::WINDOW;
    const _: () = assert!(WINDOW == 256);
    let mut chains = Vec::new();
    for reg in 0..16 {
        if modified & (1 << reg) == 0 {
            continue;
        }
        let mut writes = ops.iter().filter(|op| op.r0 == reg);
        let first = writes.next()?;
        let mut n = 1u32;
        for op in writes {
            if op.r1 != first.r1 || op.x != first.x {
                return None;
            }
            n += 1;
        }
        if !n.is_power_of_two() {
            return None;
        }
        for half in 0..halves {
            chains.push((
                pinned(reg, half),
                pinned(first.r1, half),
                (first.x & 63) - fast::VF_ADDPS,
                (n * WINDOW).trailing_zeros(),
            ));
        }
    }

    a.addsub_ri(false, true, true, ZR, XA, WINDOW, false);
    let mut replay = vec![a.bcond(NE)];
    let last = chains.len() - 1;
    for (i, &(dst, rhs, op, shift)) in chains.iter().enumerate() {
        check_progression(a, dst, rhs, op, shift, &mut replay);
        // v0 is the checked result. Preserve two more halves in v6/v7.
        if i < last && i < 2 {
            a.v_mov(6 + i as u32, 0);
        }
    }
    a.v_mov(chains[last].0, 0);
    for (i, &(dst, rhs, op, shift)) in chains[..last].iter().enumerate() {
        if i < 2 {
            a.v_mov(dst, 6 + i as u32);
        } else {
            // Re-form the approved endpoint without temporary spills.
            // No destination is read by any other chain.
            a.v_farith(false, op, 0, dst, rhs);
            a.neon_3same(true, 2, 16, 1, 0, dst);
            a.v_shl_i(32, 2, 1, shift);
            a.neon_3same(false, 2, 16, dst, 2, dst);
        }
    }
    let commit = a.b();
    for exit in replay {
        a.bind(exit);
    }
    Some(commit)
}

/// Check all four lanes using the uniform-spacing argument in
/// fast::loops::recurrence::scalar. A failure in any lane returns to
/// ordered execution from the unchanged pinned inputs. Uses v0..v5 and T1.
fn check_progression(a: &mut Asm, dst: u32, rhs: u32, op: u8, shift: u32, replay: &mut Vec<usize>) {
    debug_assert!(dst >= 8 && rhs >= 6 && dst != rhs);
    a.v_farith(false, op, 0, dst, rhs);
    a.neon_3same(true, 2, 16, 1, 0, dst); // step = next - start
    a.v_shl_i(32, 2, 1, shift);
    if shift > 8 {
        // More than 256 steps could wrap an i32 and land in the same
        // binade. Require exact sign extension of the scaled displacement.
        a.v_shr_i(false, 32, 5, 2, shift);
        a.v_eor(5, 5, 1);
    }
    a.neon_3same(false, 2, 16, 2, 2, dst); // end = start + step * 2^shift

    // The start, first output and proposed end must have the same
    // exponent and sign. At most 256 same-binade steps fit in i32
    // even for the maximum difference of two 23-bit significand fields.
    a.v_eor(3, dst, 0);
    a.v_eor(4, dst, 2);
    a.v_orr(3, 3, 4);
    a.v_shr_i(true, 32, 3, 3, 23);
    if shift > 8 {
        a.v_orr(3, 3, 5);
    }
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
    replay.push(a.cbz(false, T1));

    // Check the last add/sub/mul/div in the live guest rounding mode.
    // A constant halfway tie with an odd stride cannot pass both ends
    // of this even-sized window. Check bits, including the sign.
    a.neon_3same(true, 2, 16, 0, 2, 1);
    a.v_farith(false, op, 0, 0, rhs);
    a.v_eor(3, 0, 2);
    valid(a);
    replay.push(a.cbz(false, T1));
}
