//! Register-only packed recurrences with one changing value. Keep a
//! complete final iteration for temporaries, flags and register metadata.

use super::*;
use crate::emu::fast::loops::recurrence::WINDOW;
use fast::*;

fn arithmetic(op: &FastOp) -> bool {
    op.kind == K_VFP_RR && ((op.imm >> 8) & 15) as u8 == op.r0
}

fn copy(op: &FastOp) -> bool {
    op.kind == K_VSHUF_RR && op.x & 63 == VS_MOV
}

impl Tr<'_> {
    pub(super) fn packed_series(&mut self, end: usize, wide: bool, c: u32) -> bool {
        let ops = &self.ops[..end];
        if !(2..=4).contains(&end)
            || !ops.iter().all(|op| {
                matches!(op.kind, K_VFP_RR | K_VSHUF_RR)
                    && op.w & 3 == VM_LEG
                    && op.r0 < 16
                    && op.r1 < 16
            })
        {
            return false;
        }
        let dst = ops[0].r0;
        let d = xh(dst);
        if let [load, transform, step, rest @ ..] = ops {
            // A temporary made entirely from invariant registers contributes
            // a constant vector each trip. The ordinary final iteration also
            // publishes its live-out, with or without a trailing copy.
            let acc = step.r0;
            if copy(load)
                && arithmetic(transform)
                && transform.r0 == dst
                && matches!(transform.x & 63, VF_HADDPS | VF_HSUBPS | VF_DPPS)
                && ![dst, acc].contains(&load.r1)
                && ![dst, acc].contains(&transform.r1)
                && arithmetic(step)
                && acc != dst
                && step.r1 == dst
                && matches!(step.x & 63, VF_ADDPS..=15)
                && rest.iter().all(|o| copy(o) && o.r0 == dst && o.r1 == acc)
            {
                let (lhs, rhs) = (xh(load.r1), xh(transform.r1));
                let (kind, imm) = (transform.x & 63, transform.imm as u8);
                let op = (step.x & 63) - VF_ADDPS;
                self.a.v_mov(0, lhs);
                self.a.v_mov(1, rhs);
                self.emit_vfp_lane(kind, imm);
                self.a.v_mov(6, 0);
                self.accumulate_vector(wide, c, xh(acc), op);
                return true;
            }
        }
        if let [from, step, to] = ops {
            if from.kind == K_VFP_RR
                && from.x & 63 == VF_CVTDQ2PS
                && from.r1 == dst
                && arithmetic(step)
                && step.r0 == dst
                && step.r1 != dst
                && matches!(step.x & 63, VF_ADDPS | 13)
                && to.kind == K_VFP_RR
                && matches!(to.x & 63, VF_CVTTPS2DQ | VF_CVTPS2DQ)
                && to.r0 == dst
                && to.r1 == dst
            {
                self.integer_roundtrip(wide, c, d, xh(step.r1), step.x & 63 != VF_ADDPS);
                return true;
            }
        }
        // A chain with MIN/MAX may settle at a clamp. Compare the exact
        // encodings, including signed zero, after a full ordinary evaluation.
        // If unchanged, the same deterministic operations and invariant
        // inputs reproduce every bit on all subsequent trips.
        if ops.iter().any(|o| matches!(o.x & 63, 16 | 17))
            && ops.iter().all(|o| {
                arithmetic(o) && o.r0 == dst && o.r1 != dst && matches!(o.x & 63, VF_ADDPS..=17)
            })
        {
            self.a.v_mov(0, d);
            for op in ops {
                self.a.v_mov(1, xh(op.r1));
                self.emit_vfp_lane(op.x & 63, op.imm as u8);
            }
            self.a.v_eor(1, 0, d);
            self.a.v_cmeq0(2, 1, 1);
            self.a.v_uminv_s(1, 1);
            self.a.fmov_fg(false, T1, 1);
            let changing = self.a.cbz(false, T1);
            let short = self.reduction_span(wide, c);
            self.a.bind(short);
            self.a.bind(changing);
            return true;
        }
        false
    }

    /// v6 is invariant. If the uniform-spacing proof fails, execute the
    /// actual operation in order. A NaN survives every permitted step, so
    /// rejecting the final result also catches any intermediate NaN.
    fn accumulate_vector(&mut self, wide: bool, c: u32, dst: u32, op: u8) {
        let short = self.register_batch(wide, c, 4, 4);
        let a = &mut self.a;
        a.addsub_ri(false, true, true, ZR, XA, WINDOW, false);
        let mut replay = vec![a.bcond(NE)];
        check_progression(a, dst, 6, op, WINDOW.trailing_zeros(), &mut replay);
        let exact = a.b();
        for exit in replay {
            a.bind(exit);
        }
        a.v_mov(0, dst);
        a.mov_rr(false, T1, XA);
        let top = a.pos;
        for _ in 0..4 {
            a.v_farith(false, op, 0, 0, 6);
        }
        a.addsub_ri(false, true, true, T1, T1, 4, false);
        let more = a.bcond(NE);
        a.patch(more, top);
        a.v_fcmeq(false, 1, 0, 0);
        a.v_uminv_s(1, 1);
        a.fmov_fg(false, T1, 1);
        let nan = a.cbz(false, T1);
        a.bind(exact);
        a.v_mov(dst, 0);
        a.addsub_rr(true, true, false, XBUD, XBUD, T0, 0);
        a.addsub_rr(wide, true, false, c, c, XA, 0);
        a.bind(nan);
        a.bind(short);
    }

    /// For integers strictly between -2^24 and 2^24, conversion to and
    /// from f32 is exact. Require an exactly integral step, with magnitude
    /// below 2^16 so computing 256 steps cannot wrap i32. If both endpoints
    /// fit, every intervening sum is an exactly representable integer too.
    fn integer_roundtrip(&mut self, wide: bool, c: u32, d: u32, rhs: u32, sub: bool) {
        const _: () = assert!(WINDOW == 256);
        let short = self.register_batch(wide, c, WINDOW, WINDOW);
        let a = &mut self.a;
        a.v_fcvtzs_4s(0, rhs);
        a.v_scvtf_4s(1, 0);
        a.v_eor(1, 1, rhs);
        a.v_abs(2, 2, 0);
        a.v_shr_i(true, 32, 2, 2, 16);
        a.v_orr(1, 1, 2);
        a.v_shl_i(32, 0, 0, WINDOW.trailing_zeros());
        a.neon_3same(sub, 2, 16, 0, d, 0);
        for reg in [d, 0] {
            a.v_abs(2, 2, reg);
            a.v_shr_i(true, 32, 2, 2, 24);
            a.v_orr(1, 1, 2);
        }
        a.v_cmeq0(2, 1, 1);
        a.v_uminv_s(1, 1);
        a.fmov_fg(false, T1, 1);
        let inexact = a.cbz(false, T1);
        a.v_mov(d, 0);
        a.addsub_rr(true, true, false, XBUD, XBUD, T0, 0);
        a.addsub_rr(wide, true, false, c, c, XA, 0);
        a.bind(inexact);
        a.bind(short);
    }
}
