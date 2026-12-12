//! Register-only counterpart of the fixed-point proof in
//! fast::loops::recurrence::scale. Recover the scale from the live
//! operand every window. No change to guest state until all tests pass.

use super::*;
use crate::emu::fast::loops::recurrence::scale::{reciprocal_bits, MIN_SHIFT};

impl Tr<'_> {
    pub(super) fn scale_window(&mut self, s: Scalar, divide: bool) -> usize {
        let (frac, exponent) = if s.double { (52u32, 11) } else { (23, 8) };
        let unit = 1u64 << frac;
        let one = ((1 << (exponent - 1)) - 1) * unit;
        let fraction = enc_logic_imm(unit - 1, true).unwrap();
        let a = &mut self.a;
        a.ldr(32, T0, XCPU, OFF_MXCSR);
        a.logic_ri(false, 3, ZR, T0, enc_logic_imm(3 << 13, false).unwrap());
        let directed = a.bcond(NE);
        a.fmov_fg(s.double, T0, xh(s.dst));
        a.ubfx(T1, T0, frac, exponent);
        a.add_imm(false, T1, T1, -1);
        a.addsub_ri(false, true, true, ZR, T1, (1 << exponent) - 2, false);
        let exceptional = a.bcond(HS);

        // T0 = k, T2 = below one. The ULP at the predecessor of one
        // is half the ULP at one itself. The signed range check also
        // excludes unrelated encodings with a large power-of-two gap.
        a.fmov_fg(s.double, T0, xh(s.rhs));
        a.mov_imm(true, T1, one);
        a.addsub_rr(true, true, true, T0, T0, T1, 0);
        let unity = a.cbz(true, T0);
        a.cset(T2, LO);
        a.addsub_rr(true, true, false, T1, ZR, T0, 0);
        a.csel(true, T0, T0, T1, HS);
        a.add_imm(true, T1, T0, -1);
        a.logic_rr(true, 3, ZR, T0, T1, 0, 0);
        let composite = a.bcond(NE);
        a.clz(true, T0, T0);
        a.add_imm(true, T0, T0, i64::from(frac) - 63);
        a.addsub_rr(true, false, false, T0, T0, T2, 0);
        a.addsub_ri(true, true, true, ZR, T0, MIN_SHIFT, false);
        let far = a.bcond(LT);
        a.mov_imm(true, T4, 1);
        a.shiftv(true, 8, T4, T4, T0);
        // T3 = bias. For division replace k with ceil(2^64 / den)
        // only if the high product is exact for the whole range.
        let inexact = if divide {
            a.add_imm(true, T4, T4, 1);
            a.addsub_rr(true, true, false, T4, T4, T2, 1);
            a.mov_imm(true, T0, u64::MAX);
            a.udiv(true, T0, T0, T4);
            a.add_imm(true, T0, T0, 1);
            a.mul(true, T5, T4, T0);
            a.lsr_i(true, T5, T5, reciprocal_bits(frac));
            Some(a.cbnz(true, T5))
        } else {
            None
        };
        a.lsr_i(true, T3, T4, 1);
        if !divide {
            a.add_imm(true, T4, T4, -1);
            a.mov_rr(true, XS, ZR);
        }
        a.fmov_fg(s.double, T1, xh(s.dst));
        a.logic_ri(true, 0, T1, T1, fraction);
        a.logic_ri(true, 1, T1, T1, enc_logic_imm(unit, true).unwrap());
        a.addsub_rr(true, false, false, T1, T1, T3, 0);

        const GROUP: u32 = 4;
        const _: () = assert!(WINDOW % GROUP == 0);
        a.mov_imm(false, T6, (WINDOW / GROUP).into());
        let run = |a: &mut Asm, subtract| {
            let top = a.pos;
            for _ in 0..GROUP {
                if divide {
                    a.umulh(T5, T1, T0);
                } else {
                    a.shiftv(true, 9, T5, T1, T0);
                    a.logic_rr(true, 3, ZR, T1, T4, 0, 0);
                    // Sticky tie bit. The ordered path owns nearest-even.
                    a.csel(true, XS, XS, T4, NE);
                }
                a.addsub_rr(true, subtract, false, T1, T1, T5, 0);
            }
            a.addsub_ri(false, true, true, T6, T6, 1, false);
            let back = a.bcond(NE);
            a.patch(back, top);
        };
        let below = a.cbnz(false, T2);
        run(a, divide);
        let done = a.b();
        a.bind(below);
        run(a, !divide);
        a.bind(done);
        let tie = (!divide).then(|| a.cbnz(true, XS));
        a.addsub_rr(true, true, false, T1, T1, T3, 0);
        a.lsr_i(true, T0, T1, frac);
        a.addsub_ri(true, true, true, ZR, T0, 1, false);
        let changed = a.bcond(NE);
        a.logic_ri(true, 3, T1, T1, fraction);
        let edge = a.bcond(EQ);
        a.fmov_fg(s.double, T0, xh(s.dst));
        a.logic_ri(true, 0, T0, T0, enc_logic_imm(!(unit - 1), true).unwrap());
        a.logic_rr(true, 1, T0, T0, T1, 0, 0);
        a.fmov_gf(s.double, 0, T0);
        let success = a.b();
        for at in [directed, exceptional, unity, composite, far, changed, edge] {
            a.bind(at);
        }
        if let Some(at) = tie.or(inexact) {
            a.bind(at);
        }
        success
    }
}
