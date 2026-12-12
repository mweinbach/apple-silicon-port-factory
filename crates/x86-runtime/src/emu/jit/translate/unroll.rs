//! Branch amortization for small register loops with arbitrary dependencies.
//! Unlike a reduction, every guest operation runs once per iteration.

use super::*;
use crate::emu::fast::loops::recurrence::{countdown, WINDOW};

impl Tr<'_> {
    pub(super) fn unroll_register_loop(&mut self, term: Term) {
        use fast::*;
        let Term::Jcc { cc: 6, target, .. } = term else {
            return;
        };
        if !(2..=8).contains(&self.body) || target != self.ops[0].ip {
            return;
        }
        let end = self.body - 1;
        let Some((index, wide)) = countdown(&self.ops[end]) else {
            return;
        };
        if self.xpin && self.xon && self.emit_moving_sum(index, wide, end) {
            return;
        }
        if !self.has_wr {
            return;
        }
        let mut scalar_only = true;
        let mut reads_counter = false;
        let mut uses_fp = false;
        let mut projects = 0;
        let mut projection = None;
        let mut cost = 0;
        for (k, op) in self.ops[..end].iter().enumerate() {
            // The unconditional countdown kills the flags. Do not admit
            // inputs from flags, writes to the counter/stack, memory, or
            // instructions that can leave the block before the backedge.
            if self.live[k] != 0 || self.wr[k] & ((1 << index) | (1 << 4)) != 0 {
                return;
            }
            if op.kind == K_VFP_RR
                && self.xpin
                && self.xon
                && matches!(op.x & 63, 0..=3 | 6..=9 | VF_SQRTSS | VF_SQRTSD)
                && matches!(op.w & 3, VM_LEG | VM_V128)
            {
                if op.w & 3 == VM_V128 && (self.ymm_clean & self.zmm_clean) & (1 << op.r0) == 0 {
                    return;
                }
                uses_fp = true;
                cost += 5;
                continue;
            }
            scalar_only = false;
            if !matches!(op.w, 32 | 64) {
                return;
            }
            // R/M-only register forms use r1. BMI operations and bit
            // permutations may use a second source in imm, and MULX
            // additionally reads the implicit EDX/RDX operand. The
            // destination of a two-address ALU op cannot be the count.
            reads_counter |= op.r1 == index
                || matches!(op.kind, K_BMI_RR | K_BIT_EXT) && op.imm as u8 == index
                || op.kind == K_BMI_RR && op.x == 10 && index == 2;
            // Bound code growth. Large permutations get fewer copies.
            cost += match op.kind {
                K_MOV_RR | K_TZCNT_RR | K_LZCNT_RR => 3,
                K_ALU_RR if matches!(op.x, A_ADD | A_SUB | A_AND | A_OR | A_XOR) => 1,
                K_BMI_RR if op.x <= 10 => {
                    if matches!(op.x, 8 | 9) {
                        10
                    } else {
                        3
                    }
                }
                K_BIT_EXT if op.x <= 1 => {
                    projects += 1;
                    projection = Some((k, op.r1, op.w == 64));
                    50
                }
                _ => return,
            };
        }
        // All other admitted integer operations leave v0..v7 free.
        // Any write to the mask, even to its low half, disqualifies it.
        let invariant = projection.filter(|&(_, mask, _)| {
            !uses_fp
                && projects == 1
                && mask != index
                && self.wr[..end].iter().all(|w| w & (1 << mask) == 0)
                && host().has(HostFeatures::PMULL)
        });
        let copies = match cost {
            ..=8 => 8,
            ..=16 => 4,
            ..=32 => 2,
            _ => 1,
        };
        let extra = WINDOW;
        let charge = extra * self.budget_len as u32 * 8;
        let c = g(index);
        // A single branch protects both remaining trips and the full
        // signed instruction budget (including its three metadata bits).
        // If budget is short, CCMP clears C so that LS skips the group.
        self.a.mov_imm(false, T0, charge.into());
        self.a.mov_imm(false, T1, extra.into());
        self.a.addsub_rr(true, true, true, ZR, XBUD, T0, 0);
        self.a.ccmp(wide, c, T1, false, 0, GE);
        let skip = self.a.bcond(LS);
        if scalar_only && self.unroll_low_lanes(end, wide, c) {
            self.a.bind(skip);
            return;
        }
        self.a.addsub_rr(true, true, false, XBUD, XBUD, T0, 0);
        let entry = (self.fs, self.lb, self.xmm_hi32_zero, self.xmm_hi64_zero);
        if !reads_counter {
            self.a.addsub_ri(wide, true, false, c, c, extra, false);
        }
        if let Some((_, mask, double)) = invariant {
            self.a.permute_masks(double, g(mask));
        }
        // No allowed operation forms an address, calls a helper, or uses
        // XA. Strict NaN fixups use T0 and v0..v5. Reserve XA for this
        // bounded local loop so even long runs have a small code footprint.
        self.a.mov_imm(false, XA, u64::from(extra / copies));
        let top = self.a.pos;
        for _ in 0..copies {
            for k in 0..end {
                if let Some((_, mask, double)) = invariant.filter(|&(i, _, _)| i == k) {
                    let op = self.ops[k];
                    self.a
                        .permute_value(double, op.x == 1, g(op.imm as u8), g(mask));
                    self.wr_gpr(op.r0, op.w, T2);
                } else {
                    self.op(k);
                }
                debug_assert_eq!(self.skip, 0);
                debug_assert_eq!(self.pf, PF_NONE);
            }
            if reads_counter {
                self.a.addsub_ri(wide, true, false, c, c, 1, false);
            }
        }
        self.a.addsub_ri(false, true, true, XA, XA, 1, false);
        let more = self.a.bcond(NE);
        self.a.patch(more, top);
        // On both paths there is at least one ordinary iteration left.
        // It publishes the original flags, live-outs and width metadata.
        // Do not propagate optional-path facts across the join.
        self.a.bind(skip);
        (self.fs, self.lb, self.xmm_hi32_zero, self.xmm_hi64_zero) = entry;
        self.scalar_result = None;
        self.xa_key = None;
    }

    /// When every operation preserves its own upper lanes and has the
    /// same precision, each changed low lane can live in v0..v7. Keep the
    /// architectural registers pristine until the complete group succeeds.
    /// The caller has checked both the countdown and the budget in T0.
    fn unroll_low_lanes(&mut self, end: usize, wide: bool, c: u32) -> bool {
        use crate::emu::jit::xmm::xh;
        use fast::*;
        let ops = &self.ops[..end];
        let is_double = |op: &FastOp| matches!(op.x & 63, 6..=9 | VF_SQRTSD);
        let double = is_double(&ops[0]);
        let mut modified = 0u16;
        let mut inputs = 0u16;
        for op in ops {
            if op.r0 != ((op.imm >> 8) & 15) as u8 || is_double(op) != double {
                return false;
            }
            modified |= 1 << op.r0;
            inputs |= 1 << op.r1;
        }
        debug_assert!(modified.count_ones() <= 8);
        let lane = |r: u8| {
            if modified & (1 << r) == 0 {
                xh(r)
            } else {
                (modified & ((1 << r) - 1)).count_ones()
            }
        };
        let mut fallback = Vec::new();
        for r in 0..16 {
            // Avoid repeatedly speculating a whole window on sticky NaNs.
            if !self.fast_nan && (inputs | modified) & (1 << r) != 0 {
                self.a.fcmp(double, xh(r), xh(r));
                fallback.push(self.a.bcond(VS));
            }
            if modified & (1 << r) != 0 {
                self.a.v_mov(lane(r), xh(r));
            }
        }
        const COPIES: u32 = 4;
        self.a.mov_imm(false, T1, u64::from(WINDOW / COPIES));
        let top = self.a.pos;
        for _ in 0..COPIES {
            for op in ops {
                let d = lane(op.r0);
                let b = lane(op.r1);
                match op.x & 63 {
                    VF_SQRTSS | VF_SQRTSD => self.a.s_fsqrt(double, d, b),
                    code => self
                        .a
                        .s_farith(double, if double { code - 6 } else { code }, d, d, b),
                }
            }
        }
        self.a.addsub_ri(false, true, true, T1, T1, 1, false);
        let more = self.a.bcond(NE);
        self.a.patch(more, top);
        if !self.fast_nan {
            // ADD/SUB/MUL/DIV always feed back the old destination.
            // A later SQRT may overwrite it, but can only propagate a
            // NaN as another NaN. Test every live result before commit.
            for r in 0..16 {
                if modified & (1 << r) != 0 {
                    self.a.fcmp(double, lane(r), lane(r));
                    fallback.push(self.a.bcond(VS));
                }
            }
        }
        for r in 0..16 {
            if modified & (1 << r) != 0 {
                self.a
                    .v_ins_lane(if double { 3 } else { 2 }, xh(r), 0, lane(r), 0);
            }
        }
        self.a.addsub_rr(true, true, false, XBUD, XBUD, T0, 0);
        self.a.addsub_ri(wide, true, false, c, c, WINDOW, false);
        for branch in fallback {
            self.a.bind(branch);
        }
        true
    }
}
