//! Native ARM64 JIT/AOT lowering for AMD XOP rotates (`vprotd`/`vprotq`) and the AVX-512F/VL/DQ/
//! opmask integer subset (`K_AVX512`).
//!
//! Architecture:
//! - `kmovw` (all 5 forms: `k,k`, `k,r32`, `r32,k`, `k,m16`, `m16,k`): pure inline ARM64 directly
//!   accessing `Avx512State::k` via `Cpu::jx.avx512_state` (2–6 instructions, zero helper calls).
//! - XOP `vprotd`/`vprotq` immediate rotate (128-bit reg/mem): pure inline NEON (`shl` + `ushr` +
//!   `orr` + `xwrite` + `clear_ymm_hi` + zero `zmm_hi[dst]`, zero helper calls).
//! - EVEX 128/256/512 ops and variable-count XOP rotates: zero-relocation block-local trampoline
//!   calling `Cpu::jx.avx512_helper` with full `v8..v15`/`v16..v31`/`XBUD` bit-0 synchronization
//!   and clean side-exit on out-of-range active memory lanes (compatible with shifted-base `.aot`
//!   and signed static Mach-O `.aot.o` on macOS & iOS).

use super::emit::enc_logic_imm;
use super::translate::{Chk, Tr};
use super::*;
use crate::emu::avx512::{
    meta_gpr_src, meta_has_mem, meta_imm8, AVX512_KMOVW_KK, AVX512_KMOVW_KM, AVX512_KMOVW_KR,
    AVX512_KMOVW_MK, AVX512_KMOVW_RK, AVX512_VMOVQ_GX, AVX512_XOP_VPROTD_IMM,
    AVX512_XOP_VPROTQ_IMM, OFF_AVX512_K, OFF_AVX512_ZMM_EXT, OFF_AVX512_ZMM_HI,
};
use crate::emu::fast::FastOp;

