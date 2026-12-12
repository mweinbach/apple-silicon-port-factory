//! Sum the contributions of consecutive counter values. Only the low
//! byte varies through a full cycle. The upper bits take at most two
//! values. All arithmetic wraps at the original guest ALU width.

use super::*;
use crate::emu::fast::loops::recurrence::{Bits, INDEX_MASKS};

const _: () = assert!(WINDOW == 256);
const LOG: u32 = WINDOW.trailing_zeros();

impl Tr<'_> {
    pub(super) fn bit_window(&mut self, p: &Bits, c: u32) {
        use Transform::*;
        let x = p.wide;
        let arg = g(p.arg);
        match p.transform {
            Tzcnt | Blsi | Blsr | Blsmsk => {
                // Exactly one value is a multiple of WINDOW. Every other
                // low byte occurs once, in some cyclic order.
                self.a
                    .logic_ri(x, 0, T1, c, enc_logic_imm(!255, x).unwrap());
                if matches!(p.transform, Tzcnt) {
                    self.a.rbit(x, T0, T1);
                    self.a.clz(x, T0, T0);
                    self.a.add_imm(x, T0, T0, i64::from(WINDOW - 1 - LOG));
                } else {
                    self.a.addsub_rr(x, true, false, T0, ZR, T1, 0);
                    self.a.logic_rr(x, 0, T0, T0, T1, 0, 0);
                    // Each of the LOG low bit positions contributes WINDOW/2.
                    self.a.add_imm(x, T0, T0, i64::from(LOG * (WINDOW / 2)));
                    if matches!(p.transform, Blsr) {
                        self.a.lsl_i(x, T1, c, LOG);
                        self.a
                            .add_imm(x, T1, T1, -i64::from(WINDOW * (WINDOW - 1) / 2));
                        self.a.addsub_rr(x, true, false, T0, T1, T0, 0);
                    } else if matches!(p.transform, Blsmsk) {
                        self.a.lsl_i(x, T0, T0, 1);
                        self.a.add_imm(x, T0, T0, -i64::from(WINDOW));
                    }
                }
            }
            Shlx | Shrx | Sarx => {
                if matches!(p.transform, Shlx) {
                    self.a.addsub_rr(x, true, false, T0, ZR, arg, 0);
                } else {
                    // One period of right shifts sums to 2*x - popcount(x).
                    self.a.fmov_gf(x, 0, arg);
                    self.a.v_cnt_8b(0, 0);
                    self.a.v_addv_8b(0, 0);
                    self.a.fmov_fg(false, T0, 0);
                    self.a.lsl_i(x, T1, arg, 1);
                    self.a.addsub_rr(x, true, false, T0, T1, T0, 0);
                    if matches!(p.transform, Sarx) {
                        self.a.lsr_i(x, T1, arg, if x { 63 } else { 31 });
                        self.a.addsub_rr(x, false, false, T0, T0, T1, 1);
                    }
                }
                self.a.lsl_i(x, T0, T0, LOG - if x { 6 } else { 5 });
            }
            Bzhi => unreachable!(), // Variable-length prefix reduction.
            Pdep | Pext => self.sparse_sum(x, c, arg, matches!(p.transform, Pext)),
            MulXor => self.multiply_sum(x, c, arg),
            AndNot { .. } | Bextr | Rorx(_) => self.project_sum(p.transform, x, c, arg),
        }
        self.a
            .addsub_rr(x, p.subtract, false, g(p.dst), g(p.dst), T0, 0);
    }

    /// Sum the consecutive BZHI indices ending just above c. Only the
    /// low byte is observable, even for a 64-bit BZHI on a 32-bit count.
    /// T2 holds the number of steps already charged by reduction_span.
    pub(super) fn bzhi_span(&mut self, p: &Bits, c: u32) {
        let x = p.wide;
        let arg = g(p.arg);
        let a = &mut self.a;
        a.ubfx(T1, c, 0, 8); // low endpoint
        a.addsub_rr(true, false, false, T2, T2, T1, 0);
        a.ubfx(T3, T2, 0, 8); // high endpoint
        a.lsr_i(true, T2, T2, LOG); // index wraps, before narrowing to ALU width

        // W(v) weights each set bit by its position, without cross-bit
        // carries until after the selection. A full period sums to 255*v - W(v).
        let weight = |a: &mut Asm, dst, src| {
            a.logic_ri(x, 0, dst, src, enc_logic_imm(INDEX_MASKS[0], x).unwrap());
            for (k, &mask) in INDEX_MASKS
                .iter()
                .take(if x { 6 } else { 5 })
                .enumerate()
                .skip(1)
            {
                a.logic_ri(x, 0, T6, src, enc_logic_imm(mask, x).unwrap());
                a.addsub_rr(x, false, false, dst, dst, T6, k as u32);
            }
        };
        weight(a, T4, arg);
        a.lsl_i(x, T0, arg, LOG);
        a.addsub_rr(x, true, false, T0, T0, arg, 0);
        a.addsub_rr(x, true, false, T0, T0, T4, 0);
        // On a completed countdown the low endpoint is 1. If the high
        // endpoint covers the word, reuse the full period instead of
        // computing its position weights a second time. This also works
        // for a budget split at index zero, since prefix(0) = 0.
        a.addsub_ri(false, true, true, ZR, T3, if x { 64 } else { 32 }, false);
        a.ccmp(false, T1, 1, true, 2, HS);
        let partial = a.bcond(HI);
        a.madd(x, T0, T0, T2, T0);
        a.add_imm(x, T3, T3, -255);
        a.madd(x, T0, T3, arg, T0);
        a.logic_rr(x, 0, T1, T1, arg, 0, 0);
        a.addsub_rr(x, true, false, T0, T0, T1, 0);
        let done = a.b();
        a.bind(partial);
        a.mul(x, T0, T0, T2);

        // The prefix through r is r*V(r) - W(V(r)), V(r) = BZHI(arg, r).
        // V(lo) and V(hi) are nested masks. Their weight difference is
        // the weight of their XOR with the sign selected by index order.
        let outside = enc_logic_imm(if x { 0xc0 } else { 0xe0 }, false).unwrap();
        for (index, dst) in [(T1, T4), (T3, T5)] {
            a.logic_ri(false, 3, ZR, index, outside);
            a.movn(x, dst, 0, 0);
            a.shiftv(x, 8, dst, dst, index);
            a.csel(x, dst, dst, ZR, EQ);
            a.bics_rr(x, false, dst, arg, dst);
        }
        a.msub(x, T0, T4, T1, T0);
        a.madd(x, T0, T5, T3, T0);
        a.logic_rr(x, 2, T4, T4, T5, 0, 0);
        weight(a, T5, T4);
        a.addsub_rr(false, true, true, ZR, T1, T3, 0);
        a.cneg(x, T5, T5, HI);
        a.addsub_rr(x, true, false, T0, T0, T5, 0);
        a.bind(done);
        a.addsub_rr(x, p.subtract, false, g(p.dst), g(p.dst), T0, 0);
    }

    fn project_sum(&mut self, op: Transform, x: bool, c: u32, arg: u32) {
        use Transform::*;
        // For bit selections F and r = C mod 256, H = C-r,
        // sum(F) = (r+1)*F(H) + (255-r)*F(H-256) + 128*F(255).
        self.a
            .logic_ri(x, 0, T1, c, enc_logic_imm(!255, x).unwrap());
        self.a.add_imm(x, T2, T1, -i64::from(WINDOW));
        self.a.mov_imm(x, T3, 255);
        if matches!(op, Bextr) {
            let width = if x { 64 } else { 32 };
            self.a.ubfx(T4, arg, 0, 8);
            self.a.ubfx(T5, arg, 8, 8);
            self.a.mov_imm(x, T6, 1);
            self.a.shiftv(x, 8, T6, T6, T5);
            self.a.add_imm(x, T6, T6, -1);
            self.a.movn(x, XA, 0, 0);
            self.a.addsub_ri(false, true, true, ZR, T5, width, false);
            self.a.csel(x, T6, XA, T6, HS);
            self.a.addsub_ri(false, true, true, ZR, T4, width, false);
            self.a.csel(x, T6, ZR, T6, HS);
        }
        for v in [T1, T2, T3] {
            match op {
                Rorx(r) => self.a.ror_i(x, v, v, r),
                AndNot {
                    invert_count: false,
                } => self.a.bic_rr(x, v, v, arg),
                AndNot { invert_count: true } => self.a.logic_rr(x, 0, v, v, arg, 0, 0),
                Bextr => {
                    self.a.shiftv(x, 9, v, v, T4);
                    self.a.logic_rr(x, 0, v, v, T6, 0, 0);
                }
                _ => unreachable!(),
            }
        }
        self.a.ubfx(T4, c, 0, LOG);
        self.a.add_imm(x, T4, T4, 1);
        self.a.addsub_rr(x, true, false, T1, T1, T2, 0);
        self.a.lsl_i(x, T0, T2, LOG);
        self.a.addsub_rr(x, false, false, T0, T0, T3, LOG - 1);
        self.a.madd(x, T0, T1, T4, T0);
        if matches!(op, AndNot { invert_count: true }) {
            self.a.lsl_i(x, T1, arg, LOG);
            self.a.addsub_rr(x, true, false, T0, T1, T0, 0);
        }
    }

    fn sparse_sum(&mut self, x: bool, c: u32, arg: u32, extract: bool) {
        // Visit each set bit of the invariant mask *once per window*.
        // T3 names a sparse bit and T2 its corresponding dense bit.
        self.a.mov_imm(x, T0, 0);
        self.a.mov_rr(x, T1, arg);
        let zero = self.a.cbz(x, T1);
        self.a.mov_imm(x, T2, 1);
        self.a.add_imm(x, T4, c, -i64::from(WINDOW));
        self.a.ubfx(T5, c, 0, LOG);
        self.a.add_imm(x, T5, T5, 1);
        self.a.mov_imm(x, T6, u64::from(WINDOW));
        self.a.addsub_rr(x, true, false, T6, T6, T5, 0);
        let top = self.a.pos;
        self.a.addsub_rr(x, true, false, T3, ZR, T1, 0);
        self.a.logic_rr(x, 0, T3, T3, T1, 0, 0);
        let (src, dst) = if extract { (T3, T2) } else { (T2, T3) };
        self.a.logic_rr(x, 3, ZR, c, src, 0, 0);
        self.a.csel(x, XA, T5, ZR, NE);
        self.a.logic_rr(x, 3, ZR, T4, src, 0, 0);
        self.a.csel(x, XS, T6, ZR, NE);
        self.a.addsub_rr(x, false, false, XA, XA, XS, 0);
        self.a.mov_imm(x, XS, u64::from(WINDOW / 2));
        self.a.addsub_ri(x, true, true, ZR, src, WINDOW, false);
        self.a.csel(x, XA, XS, XA, LO);
        self.a.madd(x, T0, XA, dst, T0);
        self.a.bic_rr(x, T1, T1, T3);
        self.a.lsl_i(x, T2, T2, 1);
        let more = self.a.cbnz(x, T1);
        self.a.patch(more, top);
        self.a.bind(zero);
    }

    fn multiply_sum(&mut self, wide: bool, c: u32, arg: u32) {
        self.a.mov_imm(wide, T0, 0);
        self.a.mov_rr(wide, T1, c);
        if !wide {
            // The low 32 bits of a 64-bit counter can wrap. Widen
            // from W registers again after every decrement.
            self.a.mov_imm(false, T2, u64::from(WINDOW / 2));
            let top = self.a.pos;
            for _ in 0..2 {
                self.a.umull(T3, T1, arg);
                self.a.logic_rr(true, 2, T6, T3, T3, 1, 32);
                self.a.addsub_rr(false, false, false, T0, T0, T6, 0);
                self.a.add_imm(false, T1, T1, -1);
            }
            self.a.addsub_ri(false, true, true, T2, T2, 1, false);
            let more = self.a.bcond(NE);
            self.a.patch(more, top);
            return;
        }

        // Eight products per group. Keep the first four in two NEON
        // pairs and compute the other four on the integer pipelines.
        // Adjacent 128-bit products differ by exactly the multiplier.
        // The non-wrapping window guard makes both differences exact.
        self.a.v_zero(4);
        for lo in [0, 6] {
            self.a.mul(true, T3, T1, arg);
            self.a.umulh(T4, T1, arg);
            self.a.fmov_gf(true, lo, T3);
            self.a.fmov_gf(true, lo + 1, T4);
            self.a.addsub_rr(true, true, true, T3, T3, arg, 0);
            self.a.sbcs(true, false, T4, T4, ZR);
            self.a.v_ins_d(lo, 1, T3);
            self.a.v_ins_d(lo + 1, 1, T4);
            self.a.add_imm(true, T1, T1, -2);
        }
        self.a.lsl_i(true, T3, arg, 3);
        self.a.lsr_i(true, T4, arg, 61);
        self.a.v_dup(3, 2, T3);
        self.a.v_dup(3, 3, T4);
        self.a.mov_imm(false, T2, u64::from(WINDOW / 8));
        let top = self.a.pos;
        for lo in [0, 6] {
            let hi = lo + 1;
            self.a.v_eor(5, lo, hi);
            self.a.neon_3same(false, 3, 16, 4, 4, 5);
            // CMHI gives -1 where low subtraction borrows. Adding
            // that mask to the high lane propagates the borrow.
            self.a.neon_3same(true, 3, 6, 5, 2, lo);
            self.a.neon_3same(true, 3, 16, lo, lo, 2);
            self.a.neon_3same(true, 3, 16, hi, hi, 3);
            self.a.neon_3same(false, 3, 16, hi, hi, 5);
        }
        for pair in [0, 2] {
            let n = if pair == 0 {
                T1
            } else {
                self.a.add_imm(true, T6, T1, -pair);
                T6
            };
            self.a.mul(true, T3, n, arg);
            self.a.umulh(T4, n, arg);
            self.a.logic_rr(true, 2, T6, T3, T4, 0, 0);
            self.a.addsub_rr(true, false, false, T0, T0, T6, 0);
            self.a.addsub_rr(true, true, true, T3, T3, arg, 0);
            self.a.sbcs(true, false, T4, T4, ZR);
            self.a.logic_rr(true, 2, T6, T3, T4, 0, 0);
            self.a.addsub_rr(true, false, false, T0, T0, T6, 0);
        }
        self.a.add_imm(true, T1, T1, -8);
        self.a.addsub_ri(false, true, true, T2, T2, 1, false);
        let more = self.a.bcond(NE);
        self.a.patch(more, top);
        self.a.neon_3same(false, 3, 23, 4, 4, 4); // ADDP.2D
        self.a.fmov_fg(true, T3, 4);
        self.a.addsub_rr(true, false, false, T0, T0, T3, 0);
    }
}
