//! Changing packed inputs. Accumulate only values that distribute over
//! the wrapping sum. Nonlinear operations still run on every input.

use super::*;
use crate::emu::fast::loops::recurrence::PackedSeries;

enum Reduction {
    Dot,
    SaturatingDot,
    Distance,
    Mask,
    Narrow { unsigned: bool },
    Multiply,
    Blend,
    Interleave { high: bool },
}

impl Tr<'_> {
    pub(in crate::emu::jit::translate) fn emit_moving_sum(
        &mut self,
        index: u8,
        wide: bool,
        end: usize,
    ) -> bool {
        use Reduction::*;
        use fast::*;
        let Some(p) = PackedSeries::parse(&self.ops[..end], index) else {
            return false;
        };
        let op = p.transform;
        let opcode = op.x & 63;
        let size = match p.sum {
            Sum::Lanes { size, .. } => u32::from(size),
            Sum::Mask { .. } => 0,
        };
        let reduction = match (op.kind, opcode) {
            (K_VINT_RR, VI_PMADDWD) => Dot,
            (K_VINT_RR, VI_PMADDUBSW) => SaturatingDot,
            (K_VINT_RR, VI_PSADBW) => Distance,
            (K_VINT_RR, VI_PCMPEQB | VI_PCMPGTB) => Mask,
            (K_VINT_RR, VI_PMULLW | VI_PMULLD) => Multiply,
            (K_VSHUF_RR, VS_PBLENDW) => Blend,
            (K_VSHUF_RR, VS_UNPCKLBW..=VS_UNPCKHQDQ) => Interleave {
                high: opcode >= VS_UNPCKHBW,
            },
            (K_VSHUF_RR, VS_PACKUSWB | VS_PACKUSDW) => Narrow { unsigned: true },
            (K_VSHUF_RR, VS_PACKSSWB | VS_PACKSSDW) => Narrow { unsigned: false },
            _ => return false,
        };

        // Preserve one complete ordinary trip to publish all temporaries,
        // VEX upper halves, flags and the countdown branch. The omitted
        // trips have no reads of those outputs or observable memory access.
        const GROUP: u32 = 4;
        const _: () = assert!(WINDOW == 256);
        let c = g(index);
        let charge = WINDOW * self.budget_len as u32 * 8;
        self.a.mov_imm(false, T0, charge.into());
        self.a.mov_imm(false, T1, WINDOW.into());
        self.a.addsub_rr(true, true, true, ZR, XBUD, T0, 0);
        self.a.ccmp(wide, c, T1, false, 0, GE);
        let skip = self.a.bcond(LS);
        self.a.addsub_rr(true, true, false, XBUD, XBUD, T0, 0);
        self.a.addsub_ri(wide, true, false, c, c, WINDOW, false);

        let x = xh(p.step.r0);
        let b = xh(op.r1);
        let delta = xh(p.step.r1);
        let step = p.step.x & 63;
        let step_size = u32::from(step & 3);
        let decrease = step >= VI_PSUBB;
        let linear = matches!(reduction, Interleave { .. } | Multiply | Blend) && size == step_size;
        if linear {
            // Sum a wrapping progression in the same lane ring:
            // n*x + n*(n-1)/2*d, with n = 256. Do not distribute
            // over a change in element width, saturation or comparison.
            let bits = 8 << size;
            if size == 0 {
                // A full cycle leaves the input intact. For byte sums
                // 256*x vanishes and both +32640 and -32640 equal 128.
                self.a.v_shl_i(bits, 0, delta, 7);
            } else {
                self.a.v_shl_i(bits, 1, delta, 8);
                self.a.neon_3same(true, size, 16, 2, 1, delta);
                self.a.v_shl_i(bits, 2, 2, 7);
                self.a.v_shl_i(bits, 0, x, 8);
                self.a.neon_3same(decrease, size, 16, 0, 0, 2);
                self.a.neon_3same(decrease, size, 16, x, x, 1);
            }
        } else {
            let split = !matches!(reduction, SaturatingDot);
            self.a.v_zero(0);
            if split {
                // Separate the even and odd input streams. Both advance by
                // two steps, so the even stream ends at the guest live-out.
                self.a.neon_3same(decrease, step_size, 16, 7, x, delta);
                self.a.neon_3same(false, step_size, 16, 5, delta, delta);
                self.a.v_zero(1);
                if matches!(reduction, Dot | Distance) {
                    self.a.v_zero(3);
                    self.a.v_zero(4);
                }
            }
            if matches!(reduction, SaturatingDot) {
                // Sign-extend even and odd coefficients just once.
                self.a.v_shl_i(16, 4, b, 8);
                self.a.v_shr_i(false, 16, 4, 4, 8);
                self.a.v_shr_i(false, 16, 5, b, 8);
                let bytes = 0x00ff_00ff_00ff_00ff;
                self.mov_lit128(6, bytes, bytes);
            }
            self.a.mov_imm(false, T1, (WINDOW / GROUP).into());
            let top = self.a.pos;
            for i in 0..GROUP {
                let bank = if split { i & 1 } else { 0 };
                let x = if bank == 0 { x } else { 7 };
                match reduction {
                    Dot | Distance => {
                        // PMADDWD wraps in dwords. For PSADBW each separate
                        // word accumulates at most 256 * 255 before widening.
                        for h in 0..2 {
                            if matches!(reduction, Dot) {
                                self.a.v_smull(h != 0, 1, 2, x, b);
                            } else {
                                self.a.v_uabdl_b(h != 0, 2, x, b);
                            }
                            let lane = if matches!(reduction, Dot) { 2 } else { 1 };
                            let acc = h + bank * 3;
                            self.a.neon_3same(false, lane, 16, acc, acc, 2);
                        }
                    }
                    SaturatingDot => {
                        self.a.v_and(2, x, 6);
                        self.a.v_shr_i(true, 16, 3, x, 8);
                        self.a.neon_3same(false, 1, 19, 2, 2, 4);
                        self.a.neon_3same(false, 1, 19, 3, 3, 5);
                        self.a.neon_3same(false, 1, 1, 2, 2, 3); // SQADD before the sum
                        self.a.neon_3same(false, 1, 16, 0, 0, 2);
                    }
                    Mask => {
                        // Split the 256 masks across two independent banks.
                        // No byte counter can reach 256, even if always true.
                        let eq = opcode == VI_PCMPEQB;
                        self.a.neon_3same(eq, 0, if eq { 17 } else { 6 }, 2, x, b);
                        self.a.neon_3same(true, 0, 16, bank, bank, 2);
                    }
                    Narrow { unsigned } => {
                        if unsigned {
                            self.a.v_sqxtun(false, size, 2, x);
                        } else {
                            self.a.v_sqxtn(false, size, 2, x);
                        }
                        self.a.neon_3same(false, size, 16, bank, bank, 2);
                    }
                    Interleave { .. } | Blend | Multiply => {
                        self.a.neon_3same(false, size, 16, bank, bank, x);
                    }
                }
                self.a
                    .neon_3same(decrease, step_size, 16, x, x, if split { 5 } else { delta });
            }
            self.a.addsub_ri(false, true, true, T1, T1, 1, false);
            let more = self.a.bcond(NE);
            self.a.patch(more, top);

            match reduction {
                Dot | Distance => {
                    let lane = if matches!(reduction, Dot) { 2 } else { 1 };
                    for h in 0..2 {
                        self.a.neon_3same(false, lane, 16, h, h, h + 3);
                    }
                }
                Mask | SaturatingDot => {}
                _ => self.a.neon_3same(false, size, 16, 0, 0, 1),
            }
        }
        match reduction {
            Dot => self.a.neon_3same(false, 2, 23, 0, 0, 1), // ADDP
            SaturatingDot => {}
            Distance => {
                self.a.v_uaddlv_h(0, 0);
                self.a.v_uaddlv_h(1, 1);
                self.a.v_zip1(3, 0, 0, 1);
            }
            Mask => {
                let weights = 0x8040_2010_0804_0201;
                self.mov_lit128(2, weights, weights);
                for h in 0..2 {
                    self.a.v_umull(h != 0, 0, 3, 0, 2);
                    self.a.v_umull(h != 0, 0, 4, 1, 2);
                    self.a.neon_3same(false, 1, 16, 3, 3, 4);
                    self.a.v_uaddlv_h(3, 3);
                    self.a.fmov_fg(false, if h == 0 { T0 } else { T1 }, 3);
                }
                self.a.addsub_rr(false, false, false, T0, T0, T1, 8);
            }
            Narrow { unsigned } => {
                // The invariant high half is repeated 256 times. Byte
                // sums are already zero, words need the scaled value.
                if size == 1 {
                    if unsigned {
                        self.a.v_sqxtun(false, size, 2, b);
                    } else {
                        self.a.v_sqxtn(false, size, 2, b);
                    }
                    self.a.v_shl_i(16, 2, 2, 8);
                    self.a.v_zip1(3, 0, 0, 2);
                }
            }
            Multiply => self.a.neon_3same(false, size, 19, 0, 0, b),
            Interleave { .. } | Blend => {
                if size == 0 {
                    self.a.v_zero(1);
                } else {
                    self.a.v_shl_i(8 << size, 1, b, 8);
                }
                match reduction {
                    Interleave { high: true } => self.a.v_zip2(size, 0, 0, 1),
                    Interleave { high: false } => self.a.v_zip1(size, 0, 0, 1),
                    _ => {
                        let mask =
                            crate::emu::simd_kernels::pblendw_imm(0, u128::MAX, op.imm as u8);
                        self.mov_lit128(2, mask as u64, (mask >> 64) as u64);
                        self.a.neon_3same(true, 2, 3, 0, 1, 2); // BIT
                    }
                }
            }
        }
        match p.sum {
            Sum::Mask { dst, sub, wide, .. } => {
                self.a.addsub_rr(wide, sub, false, g(dst), g(dst), T0, 0);
            }
            Sum::Lanes { dst, sub, .. } => {
                self.a.neon_3same(sub, size, 16, xh(dst), xh(dst), 0);
            }
        }
        self.a.bind(skip);
        true
    }
}