impl Tr<'_> {
    /// Emit native ARM64 code for one [`fast::K_AVX512`] instruction at block index `k`.
    pub(super) fn emit_avx512_op(&mut self, k: usize, op: &FastOp) {
        let sub = op.x & 0x3F;
        match sub {
            AVX512_KMOVW_KK => {
                self.a.ldr(64, XA, XCPU, OFF_AVX512_STATE);
                self.a.ldr(16, T0, XA, OFF_AVX512_K + (op.r1 as u32 & 7) * 8);
                self.a.str(64, T0, XA, OFF_AVX512_K + (op.r0 as u32 & 7) * 8);
            }
            AVX512_KMOVW_KR => {
                self.a.ldr(64, XA, XCPU, OFF_AVX512_STATE);
                self.a.ubfm(true, T0, g(op.r1), 0, 15);
                self.a.str(64, T0, XA, OFF_AVX512_K + (op.r0 as u32 & 7) * 8);
            }
            AVX512_KMOVW_RK => {
                self.a.ldr(64, XA, XCPU, OFF_AVX512_STATE);
                self.a.ldr(16, g(op.r0), XA, OFF_AVX512_K + (op.r1 as u32 & 7) * 8);
                self.set_lb(op.r0, 32);
            }
            AVX512_KMOVW_KM => {
                self.load_op(k, T0, op, 16);
                self.a.ldr(64, XA, XCPU, OFF_AVX512_STATE);
                self.a.str(64, T0, XA, OFF_AVX512_K + (op.r0 as u32 & 7) * 8);
            }
            AVX512_KMOVW_MK => {
                self.a.ldr(64, XA, XCPU, OFF_AVX512_STATE);
                self.a.ldr(16, T0, XA, OFF_AVX512_K + (op.r1 as u32 & 7) * 8);
                self.store_op(k, T0, op, 16);
            }
            AVX512_VMOVQ_GX => {
                let s = op.r1 & 31;
                if s < 16 {
                    self.xgpr(64, g(op.r0), s);
                } else {
                    self.a.ldr(64, XA, XCPU, OFF_AVX512_STATE);
                    self.a.ldr(64, g(op.r0), XA, OFF_AVX512_ZMM_EXT + ((s - 16) as u32) * 64);
                }
                self.set_lb(op.r0, 64);
            }
            AVX512_XOP_VPROTD_IMM | AVX512_XOP_VPROTQ_IMM => {
                let d = op.r0 & 15;
                let ebits: u32 = if sub == AVX512_XOP_VPROTQ_IMM { 64 } else { 32 };
                let rot = (meta_imm8(op.imm) as u32) & (ebits - 1);
                if meta_has_mem(op.imm) {
                    let a = self.addr_into(op, XA);
                    let chk = Self::chk_of(op);
                    if chk == Chk::Full {
                        let se = self.side_exit_here(k);
                        self.range_check_op(k, a, se);
                    }
                    self.a.ldr(128, 0, a, 0);
                    if self.vec_tso(k, chk, true) {
                        self.a.dmb_ishld();
                    }
                } else {
                    self.xsrc(0, op.r1 & 15);
                }
                if rot != 0 {
                    self.a.v_shl_i(ebits, 1, 0, rot);
                    self.a.v_shr_i(true, ebits, 2, 0, ebits - rot);
                    self.a.v_orr(0, 1, 2);
                }
                self.xwrite(d, 0);
                self.clear_ymm_hi(d);
                let zoff = OFF_AVX512_ZMM_HI + (d as u32) * 32;
                self.a.ldr(64, XA, XCPU, OFF_AVX512_STATE);
                self.a.stp_x(ZR, ZR, XA, zoff as i32);
                self.a.stp_x(ZR, ZR, XA, (zoff + 16) as i32);
            }
            _ => {
                // Flush pending coalesced YMM dirty bits so the Rust helper sees exact
                // `Cpu::jx.ymm_dirty` and any side-exit sees zero pending dirty bits.
                self.flush_ymm_dirty();
                let has_mem = meta_has_mem(op.imm);
                if has_mem {
                    let r = self.addr_into(op, T3);
                    if r != T3 {
                        self.a.mov_rr(true, T3, r);
                    }
                } else if meta_gpr_src(op.imm) {
                    self.a.mov_rr(true, T3, g(op.r1));
                } else {
                    self.a.movz(true, T3, 0, 0);
                }
                self.a.mov_rr(true, T0, XCPU);
                self.a.ldr(64, T1, XCPU, OFF_AVX512_STATE);
                self.a.mov_imm(true, T2, op.imm);
                self.a.ldr(64, XA, XCPU, OFF_AVX512_HELPER);
                self.avx512_tramp_calls.push(self.a.bl());
                // Helper may have modified any `ymm_hi[0..16]` and `xmm[0..16]`.
                self.ymm_clean = 0;
                self.xmm_hi32_zero = 0;
                self.xmm_hi64_zero = 0;
                if has_mem {
                    let se = self.side_exit_here(k);
                    let fail = self.a.cbz(true, T0);
                    self.bind_side_exit(se, fail);
                }
            }
        }
    }

    /// Emit the shared block-local trampoline for `avx512_exec_helper` once per block if needed.
    ///
    /// ABI: `(x0 = cpu, x1 = avx512_state, x2 = meta, x3 = addr)`, target fn in `XA` (`x16`).
    /// Preserves all JIT pinned GPRs (`x7..x15`, `x19..x28`, `x30`), guest `NZCV`, and host `FPCR`;
    /// spills/reloads pinned `v8..v15` (`ymm_hi[0..7]`) and `v16..v31` (`xmm[0..15]`) with full
    /// `XBUD` bit-0 synchronization from `Cpu::jx.ymm_dirty`; returns helper status (`0`/`1`) in `x0`.
    pub(super) fn emit_avx512_trampoline(&mut self) {
        if self.avx512_tramp_calls.is_empty() {
            return;
        }
        let tramp_pos = self.a.pos;
        let mut calls = core::mem::take(&mut self.avx512_tramp_calls);
        for &site in &calls {
            self.a.patch(site, tramp_pos);
        }
        calls.clear();
        self.avx512_tramp_calls = calls;

        self.a.addsub_ri(true, true, false, 31, 31, 96, false);
        self.a.stp_x(7, 8, 31, 0);
        self.a.stp_x(9, 10, 31, 16);
        self.a.stp_x(11, 12, 31, 32);
        self.a.stp_x(13, 14, 31, 48);
        self.a.stp_x(15, 30, 31, 64);
        self.a.mrs_nzcv(XS);
        self.a.str(64, XS, 31, 80);
        if self.xpin {
            // Unconditionally spill pinned `v8..v15` (`ymm_hi[0..7]`) because `clear_ymm_hi`
            // zeroes `v8..v15` in registers without touching `Cpu::ymm_hi[0..7]` in memory when
            // `XBUD` bit 0 drops to 0.
            for i in 0..4u32 {
                self.a.stp_q(8 + 2 * i, 9 + 2 * i, XCPU, (OFF_YMM_HI + 32 * i) as i32);
            }
            self.a.bl_to(self.spill_xmm);
        }
        self.a.call_with_host_fpcr(88);
        // Reload `XCPU` and `XBUD`, sync `XBUD` bit 0 from `Cpu::jx.ymm_dirty`, write `XBUD`
        // back to the stack slot, and reload pinned vectors when `xpin` is enabled.
        self.a.ldr(64, XCPU, 31, 64);
        self.a.ldr(64, XBUD, 31, 8);
        self.a.ldr(16, XS, XCPU, OFF_YMM_DIRTY);
        self.a.logic_ri(true, 0, XBUD, XBUD, enc_logic_imm(!1u64, true).unwrap());
        self.a.addsub_ri(false, true, true, ZR, XS, 0, false);
        self.a.cset(XS, NE);
        self.a.logic_rr(true, 1, XBUD, XBUD, XS, 0, 0);
        self.a.str(64, XBUD, 31, 8);
        if self.xpin {
            self.a.bl_to(self.reload_xmm);
        }
        self.a.ldr(64, XS, 31, 80);
        self.a.msr_nzcv(XS);
        self.a.ldp_x(7, 8, 31, 0);
        self.a.ldp_x(9, 10, 31, 16);
        self.a.ldp_x(11, 12, 31, 32);
        self.a.ldp_x(13, 14, 31, 48);
        self.a.ldp_x(15, 30, 31, 64);
        self.a.addsub_ri(true, false, false, 31, 31, 96, false);
        self.a.ret();
    }
}
