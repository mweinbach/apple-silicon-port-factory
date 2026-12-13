//! Collect register-only self-loop iterations while the instruction
//! budget permits. This is shared by JIT and signed Mach-O emission.

mod bits;
mod moving;
mod scale;

use super::*;
use crate::emu::fast::loops::recurrence::{Kind, Plan, Scalar, Sum, Transform, WINDOW};
use crate::emu::jit::xmm::xh;

impl Tr<'_> {
    pub(super) fn plan_recurrence(&self, term: Term) -> Option<Plan> {
        let Term::Jcc { cc: 6, target, .. } = term else {
            return None;
        };
        if target != self.ops.first()?.ip {
            return None;
        }
        let plan = Plan::compile(&self.ops[..self.body], 6)?;
        (matches!(plan.kind, Kind::Bits(_)) || (self.xon && self.xpin)).then_some(plan)
    }

    pub(super) fn emit_recurrence(&mut self, plan: &Plan) {
        let (counter, wide) = plan.counter();
        let c = g(counter);
        // Register reductions and periodic shuffles can account for
        // any number of complete groups in constant native work.
        match &plan.kind {
            Kind::Bits(b) if matches!(b.transform, Transform::Bzhi) => {
                let skip = self.reduction_span(wide, c);
                self.bzhi_span(b, c);
                self.a.bind(skip);
                return;
            }
            Kind::Packed(p) => {
                let skip = self.reduction_span(wide, c);
                self.packed_span(p.sum);
                self.a.bind(skip);
                return;
            }
            Kind::Shuffle(s) => {
                if let Some(shift) = s.byte_rotation() {
                    let skip = self.reduction_span(wide, c);
                    if shift != 0 {
                        // Each output selects (lane + count*shift) mod 16.
                        // A variable EXT is a byte table lookup on NEON.
                        self.mov_lit128(1, 0x0706_0504_0302_0100, 0x0f0e_0d0c_0b0a_0908);
                        self.a.mov_imm(false, T0, shift.into());
                        self.a.mul(false, T0, T2, T0);
                        self.a.v_dup(0, 0, T0);
                        self.a.neon_3same(false, 0, 16, 0, 0, 1);
                        self.a.v_shl_i(8, 0, 0, 4);
                        self.a.v_shr_i(true, 8, 0, 0, 4);
                        self.a.v_tbl1(xh(s.dst), xh(s.dst), 0);
                    }
                    self.a.bind(skip);
                    return;
                }
            }
            _ => {}
        }
        let reads_high = matches!(&plan.kind, Kind::Bits(b) if b.wide);
        self.fixed_window(wide, c, reads_high, |tr| match plan.kind {
            Kind::Bits(ref b) => tr.bit_window(b, c),
            Kind::Scalar(s) => tr.scalar_window(s),
            Kind::Shuffle(s) => {
                if let Some(idx) = s.folded_indices(WINDOW) {
                    tr.mov_lit128(0, idx as u64, (idx >> 64) as u64);
                    tr.a.v_tbl1(xh(s.dst), xh(s.dst), 0);
                }
            }
            Kind::Packed(_) => unreachable!(),
        });
    }

    /// The prologue already charged the ordinary iteration. Retain at
    /// least one trip to publish the original flags and register metadata.
    /// Leave the wraparound case (entry count zero) alone.
    pub(super) fn fixed_window(
        &mut self,
        wide: bool,
        c: u32,
        reads_high: bool,
        emit: impl FnOnce(&mut Self),
    ) {
        self.fixed_trips(wide, c, reads_high, WINDOW, emit);
    }

    fn fixed_trips(
        &mut self,
        wide: bool,
        c: u32,
        reads_high: bool,
        trips: u32,
        emit: impl FnOnce(&mut Self),
    ) {
        let reject = self.reserve_trips(wide, c, reads_high, trips);
        emit(self);
        self.a.addsub_ri(wide, true, false, c, c, trips, false);
        for at in reject.into_iter().flatten() {
            self.a.bind(at);
        }
    }

    /// Closed forms with no failure once the counter and budget admit
    /// them. Spend extra code space in optimized AOT on a longer span and
    /// a short tail. Keep the single compact emission in dynamic blocks.
    /// Both paths leave at least one ordinary iteration for live outputs.
    pub(super) fn composed_window(
        &mut self,
        wide: bool,
        c: u32,
        reads_high: bool,
        tail: u32,
        emit: impl Fn(&mut Self, u32),
    ) {
        debug_assert!(tail.is_power_of_two() && (64..=WINDOW).contains(&tail));
        if !self.aot || !aot_opt_enabled() {
            self.fixed_window(wide, c, reads_high, |tr| emit(tr, WINDOW));
            return;
        }
        const LONG: u32 = WINDOW * 2;
        let short = self.reserve_trips(wide, c, reads_high, LONG);
        emit(self, LONG);
        self.a.addsub_ri(wide, true, false, c, c, LONG, false);
        let done = self.a.b();
        for at in short.into_iter().flatten() {
            self.a.bind(at);
        }
        self.fixed_trips(wide, c, reads_high, tail, |tr| emit(tr, tail));
        self.a.bind(done);
    }

    fn reserve_trips(
        &mut self,
        wide: bool,
        c: u32,
        reads_high: bool,
        trips: u32,
    ) -> [Option<usize>; 3] {
        debug_assert!((1..=WINDOW * 2).contains(&trips));
        self.a.addsub_ri(wide, true, true, ZR, c, trips, false);
        let short = self.a.bcond(LS);
        // A 64-bit read can see pre-existing high bits until the
        // first normal 32-bit decrement has zero-extended the value.
        let dirty = (!wide && reads_high).then(|| {
            self.a.lsr_i(true, T1, c, 32);
            self.a.cbnz(false, T1)
        });
        let cost = self.budget_len as u64 * 8 * u64::from(trips);
        self.a.mov_imm(true, T0, cost);
        self.a.addsub_rr(true, true, true, ZR, XBUD, T0, 0);
        let limited = self.a.bcond(LT);
        self.a.addsub_rr(true, true, false, XBUD, XBUD, T0, 0);
        [Some(short), dirty, Some(limited)]
    }

    /// Run one full rounding proof per independent low lane. Each guest
    /// trip contributes the same power-of-two number of operations to every
    /// destination. Scale the trip count, never the floating-point operand.
    pub(super) fn scalar_chains(&mut self, end: usize, wide: bool, c: u32) -> bool {
        use fast::*;
        if self.fast_nan || !matches!(end, 2 | 4 | 8) || self.live[0] != 0 {
            return false;
        }
        let mut chains = [None::<Scalar>; 4];
        let mut uses = [0u32; 4];
        let mut written = 0u16;
        let mut inputs = 0u16;
        let mut len = 0;
        for op in &self.ops[..end] {
            if op.kind != K_VFP_RR || !matches!(op.x & 63, 0 | 1 | 6 | 7) {
                return false;
            }
            let Some(s) = Scalar::parse(core::slice::from_ref(op)) else {
                return false;
            };
            if op.w & 3 == VM_V128 && (self.ymm_clean & self.zmm_clean) & (1 << s.dst) == 0 {
                return false;
            }
            let slot = chains[..len].iter().position(|v| v.unwrap().dst == s.dst);
            let i = if let Some(i) = slot {
                let first = chains[i].unwrap();
                if (s.double, s.binary, s.rhs) != (first.double, first.binary, first.rhs) {
                    return false;
                }
                i
            } else {
                if len == chains.len() {
                    return false;
                }
                chains[len] = Some(s);
                len += 1;
                len - 1
            };
            uses[i] += 1;
            written |= 1 << s.dst;
            inputs |= 1 << s.rhs;
        }
        if written & inputs != 0 || uses[..len].iter().any(|&n| n != uses[0]) {
            return false;
        }
        // Before the first ordinary trip either operand could still be a
        // signaling NaN. Let the original path resolve quieting and priority.
        let mut fallback = Vec::new();
        for s in chains.iter().flatten() {
            for reg in [s.dst, s.rhs] {
                self.a.fcmp(s.double, xh(reg), xh(reg));
                fallback.push(self.a.bcond(VS));
            }
        }
        let trips = WINDOW / uses[0];
        self.fixed_trips(wide, c, false, trips, |tr| {
            for s in chains.into_iter().flatten() {
                tr.scalar_window(s);
            }
        });
        for branch in fallback {
            self.a.bind(branch);
        }
        true
    }

    /// T2 = the number of additional complete guest iterations. Leave at
    /// least one ordinary iteration to publish flags, destinations and VEX
    /// side effects. Reject zero before c - 1 can wrap. The three low bits
    /// of XBUD carry register state and survive the exact multiple-of-8 debit.
    pub(super) fn reduction_span(&mut self, wide: bool, c: u32) -> usize {
        let cost = self.budget_len as u64 * 8;
        self.a.mov_imm(true, T0, cost);
        self.a.addsub_rr(true, true, true, ZR, XBUD, T0, 0);
        self.a.ccmp(wide, c, 1, true, 0, GE);
        let skip = self.a.bcond(LS);
        self.a.addsub_ri(wide, true, false, T2, c, 1, false);
        if cost.is_power_of_two() {
            self.a.lsr_i(true, T1, XBUD, cost.trailing_zeros());
        } else {
            self.a.udiv(true, T1, XBUD, T0);
        }
        self.a.addsub_rr(true, true, true, ZR, T2, T1, 0);
        self.a.csel(true, T2, T2, T1, LS);
        self.a.msub(true, XBUD, T2, T0, XBUD);
        self.a.addsub_rr(wide, true, false, c, c, T2, 0);
        skip
    }

    fn packed_span(&mut self, sum: Sum) {
        match sum {
            Sum::Lanes {
                dst,
                src,
                size,
                sub,
            } => {
                self.scale_sum_lanes(size.into(), 0, xh(src), T2);
                self.a.neon_3same(sub, size.into(), 16, xh(dst), xh(dst), 0);
            }
            Sum::Mask {
                dst,
                src,
                wide,
                sub,
            } => {
                if sub {
                    self.a.msub(wide, g(dst), g(src), T2, g(dst));
                } else {
                    self.a.madd(wide, g(dst), g(src), T2, g(dst));
                }
            }
        }
    }

    /// See scalar::progression in the shared interpreter plan for the
    /// uniform-spacing proof. The first and last steps are both real FP
    /// operations in the guest rounding mode. Any failed check falls
    /// through to ordered scalar execution from the original input.
    fn scalar_progression(&mut self, s: Scalar, op: u8) -> usize {
        let x = s.double;
        let (frac, exp_bits) = if x { (52, 11) } else { (23, 8) };
        let mantissa = enc_logic_imm((1 << frac) - 1, x).unwrap();
        let a = &mut self.a;
        a.s_farith(x, op, 0, xh(s.dst), xh(s.rhs));
        a.fmov_fg(x, T1, xh(s.dst));
        a.fmov_fg(x, T2, 0);
        a.addsub_rr(x, true, false, T3, T2, T1, 0);
        a.addsub_rr(x, false, false, T4, T1, T3, WINDOW.trailing_zeros());
        a.logic_rr(x, 2, T5, T1, T2, 0, 0);
        a.logic_rr(x, 2, T6, T1, T4, 0, 0);
        a.logic_rr(x, 1, T5, T5, T6, 0, 0);
        a.lsr_i(x, T5, T5, frac);
        let crosses = a.cbnz(x, T5);
        a.ubfx(T5, T1, frac, exp_bits);
        a.add_imm(false, T5, T5, -2);
        a.addsub_ri(false, true, true, ZR, T5, (1 << exp_bits) - 4, false);
        let exceptional = a.bcond(HS);
        a.logic_ri(x, 3, ZR, T1, mantissa);
        let first_edge = a.bcond(EQ);
        a.logic_ri(x, 3, ZR, T4, mantissa);
        let last_edge = a.bcond(EQ);
        a.addsub_rr(x, true, false, T5, T4, T3, 0);
        a.fmov_gf(x, 0, T5);
        a.s_farith(x, op, 0, 0, xh(s.rhs));
        a.fmov_fg(x, T5, 0);
        a.addsub_rr(x, true, true, ZR, T5, T4, 0);
        let exact = a.bcond(EQ);
        for at in [crosses, exceptional, first_edge, last_edge] {
            a.bind(at);
        }
        exact
    }

    fn scalar_window(&mut self, s: Scalar) {
        // The only loop-carried value is the low lane. No reassociation,
        // contraction, or FPCR change. Merge with the other lanes once.
        const UNROLL: u32 = 4;
        let dst = xh(s.dst);
        // Scalar windows start *after* the first ordinary iteration.
        // Its NaN, if any, is already quieted with x86 operand priority.
        let sticky = (!self.fast_nan).then(|| {
            self.a.fcmp(s.double, dst, dst);
            self.a.bcond(VS)
        });
        let exact = s
            .binary
            .filter(|_| !s.sqrt)
            .map(|op| self.scalar_progression(s, op));
        let scaled = match s.binary {
            Some(op @ (2 | 3)) if !s.sqrt => Some(self.scale_window(s, op == 3)),
            _ => None,
        };
        self.a.v_mov(0, dst);
        self.a.mov_imm(false, T1, u64::from(WINDOW / UNROLL));
        let top = self.a.pos;
        if s.sqrt {
            self.a.fmov_fg(s.double, T2, 0);
        }
        for _ in 0..UNROLL {
            if let Some(op) = s.binary {
                self.a.s_farith(s.double, op, 0, 0, xh(s.rhs));
            }
            if s.sqrt {
                self.a.s_fsqrt(s.double, 0, 0);
            }
        }
        // A repeating group maps precisely back to itself. The number of
        // pending trips is a multiple of UNROLL, even for a short cycle.
        let stable = s.sqrt.then(|| {
            self.a.fmov_fg(s.double, T3, 0);
            self.a.addsub_rr(s.double, true, true, ZR, T2, T3, 0);
            self.a.bcond(EQ)
        });
        self.a.addsub_ri(false, true, true, T1, T1, 1, false);
        let back = self.a.bcond(NE);
        self.a.patch(back, top);
        if let Some(at) = stable {
            self.a.bind(at);
        }
        if !self.fast_nan {
            // We started with a numeric result after executing every
            // op once. Thus the invariant input cannot be NaN either.
            // A later invalid operation produces the x86 indefinite.
            self.a.fcmp(s.double, 0, 0);
            let numeric = self.a.bcond(VC);
            self.a.mov_imm(
                s.double,
                T2,
                if s.double {
                    0xfff8_0000_0000_0000
                } else {
                    0xffc0_0000
                },
            );
            self.a.fmov_gf(s.double, 0, T2);
            self.a.bind(numeric);
        }
        if let Some(at) = scaled {
            self.a.bind(at);
        }
        if let Some(at) = exact {
            self.a.bind(at);
        }
        self.a
            .v_ins_lane(if s.double { 3 } else { 2 }, dst, 0, 0, 0);
        if let Some(at) = sticky {
            self.a.bind(at);
        }
    }
}
