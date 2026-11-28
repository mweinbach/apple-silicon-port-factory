//! Architectural AVX-512 extended register file (`ZMM0..31` upper/extended halves + opmask
//! `k0..k7`), AMD XOP 128-bit vector rotate (`vprotd`/`vprotq`), and shared decoder/executor
//! used identically by the Generic interpreter, FastOp interpreter (`K_AVX512`), and ARM64
//! JIT/AOT trampoline helper (zero runtime relocations).
//!
//! # Register-file aliasing invariant
//! - `zmm0..zmm15` bits `[127:0]` live in [`Cpu::xmm`] and bits `[255:128]` live in
//!   [`Cpu::ymm_hi`], so legacy SSE, VEX, XOP, and EVEX share one canonical register file
//!   for `xmm0..15` / `ymm0..15`.
//! - `zmm0..zmm15` bits `[511:256]` live in [`Avx512State::zmm_hi`].
//! - Full 512-bit `zmm16..zmm31` live in [`Avx512State::zmm_ext`].
//! - Opmask registers `k0..k7` live in [`Avx512State::k`].

use super::{mem, regfile_ext::is_valid_guest_range, Cpu};
use core::cell::UnsafeCell;
use core::mem::offset_of;
use core::sync::atomic::{fence, Ordering};
use iced_x86::{EncodingKind, Instruction, Mnemonic, OpKind, Register};

/// Per-thread extended AVX-512 register file (`#[repr(C, align(16))]` for direct ARM64 access).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(C, align(16))]
pub struct Avx512State {
    /// Upper 256 bits `[511:256]` of `zmm0..zmm15` (`[0]` = `[383:256]`, `[1]` = `[511:384]`).
    pub zmm_hi: [[u128; 2]; 16],
    /// Full 512 bits of `zmm16..zmm31` (`[0..4]` = 4 × 128-bit lanes).
    pub zmm_ext: [[u128; 4]; 16],
    /// Architectural 64-bit opmask registers `k0..k7`.
    pub k: [u64; 8],
}

impl Default for Avx512State {
    fn default() -> Self {
        Self {
            zmm_hi: [[0; 2]; 16],
            zmm_ext: [[0; 4]; 16],
            k: [0; 8],
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(super) const OFF_AVX512_ZMM_HI: u32 = offset_of!(Avx512State, zmm_hi) as u32;
#[cfg(target_arch = "aarch64")]
pub(super) const OFF_AVX512_ZMM_EXT: u32 = offset_of!(Avx512State, zmm_ext) as u32;
#[cfg(target_arch = "aarch64")]
pub(super) const OFF_AVX512_K: u32 = offset_of!(Avx512State, k) as u32;

#[cfg(target_arch = "aarch64")]
const _: () = assert!(
    OFF_AVX512_ZMM_HI == 0
        && OFF_AVX512_ZMM_HI + 15 * 32 + 16 <= 504
        && OFF_AVX512_ZMM_EXT % 16 == 0
        && OFF_AVX512_ZMM_EXT + 15 * 64 < 8 * 4096
        && OFF_AVX512_K % 8 == 0
        && OFF_AVX512_K + 7 * 8 < 2 * 4096
);

std::thread_local! {
    static TLS_AVX512: UnsafeCell<Avx512State> = const {
        UnsafeCell::new(Avx512State {
            zmm_hi: [[0; 2]; 16],
            zmm_ext: [[0; 4]; 16],
            k: [0; 8],
        })
    };
}

/// Raw pointer to the current thread's [`Avx512State`] (stored in `Cpu::jx.avx512_state`).
#[cfg(target_arch = "aarch64")]
#[inline]
pub(super) fn avx512_state_ptr() -> usize {
    TLS_AVX512.with(|c| c.get() as usize)
}

#[inline]
pub(super) fn with_avx512_mut<R>(f: impl FnOnce(&mut Avx512State) -> R) -> R {
    TLS_AVX512.with(|c| f(unsafe { &mut *c.get() }))
}

/// Reset this thread's [`Avx512State`] to all zeros.
#[cfg(test)]
pub fn avx512_reset() {
    with_avx512_mut(|st| *st = Avx512State::default());
}

/// Snapshot this thread's [`Avx512State`].
#[cfg(target_arch = "aarch64")]
pub fn avx512_snapshot() -> Avx512State {
    TLS_AVX512.with(|c| unsafe { *c.get() })
}

/// Restore this thread's [`Avx512State`] from a prior snapshot.
#[cfg(target_arch = "aarch64")]
pub fn avx512_restore(st: Avx512State) {
    with_avx512_mut(|cur| *cur = st);
}

// =================================================================================================
// Sub-op codes (`FastOp::x & 0x3F` and `meta[5:0]`; fits in 6 bits: 0..=42)
// =================================================================================================

pub(in crate::emu) const AVX512_KMOVW_KK: u8 = 0;
pub(in crate::emu) const AVX512_KMOVW_KR: u8 = 1;
pub(in crate::emu) const AVX512_KMOVW_RK: u8 = 2;
pub(in crate::emu) const AVX512_KMOVW_KM: u8 = 3;
pub(in crate::emu) const AVX512_KMOVW_MK: u8 = 4;
pub(in crate::emu) const AVX512_XOP_VPROTD_IMM: u8 = 5;
pub(in crate::emu) const AVX512_XOP_VPROTQ_IMM: u8 = 6;
pub(in crate::emu) const AVX512_XOP_VPROTD_VAR: u8 = 7;
pub(in crate::emu) const AVX512_XOP_VPROTQ_VAR: u8 = 8;
pub(in crate::emu) const AVX512_VPMULLQ: u8 = 9;
pub(in crate::emu) const AVX512_VPROLD: u8 = 10;
pub(in crate::emu) const AVX512_VPXORD: u8 = 11;
pub(in crate::emu) const AVX512_VPANDQ: u8 = 12;
pub(in crate::emu) const AVX512_VPORQ: u8 = 13;
pub(in crate::emu) const AVX512_VMOVD32_LOAD: u8 = 14;
pub(in crate::emu) const AVX512_VMOVD32_STORE: u8 = 15;
pub(in crate::emu) const AVX512_VMOVD64_LOAD: u8 = 16;
pub(in crate::emu) const AVX512_VMOVD64_STORE: u8 = 17;
pub(in crate::emu) const AVX512_VSHUFI32X4: u8 = 18;
pub(in crate::emu) const AVX512_VEXTRACTI32X4: u8 = 19;
pub(in crate::emu) const AVX512_VEXTRACTI64X4: u8 = 20;
pub(in crate::emu) const AVX512_VBROADCASTI32X4: u8 = 21;
// EVEX forms of integer SIMD ops shared with VEX/SSE mnemonics:
pub(in crate::emu) const AVX512_VPADDQ: u8 = 22;
pub(in crate::emu) const AVX512_VPADDD: u8 = 23;
pub(in crate::emu) const AVX512_VPMULUDQ: u8 = 24;
pub(in crate::emu) const AVX512_VPSRLQ_I: u8 = 25;
pub(in crate::emu) const AVX512_VPSLLQ_I: u8 = 26;
pub(in crate::emu) const AVX512_VPSLLD_I: u8 = 27;
pub(in crate::emu) const AVX512_VPSRLD_I: u8 = 28;
pub(in crate::emu) const AVX512_VPSRLVQ: u8 = 29;
pub(in crate::emu) const AVX512_VPSLLVQ: u8 = 30;
pub(in crate::emu) const AVX512_VPSRLDQ_I: u8 = 31;
pub(in crate::emu) const AVX512_VPSHUFD: u8 = 32;
pub(in crate::emu) const AVX512_VPERMQ_I: u8 = 33;
pub(in crate::emu) const AVX512_VPERMD: u8 = 34;
pub(in crate::emu) const AVX512_VPUNPCKLQDQ: u8 = 35;
pub(in crate::emu) const AVX512_VPUNPCKHQDQ: u8 = 36;
pub(in crate::emu) const AVX512_VPUNPCKLDQ: u8 = 37;
pub(in crate::emu) const AVX512_VPUNPCKHDQ: u8 = 38;
pub(in crate::emu) const AVX512_VPBROADCASTQ: u8 = 39;
pub(in crate::emu) const AVX512_VPBROADCASTD: u8 = 40;
pub(in crate::emu) const AVX512_VMOVQ_LOAD: u8 = 41;
pub(in crate::emu) const AVX512_VMOVQ_STORE: u8 = 42;
pub(in crate::emu) const AVX512_VMOVQ_GX: u8 = 43;
pub(in crate::emu) const AVX512_VPXORQ: u8 = 44;
pub(in crate::emu) const AVX512_VPMINSQ: u8 = 45;
pub(in crate::emu) const AVX512_VPMADD52LUQ: u8 = 46;
pub(in crate::emu) const AVX512_VPMADD52HUQ: u8 = 47;
pub(in crate::emu) const AVX512_VSHUFI64X2: u8 = 48;

/// Decoded metadata for one XOP / AVX-512 instruction.
#[derive(Clone, Copy, Debug)]
pub(super) struct DecodedAvx512 {
    pub sub: u8,
    /// Primary destination register index (0..31 vector, 0..7 opmask, or 0..15 GPR).
    pub r0: u8,
    /// Primary source register index (0..31 vector, 0..7 opmask, or 0..15 GPR).
    pub r1: u8,
    /// True if the instruction has a guest memory operand.
    pub has_mem: bool,
    /// Packed 64-bit descriptor passed in `FastOp::imm` and to `avx512_exec_helper`.
    pub meta: u64,
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
const fn pack_meta(
    sub: u8,
    vl: u8,
    dst: u8,
    src1: u8,
    src2: u8,
    kreg: u8,
    zeroing: bool,
    has_mem: bool,
    broadcast: bool,
    mem_is_op1: bool,
    is_store: bool,
    gpr_src: bool,
    imm8: u8,
) -> u64 {
    (sub as u64 & 0x3F)
        | ((vl as u64 & 3) << 6)
        | ((dst as u64 & 31) << 8)
        | ((src1 as u64 & 31) << 13)
        | ((src2 as u64 & 31) << 18)
        | ((kreg as u64 & 7) << 23)
        | ((zeroing as u64) << 26)
        | ((has_mem as u64) << 27)
        | ((broadcast as u64) << 28)
        | ((mem_is_op1 as u64) << 29)
        | ((imm8 as u64) << 32)
        | ((is_store as u64) << 40)
        | ((gpr_src as u64) << 41)
}

#[inline(always)]
pub(super) const fn meta_sub(meta: u64) -> u8 {
    (meta & 0x3F) as u8
}
#[inline(always)]
const fn meta_vl(meta: u64) -> u8 {
    ((meta >> 6) & 3) as u8
}
#[inline(always)]
const fn meta_dst(meta: u64) -> u8 {
    ((meta >> 8) & 31) as u8
}
#[inline(always)]
const fn meta_src1(meta: u64) -> u8 {
    ((meta >> 13) & 31) as u8
}
#[inline(always)]
const fn meta_src2(meta: u64) -> u8 {
    ((meta >> 18) & 31) as u8
}
#[inline(always)]
const fn meta_kreg(meta: u64) -> u8 {
    ((meta >> 23) & 7) as u8
}
#[inline(always)]
const fn meta_zeroing(meta: u64) -> bool {
    ((meta >> 26) & 1) != 0
}
#[inline(always)]
pub(super) const fn meta_has_mem(meta: u64) -> bool {
    ((meta >> 27) & 1) != 0
}
#[inline(always)]
const fn meta_broadcast(meta: u64) -> bool {
    ((meta >> 28) & 1) != 0
}
#[inline(always)]
const fn meta_mem_is_op1(meta: u64) -> bool {
    ((meta >> 29) & 1) != 0
}
#[inline(always)]
pub(super) const fn meta_imm8(meta: u64) -> u8 {
    ((meta >> 32) & 0xFF) as u8
}
#[inline(always)]
const fn meta_is_store(meta: u64) -> bool {
    ((meta >> 40) & 1) != 0
}
/// True when the helper receives a live guest GPR value (`r1`) in its 4th argument `addr_or_gpr`
/// instead of a guest memory address (e.g. `EVEX vpbroadcastq zmm, r64`, `vpbroadcastd zmm, r32`,
/// `vmovq xmm, r64`).
#[inline(always)]
pub(super) const fn meta_gpr_src(meta: u64) -> bool {
    ((meta >> 41) & 1) != 0
}

#[inline(always)]
fn vec_reg_vl(r: Register) -> Option<(u8, u8)> {
    if r.is_xmm() {
        Some((r.number() as u8, 0))
    } else if r.is_ymm() {
        Some((r.number() as u8, 1))
    } else if r.is_zmm() {
        Some((r.number() as u8, 2))
    } else {
        None
    }
}

#[inline(always)]
fn k_reg_idx(r: Register) -> Option<u8> {
    if r.is_k() {
        Some(r.number() as u8)
    } else {
        None
    }
}

#[inline(always)]
fn gpr_idx_bits(r: Register, want_bits: u32) -> Option<u8> {
    let (idx, bits, hi) = Cpu::reg_idx(r)?;
    if bits == want_bits && !hi {
        Some(idx as u8)
    } else {
        None
    }
}

#[inline(always)]
fn evex_kreg(ins: &Instruction) -> u8 {
    let m = ins.op_mask();
    if m.is_k() {
        m.number() as u8
    } else {
        0
    }
}

/// Decode one of the supported AMD XOP or AVX-512F/VL/DQ/opmask instructions.
pub(super) fn decode_avx512_or_xop(ins: &Instruction) -> Option<DecodedAvx512> {
    use Mnemonic as M;
    let mn = ins.mnemonic();
    let n = ins.op_count();
    let k0 = if n > 0 { ins.op_kind(0) } else { OpKind::Register };
    let k1 = if n > 1 { ins.op_kind(1) } else { OpKind::Register };
    let k2 = if n > 2 { ins.op_kind(2) } else { OpKind::Register };

    match mn {
        M::Kmovw => {
            if n != 2 {
                return None;
            }
            match (k0, k1) {
                (OpKind::Register, OpKind::Register) => {
                    if let (Some(d), Some(s)) = (k_reg_idx(ins.op_register(0)), k_reg_idx(ins.op_register(1))) {
                        return Some(DecodedAvx512 {
                            sub: AVX512_KMOVW_KK,
                            r0: d,
                            r1: s,
                            has_mem: false,
                            meta: pack_meta(AVX512_KMOVW_KK, 0, d, s, 0, 0, false, false, false, false, false, false, 0),
                        });
                    }
                    if let (Some(d), Some(s)) = (k_reg_idx(ins.op_register(0)), gpr_idx_bits(ins.op_register(1), 32)) {
                        return Some(DecodedAvx512 {
                            sub: AVX512_KMOVW_KR,
                            r0: d,
                            r1: s,
                            has_mem: false,
                            meta: pack_meta(AVX512_KMOVW_KR, 0, d, s, 0, 0, false, false, false, false, false, false, 0),
                        });
                    }
                    if let (Some(d), Some(s)) = (gpr_idx_bits(ins.op_register(0), 32), k_reg_idx(ins.op_register(1))) {
                        return Some(DecodedAvx512 {
                            sub: AVX512_KMOVW_RK,
                            r0: d,
                            r1: s,
                            has_mem: false,
                            meta: pack_meta(AVX512_KMOVW_RK, 0, d, s, 0, 0, false, false, false, false, false, false, 0),
                        });
                    }
                    None
                }
                (OpKind::Register, OpKind::Memory) => {
                    let d = k_reg_idx(ins.op_register(0))?;
                    if ins.memory_size().size() != 2 {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub: AVX512_KMOVW_KM,
                        r0: d,
                        r1: 0,
                        has_mem: true,
                        meta: pack_meta(AVX512_KMOVW_KM, 0, d, 0, 0, 0, false, true, false, false, false, false, 0),
                    })
                }
                (OpKind::Memory, OpKind::Register) => {
                    let s = k_reg_idx(ins.op_register(1))?;
                    if ins.memory_size().size() != 2 {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub: AVX512_KMOVW_MK,
                        r0: 0,
                        r1: s,
                        has_mem: true,
                        meta: pack_meta(AVX512_KMOVW_MK, 0, 0, s, 0, 0, false, true, false, false, true, false, 0),
                    })
                }
                _ => None,
            }
        }
        M::Vprotd | M::Vprotq => {
            if ins.encoding() != EncodingKind::XOP || n != 3 || k0 != OpKind::Register {
                return None;
            }
            let (dst, vl) = vec_reg_vl(ins.op_register(0))?;
            if vl != 0 || dst >= 16 {
                return None;
            }
            let is_q = mn == M::Vprotq;
            if k2 == OpKind::Immediate8 {
                let imm8 = ins.immediate8();
                let sub = if is_q { AVX512_XOP_VPROTQ_IMM } else { AVX512_XOP_VPROTD_IMM };
                match k1 {
                    OpKind::Register => {
                        let (s1, vl1) = vec_reg_vl(ins.op_register(1))?;
                        if vl1 != 0 || s1 >= 16 {
                            return None;
                        }
                        Some(DecodedAvx512 {
                            sub,
                            r0: dst,
                            r1: s1,
                            has_mem: false,
                            meta: pack_meta(sub, 0, dst, s1, 0, 0, false, false, false, false, false, false, imm8),
                        })
                    }
                    OpKind::Memory => {
                        if ins.memory_size().size() != 16 {
                            return None;
                        }
                        Some(DecodedAvx512 {
                            sub,
                            r0: dst,
                            r1: 0,
                            has_mem: true,
                            meta: pack_meta(sub, 0, dst, 0, 0, 0, false, true, false, true, false, false, imm8),
                        })
                    }
                    _ => None,
                }
            } else {
                let sub = if is_q { AVX512_XOP_VPROTQ_VAR } else { AVX512_XOP_VPROTD_VAR };
                match (k1, k2) {
                    (OpKind::Register, OpKind::Register) => {
                        let (s1, vl1) = vec_reg_vl(ins.op_register(1))?;
                        let (s2, vl2) = vec_reg_vl(ins.op_register(2))?;
                        if vl1 != 0 || vl2 != 0 || s1 >= 16 || s2 >= 16 {
                            return None;
                        }
                        Some(DecodedAvx512 {
                            sub,
                            r0: dst,
                            r1: s1,
                            has_mem: false,
                            meta: pack_meta(sub, 0, dst, s1, s2, 0, false, false, false, false, false, false, 0),
                        })
                    }
                    (OpKind::Memory, OpKind::Register) => {
                        let (s2, vl2) = vec_reg_vl(ins.op_register(2))?;
                        if vl2 != 0 || s2 >= 16 || ins.memory_size().size() != 16 {
                            return None;
                        }
                        Some(DecodedAvx512 {
                            sub,
                            r0: dst,
                            r1: 0,
                            has_mem: true,
                            meta: pack_meta(sub, 0, dst, 0, s2, 0, false, true, false, true, false, false, 0),
                        })
                    }
                    (OpKind::Register, OpKind::Memory) => {
                        let (s1, vl1) = vec_reg_vl(ins.op_register(1))?;
                        if vl1 != 0 || s1 >= 16 || ins.memory_size().size() != 16 {
                            return None;
                        }
                        Some(DecodedAvx512 {
                            sub,
                            r0: dst,
                            r1: s1,
                            has_mem: true,
                            meta: pack_meta(sub, 0, dst, s1, 0, 0, false, true, false, false, false, false, 0),
                        })
                    }
                    _ => None,
                }
            }
        }
        M::Vpmullq
        | M::Vpxord
        | M::Vpxorq
        | M::Vpandq
        | M::Vporq
        | M::Vpminsq
        | M::Vpmadd52luq
        | M::Vpmadd52huq
        | M::Vpaddq
        | M::Vpaddd
        | M::Vpmuludq
        | M::Vpsrlvq
        | M::Vpsllvq
        | M::Vpermd
        | M::Vpunpcklqdq
        | M::Vpunpckhqdq
        | M::Vpunpckldq
        | M::Vpunpckhdq => {
            if ins.encoding() != EncodingKind::EVEX || n != 3 || k0 != OpKind::Register || k1 != OpKind::Register {
                return None;
            }
            let (dst, vl) = vec_reg_vl(ins.op_register(0))?;
            let (s1, vl1) = vec_reg_vl(ins.op_register(1))?;
            if vl1 != vl {
                return None;
            }
            if mn == M::Vpermd && vl == 0 {
                return None;
            }
            let (sub, elem_bytes) = match mn {
                M::Vpmullq => (AVX512_VPMULLQ, 8usize),
                M::Vpxord => (AVX512_VPXORD, 4usize),
                M::Vpxorq => (AVX512_VPXORQ, 8usize),
                M::Vpandq => (AVX512_VPANDQ, 8usize),
                M::Vporq => (AVX512_VPORQ, 8usize),
                M::Vpminsq => (AVX512_VPMINSQ, 8usize),
                M::Vpmadd52luq => (AVX512_VPMADD52LUQ, 8usize),
                M::Vpmadd52huq => (AVX512_VPMADD52HUQ, 8usize),
                M::Vpaddq => (AVX512_VPADDQ, 8usize),
                M::Vpaddd => (AVX512_VPADDD, 4usize),
                M::Vpmuludq => (AVX512_VPMULUDQ, 8usize),
                M::Vpsrlvq => (AVX512_VPSRLVQ, 8usize),
                M::Vpsllvq => (AVX512_VPSLLVQ, 8usize),
                M::Vpermd => (AVX512_VPERMD, 4usize),
                M::Vpunpcklqdq => (AVX512_VPUNPCKLQDQ, 8usize),
                M::Vpunpckhqdq => (AVX512_VPUNPCKHQDQ, 8usize),
                M::Vpunpckldq => (AVX512_VPUNPCKLDQ, 4usize),
                _ => (AVX512_VPUNPCKHDQ, 4usize),
            };
            let kreg = evex_kreg(ins);
            let zeroing = ins.zeroing_masking();
            if kreg == 0 && zeroing {
                return None;
            }
            match k2 {
                OpKind::Register => {
                    let (s2, vl2) = vec_reg_vl(ins.op_register(2))?;
                    if vl2 != vl {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub,
                        r0: dst,
                        r1: s1,
                        has_mem: false,
                        meta: pack_meta(sub, vl, dst, s1, s2, kreg, zeroing, false, false, false, false, false, 0),
                    })
                }
                OpKind::Memory => {
                    let bcast = ins.is_broadcast();
                    let expect = if bcast { elem_bytes } else { 16usize << vl };
                    if ins.memory_size().size() != expect {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub,
                        r0: dst,
                        r1: s1,
                        has_mem: true,
                        meta: pack_meta(sub, vl, dst, s1, 0, kreg, zeroing, true, bcast, false, false, false, 0),
                    })
                }
                _ => None,
            }
        }
        M::Vprold | M::Vpsrlq | M::Vpsllq | M::Vpslld | M::Vpsrld | M::Vpshufd | M::Vpermq | M::Vpsrldq => {
            if ins.encoding() != EncodingKind::EVEX || n != 3 || k0 != OpKind::Register || k2 != OpKind::Immediate8 {
                return None;
            }
            let (dst, vl) = vec_reg_vl(ins.op_register(0))?;
            if mn == M::Vpermq && vl == 0 {
                return None;
            }
            let (sub, elem_bytes, allow_mask, allow_bcast) = match mn {
                M::Vprold => (AVX512_VPROLD, 4usize, true, true),
                M::Vpsrlq => (AVX512_VPSRLQ_I, 8usize, true, true),
                M::Vpsllq => (AVX512_VPSLLQ_I, 8usize, true, true),
                M::Vpslld => (AVX512_VPSLLD_I, 4usize, true, true),
                M::Vpsrld => (AVX512_VPSRLD_I, 4usize, true, true),
                M::Vpshufd => (AVX512_VPSHUFD, 4usize, true, true),
                M::Vpermq => (AVX512_VPERMQ_I, 8usize, true, true),
                _ => (AVX512_VPSRLDQ_I, 16usize, false, false),
            };
            let imm8 = ins.immediate8();
            let kreg = evex_kreg(ins);
            let zeroing = ins.zeroing_masking();
            if (!allow_mask && (kreg != 0 || zeroing)) || (kreg == 0 && zeroing) {
                return None;
            }
            match k1 {
                OpKind::Register => {
                    let (s1, vl1) = vec_reg_vl(ins.op_register(1))?;
                    if vl1 != vl {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub,
                        r0: dst,
                        r1: s1,
                        has_mem: false,
                        meta: pack_meta(sub, vl, dst, s1, 0, kreg, zeroing, false, false, false, false, false, imm8),
                    })
                }
                OpKind::Memory => {
                    let bcast = ins.is_broadcast();
                    if bcast && !allow_bcast {
                        return None;
                    }
                    let expect = if bcast { elem_bytes } else { 16usize << vl };
                    if ins.memory_size().size() != expect {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub,
                        r0: dst,
                        r1: 0,
                        has_mem: true,
                        meta: pack_meta(sub, vl, dst, 0, 0, kreg, zeroing, true, bcast, true, false, false, imm8),
                    })
                }
                _ => None,
            }
        }
        M::Vmovdqa32 | M::Vmovdqu32 | M::Vmovdqa64 | M::Vmovdqu64 => {
            if ins.encoding() != EncodingKind::EVEX || n != 2 || ins.is_broadcast() {
                return None;
            }
            let is64 = matches!(mn, M::Vmovdqa64 | M::Vmovdqu64);
            let kreg = evex_kreg(ins);
            let zeroing = ins.zeroing_masking();
            if kreg == 0 && zeroing {
                return None;
            }
            match (k0, k1) {
                (OpKind::Register, OpKind::Register) => {
                    let (dst, vl) = vec_reg_vl(ins.op_register(0))?;
                    let (s1, vl1) = vec_reg_vl(ins.op_register(1))?;
                    if vl1 != vl {
                        return None;
                    }
                    let sub = if is64 { AVX512_VMOVD64_LOAD } else { AVX512_VMOVD32_LOAD };
                    Some(DecodedAvx512 {
                        sub,
                        r0: dst,
                        r1: s1,
                        has_mem: false,
                        meta: pack_meta(sub, vl, dst, s1, 0, kreg, zeroing, false, false, false, false, false, 0),
                    })
                }
                (OpKind::Register, OpKind::Memory) => {
                    let (dst, vl) = vec_reg_vl(ins.op_register(0))?;
                    if ins.memory_size().size() != (16usize << vl) {
                        return None;
                    }
                    let sub = if is64 { AVX512_VMOVD64_LOAD } else { AVX512_VMOVD32_LOAD };
                    Some(DecodedAvx512 {
                        sub,
                        r0: dst,
                        r1: 0,
                        has_mem: true,
                        meta: pack_meta(sub, vl, dst, 0, 0, kreg, zeroing, true, false, false, false, false, 0),
                    })
                }
                (OpKind::Memory, OpKind::Register) => {
                    if zeroing {
                        return None;
                    }
                    let (s1, vl) = vec_reg_vl(ins.op_register(1))?;
                    if ins.memory_size().size() != (16usize << vl) {
                        return None;
                    }
                    let sub = if is64 { AVX512_VMOVD64_STORE } else { AVX512_VMOVD32_STORE };
                    Some(DecodedAvx512 {
                        sub,
                        r0: 0,
                        r1: s1,
                        has_mem: true,
                        meta: pack_meta(sub, vl, 0, s1, 0, kreg, false, true, false, false, true, false, 0),
                    })
                }
                _ => None,
            }
        }
        M::Vshufi32x4 | M::Vshufi64x2 => {
            if ins.encoding() != EncodingKind::EVEX
                || n != 4
                || k0 != OpKind::Register
                || k1 != OpKind::Register
                || ins.op_kind(3) != OpKind::Immediate8
            {
                return None;
            }
            let (dst, vl) = vec_reg_vl(ins.op_register(0))?;
            let (s1, vl1) = vec_reg_vl(ins.op_register(1))?;
            if (vl != 1 && vl != 2) || vl1 != vl {
                return None;
            }
            let is64 = mn == M::Vshufi64x2;
            let sub = if is64 { AVX512_VSHUFI64X2 } else { AVX512_VSHUFI32X4 };
            let imm8 = ins.immediate8();
            let kreg = evex_kreg(ins);
            let zeroing = ins.zeroing_masking();
            if kreg == 0 && zeroing {
                return None;
            }
            match k2 {
                OpKind::Register => {
                    let (s2, vl2) = vec_reg_vl(ins.op_register(2))?;
                    if vl2 != vl {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub,
                        r0: dst,
                        r1: s1,
                        has_mem: false,
                        meta: pack_meta(sub, vl, dst, s1, s2, kreg, zeroing, false, false, false, false, false, imm8),
                    })
                }
                OpKind::Memory => {
                    let bcast = ins.is_broadcast();
                    let expect = if bcast { if is64 { 8usize } else { 4usize } } else { 16usize << vl };
                    if ins.memory_size().size() != expect {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub,
                        r0: dst,
                        r1: s1,
                        has_mem: true,
                        meta: pack_meta(sub, vl, dst, s1, 0, kreg, zeroing, true, bcast, false, false, false, imm8),
                    })
                }
                _ => None,
            }
        }
        M::Vextracti32x4 => {
            if ins.encoding() != EncodingKind::EVEX || n != 3 || k1 != OpKind::Register || k2 != OpKind::Immediate8 {
                return None;
            }
            let (s1, src_vl) = vec_reg_vl(ins.op_register(1))?;
            if src_vl != 1 && src_vl != 2 {
                return None;
            }
            let imm8 = ins.immediate8();
            let kreg = evex_kreg(ins);
            let zeroing = ins.zeroing_masking();
            if kreg == 0 && zeroing {
                return None;
            }
            match k0 {
                OpKind::Register => {
                    let (dst, dst_vl) = vec_reg_vl(ins.op_register(0))?;
                    if dst_vl != 0 {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub: AVX512_VEXTRACTI32X4,
                        r0: dst,
                        r1: s1,
                        has_mem: false,
                        meta: pack_meta(AVX512_VEXTRACTI32X4, src_vl, dst, s1, 0, kreg, zeroing, false, false, false, false, false, imm8),
                    })
                }
                OpKind::Memory => {
                    if zeroing || ins.memory_size().size() != 16 {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub: AVX512_VEXTRACTI32X4,
                        r0: 0,
                        r1: s1,
                        has_mem: true,
                        meta: pack_meta(AVX512_VEXTRACTI32X4, src_vl, 0, s1, 0, kreg, false, true, false, false, true, false, imm8),
                    })
                }
                _ => None,
            }
        }
        M::Vextracti64x4 => {
            if ins.encoding() != EncodingKind::EVEX || n != 3 || k1 != OpKind::Register || k2 != OpKind::Immediate8 {
                return None;
            }
            let (s1, src_vl) = vec_reg_vl(ins.op_register(1))?;
            if src_vl != 2 {
                return None;
            }
            let imm8 = ins.immediate8();
            let kreg = evex_kreg(ins);
            let zeroing = ins.zeroing_masking();
            if kreg == 0 && zeroing {
                return None;
            }
            match k0 {
                OpKind::Register => {
                    let (dst, dst_vl) = vec_reg_vl(ins.op_register(0))?;
                    if dst_vl != 1 {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub: AVX512_VEXTRACTI64X4,
                        r0: dst,
                        r1: s1,
                        has_mem: false,
                        meta: pack_meta(AVX512_VEXTRACTI64X4, 2, dst, s1, 0, kreg, zeroing, false, false, false, false, false, imm8),
                    })
                }
                OpKind::Memory => {
                    if zeroing || ins.memory_size().size() != 32 {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub: AVX512_VEXTRACTI64X4,
                        r0: 0,
                        r1: s1,
                        has_mem: true,
                        meta: pack_meta(AVX512_VEXTRACTI64X4, 2, 0, s1, 0, kreg, false, true, false, false, true, false, imm8),
                    })
                }
                _ => None,
            }
        }
        M::Vbroadcasti32x4 => {
            if ins.encoding() != EncodingKind::EVEX
                || n != 2
                || k0 != OpKind::Register
                || k1 != OpKind::Memory
                || ins.is_broadcast()
                || ins.memory_size().size() != 16
            {
                return None;
            }
            let (dst, vl) = vec_reg_vl(ins.op_register(0))?;
            if vl != 1 && vl != 2 {
                return None;
            }
            let kreg = evex_kreg(ins);
            let zeroing = ins.zeroing_masking();
            if kreg == 0 && zeroing {
                return None;
            }
            Some(DecodedAvx512 {
                sub: AVX512_VBROADCASTI32X4,
                r0: dst,
                r1: 0,
                has_mem: true,
                meta: pack_meta(AVX512_VBROADCASTI32X4, vl, dst, 0, 0, kreg, zeroing, true, false, false, false, false, 0),
            })
        }
        M::Vpbroadcastq | M::Vpbroadcastd => {
            if ins.encoding() != EncodingKind::EVEX || n != 2 || k0 != OpKind::Register || ins.is_broadcast() {
                return None;
            }
            let (dst, vl) = vec_reg_vl(ins.op_register(0))?;
            let is_q = mn == M::Vpbroadcastq;
            let sub = if is_q { AVX512_VPBROADCASTQ } else { AVX512_VPBROADCASTD };
            let elem_bytes = if is_q { 8usize } else { 4usize };
            let kreg = evex_kreg(ins);
            let zeroing = ins.zeroing_masking();
            if kreg == 0 && zeroing {
                return None;
            }
            match k1 {
                OpKind::Register => {
                    if let Some((s1, svl)) = vec_reg_vl(ins.op_register(1)) {
                        if svl != 0 {
                            return None;
                        }
                        Some(DecodedAvx512 {
                            sub,
                            r0: dst,
                            r1: s1,
                            has_mem: false,
                            meta: pack_meta(sub, vl, dst, s1, 0, kreg, zeroing, false, false, false, false, false, 0),
                        })
                    } else if let Some(gr) = gpr_idx_bits(ins.op_register(1), if is_q { 64 } else { 32 }) {
                        Some(DecodedAvx512 {
                            sub,
                            r0: dst,
                            r1: gr,
                            has_mem: false,
                            meta: pack_meta(sub, vl, dst, gr, 0, kreg, zeroing, false, false, false, false, true, 0),
                        })
                    } else {
                        None
                    }
                }
                OpKind::Memory => {
                    if ins.memory_size().size() != elem_bytes {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub,
                        r0: dst,
                        r1: 0,
                        has_mem: true,
                        meta: pack_meta(sub, vl, dst, 0, 0, kreg, zeroing, true, false, false, false, false, 0),
                    })
                }
                _ => None,
            }
        }
        M::Vmovq => {
            if ins.encoding() != EncodingKind::EVEX
                || n != 2
                || ins.is_broadcast()
                || evex_kreg(ins) != 0
                || ins.zeroing_masking()
            {
                return None;
            }
            match (k0, k1) {
                (OpKind::Register, OpKind::Register) => {
                    if let Some((dst, 0)) = vec_reg_vl(ins.op_register(0)) {
                        if let Some((s1, 0)) = vec_reg_vl(ins.op_register(1)) {
                            return Some(DecodedAvx512 {
                                sub: AVX512_VMOVQ_LOAD,
                                r0: dst,
                                r1: s1,
                                has_mem: false,
                                meta: pack_meta(AVX512_VMOVQ_LOAD, 0, dst, s1, 0, 0, false, false, false, false, false, false, 0),
                            });
                        }
                        if let Some(gr) = gpr_idx_bits(ins.op_register(1), 64) {
                            return Some(DecodedAvx512 {
                                sub: AVX512_VMOVQ_LOAD,
                                r0: dst,
                                r1: gr,
                                has_mem: false,
                                meta: pack_meta(AVX512_VMOVQ_LOAD, 0, dst, gr, 0, 0, false, false, false, false, false, true, 0),
                            });
                        }
                    } else if let (Some(gr), Some((s1, 0))) =
                        (gpr_idx_bits(ins.op_register(0), 64), vec_reg_vl(ins.op_register(1)))
                    {
                        return Some(DecodedAvx512 {
                            sub: AVX512_VMOVQ_GX,
                            r0: gr,
                            r1: s1,
                            has_mem: false,
                            meta: pack_meta(AVX512_VMOVQ_GX, 0, gr, s1, 0, 0, false, false, false, false, false, false, 0),
                        });
                    }
                    None
                }
                (OpKind::Register, OpKind::Memory) => {
                    let (dst, 0) = vec_reg_vl(ins.op_register(0))? else {
                        return None;
                    };
                    if ins.memory_size().size() != 8 {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub: AVX512_VMOVQ_LOAD,
                        r0: dst,
                        r1: 0,
                        has_mem: true,
                        meta: pack_meta(AVX512_VMOVQ_LOAD, 0, dst, 0, 0, 0, false, true, false, false, false, false, 0),
                    })
                }
                (OpKind::Memory, OpKind::Register) => {
                    let (s1, 0) = vec_reg_vl(ins.op_register(1))? else {
                        return None;
                    };
                    if ins.memory_size().size() != 8 {
                        return None;
                    }
                    Some(DecodedAvx512 {
                        sub: AVX512_VMOVQ_STORE,
                        r0: 0,
                        r1: s1,
                        has_mem: true,
                        meta: pack_meta(AVX512_VMOVQ_STORE, 0, 0, s1, 0, 0, false, true, false, false, true, false, 0),
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

// =================================================================================================
// Canonical ZMM/dwords/qwords register helpers
// =================================================================================================

#[inline(always)]
fn read_zmm(cpu: &Cpu, st: &Avx512State, reg: u8) -> [u128; 4] {
    let r = (reg & 31) as usize;
    if r < 16 {
        [cpu.xmm[r], cpu.ymm_hi[r], st.zmm_hi[r][0], st.zmm_hi[r][1]]
    } else {
        st.zmm_ext[r - 16]
    }
}

#[inline(always)]
fn write_zmm_vl(cpu: &mut Cpu, st: &mut Avx512State, reg: u8, vl: u8, v: [u128; 4]) {
    let out = match vl {
        0 => [v[0], 0, 0, 0],
        1 => [v[0], v[1], 0, 0],
        _ => v,
    };
    let r = (reg & 31) as usize;
    if r < 16 {
        cpu.xmm[r] = out[0];
        if out[1] == 0 {
            cpu.clear_ymm_hi_reg(r);
        } else {
            cpu.set_ymm_hi(r, out[1]);
        }
        st.zmm_hi[r] = [out[2], out[3]];
    } else {
        st.zmm_ext[r - 16] = out;
    }
}

#[inline(always)]
fn zmm_to_u32(z: [u128; 4]) -> [u32; 16] {
    let mut out = [0u32; 16];
    for c in 0..4 {
        let v = z[c];
        out[4 * c] = v as u32;
        out[4 * c + 1] = (v >> 32) as u32;
        out[4 * c + 2] = (v >> 64) as u32;
        out[4 * c + 3] = (v >> 96) as u32;
    }
    out
}

#[inline(always)]
fn u32_to_zmm(lanes: [u32; 16]) -> [u128; 4] {
    let mut out = [0u128; 4];
    for c in 0..4 {
        out[c] = (lanes[4 * c] as u128)
            | ((lanes[4 * c + 1] as u128) << 32)
            | ((lanes[4 * c + 2] as u128) << 64)
            | ((lanes[4 * c + 3] as u128) << 96);
    }
    out
}

#[inline(always)]
fn zmm_to_u64(z: [u128; 4]) -> [u64; 8] {
    let mut out = [0u64; 8];
    for c in 0..4 {
        out[2 * c] = z[c] as u64;
        out[2 * c + 1] = (z[c] >> 64) as u64;
    }
    out
}

#[inline(always)]
fn u64_to_zmm(lanes: [u64; 8]) -> [u128; 4] {
    let mut out = [0u128; 4];
    for c in 0..4 {
        out[c] = (lanes[2 * c] as u128) | ((lanes[2 * c + 1] as u128) << 64);
    }
    out
}

// =================================================================================================
// Memory access backend (JIT two-phase validated vs interpreter Cpu::read_mem/write_mem)
// =================================================================================================

#[inline(always)]
unsafe fn load_u16(cpu: &mut Cpu, addr: u64, direct: bool) -> u16 {
    if direct {
        crate::exe::rd::<u16>(addr as usize)
    } else {
        cpu.read_mem(addr, 16) as u16
    }
}

#[inline(always)]
unsafe fn store_u16(cpu: &mut Cpu, addr: u64, val: u16, direct: bool) {
    if direct {
        crate::exe::wr::<u16>(addr as usize, val);
    } else {
        cpu.write_mem(addr, 16, u64::from(val));
    }
}

#[inline(always)]
unsafe fn load_u32(cpu: &mut Cpu, addr: u64, direct: bool) -> u32 {
    if direct {
        crate::exe::rd::<u32>(addr as usize)
    } else {
        cpu.read_mem(addr, 32) as u32
    }
}

#[inline(always)]
unsafe fn store_u32(cpu: &mut Cpu, addr: u64, val: u32, direct: bool) {
    if direct {
        crate::exe::wr::<u32>(addr as usize, val);
    } else {
        cpu.write_mem(addr, 32, u64::from(val));
    }
}

#[inline(always)]
unsafe fn load_u64(cpu: &mut Cpu, addr: u64, direct: bool) -> u64 {
    if direct {
        crate::exe::rd::<u64>(addr as usize)
    } else {
        cpu.read_mem(addr, 64)
    }
}

#[inline(always)]
unsafe fn store_u64(cpu: &mut Cpu, addr: u64, val: u64, direct: bool) {
    if direct {
        crate::exe::wr::<u64>(addr as usize, val);
    } else {
        cpu.write_mem(addr, 64, val);
    }
}

#[inline(always)]
fn fault_pending() -> bool {
    super::precise_faults() && super::FAULT_PENDING.with(|p| p.get().is_some())
}

/// Phase-1 address validation for JIT/AOT execution (`direct = true`): verifies every active
/// memory lane lies in `[0x1_0000, 2^47)` with strict AVX-512 fault suppression (inactive lanes
/// with `k[i] == 0` are never validated or accessed). Returns `false` if any active lane is out
/// of range, leaving registers and memory untouched so the JIT side-exits cleanly.
fn validate_active_mem(cpu: &Cpu, st: &Avx512State, meta: u64, addr: u64) -> bool {
    if !meta_has_mem(meta) {
        return true;
    }
    let sub = meta_sub(meta);
    let vl = meta_vl(meta);
    let src1 = meta_src1(meta);
    let kreg = meta_kreg(meta);
    let bcast = meta_broadcast(meta);
    let imm8 = meta_imm8(meta);
    let k = if kreg == 0 { u64::MAX } else { st.k[kreg as usize] };

    match sub {
        AVX512_KMOVW_KM | AVX512_KMOVW_MK => is_valid_guest_range(addr, 2),
        AVX512_VMOVQ_LOAD | AVX512_VMOVQ_STORE => is_valid_guest_range(addr, 8),
        AVX512_XOP_VPROTD_IMM | AVX512_XOP_VPROTQ_IMM | AVX512_XOP_VPROTD_VAR | AVX512_XOP_VPROTQ_VAR => {
            is_valid_guest_range(addr, 16)
        }
        AVX512_VPSRLDQ_I => is_valid_guest_range(addr, 16usize << vl),
        AVX512_VPMULLQ
        | AVX512_VPXORQ
        | AVX512_VPANDQ
        | AVX512_VPORQ
        | AVX512_VPMINSQ
        | AVX512_VPMADD52LUQ
        | AVX512_VPMADD52HUQ
        | AVX512_VPADDQ
        | AVX512_VPMULUDQ
        | AVX512_VPSRLQ_I
        | AVX512_VPSLLQ_I
        | AVX512_VPSRLVQ
        | AVX512_VPSLLVQ
        | AVX512_VMOVD64_LOAD
        | AVX512_VMOVD64_STORE => {
            let n = 2usize << vl;
            let active = k & ((1u64 << n) - 1);
            if active == 0 {
                return true;
            }
            if bcast {
                return is_valid_guest_range(addr, 8);
            }
            for i in 0..n {
                if (active & (1u64 << i)) != 0 && !is_valid_guest_range(addr.wrapping_add((i * 8) as u64), 8) {
                    return false;
                }
            }
            true
        }
        AVX512_VPROLD
        | AVX512_VPXORD
        | AVX512_VPADDD
        | AVX512_VPSLLD_I
        | AVX512_VPSRLD_I
        | AVX512_VMOVD32_LOAD
        | AVX512_VMOVD32_STORE => {
            let n = 4usize << vl;
            let active = k & ((1u64 << n) - 1);
            if active == 0 {
                return true;
            }
            if bcast {
                return is_valid_guest_range(addr, 4);
            }
            for i in 0..n {
                if (active & (1u64 << i)) != 0 && !is_valid_guest_range(addr.wrapping_add((i * 4) as u64), 4) {
                    return false;
                }
            }
            true
        }
        AVX512_VPSHUFD => {
            let n = 4usize << vl;
            let active = k & ((1u64 << n) - 1);
            if active == 0 {
                return true;
            }
            if bcast {
                return is_valid_guest_range(addr, 4);
            }
            let chunks = 1usize << vl;
            for c in 0..chunks {
                for j in 0..4 {
                    let i = 4 * c + j;
                    if (active & (1u64 << i)) != 0 {
                        let s = 4 * c + (((imm8 >> (2 * j)) & 3) as usize);
                        if !is_valid_guest_range(addr.wrapping_add((s * 4) as u64), 4) {
                            return false;
                        }
                    }
                }
            }
            true
        }
        AVX512_VPERMQ_I => {
            let n = 2usize << vl;
            let active = k & ((1u64 << n) - 1);
            if active == 0 {
                return true;
            }
            if bcast {
                return is_valid_guest_range(addr, 8);
            }
            let blocks256 = n / 4;
            for c in 0..blocks256 {
                for j in 0..4 {
                    let i = 4 * c + j;
                    if (active & (1u64 << i)) != 0 {
                        let s = 4 * c + (((imm8 >> (2 * j)) & 3) as usize);
                        if !is_valid_guest_range(addr.wrapping_add((s * 8) as u64), 8) {
                            return false;
                        }
                    }
                }
            }
            true
        }
        AVX512_VPERMD => {
            let n = 4usize << vl;
            let active = k & ((1u64 << n) - 1);
            if active == 0 {
                return true;
            }
            if bcast {
                return is_valid_guest_range(addr, 4);
            }
            let idx = zmm_to_u32(read_zmm(cpu, st, src1));
            let mask_idx = n - 1;
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    let sel = (idx[i] as usize) & mask_idx;
                    if !is_valid_guest_range(addr.wrapping_add((sel * 4) as u64), 4) {
                        return false;
                    }
                }
            }
            true
        }
        AVX512_VPUNPCKLQDQ | AVX512_VPUNPCKHQDQ => {
            let n = 2usize << vl;
            let active = k & ((1u64 << n) - 1);
            let chunks = 1usize << vl;
            let hi = usize::from(sub == AVX512_VPUNPCKHQDQ);
            let mut any_b = false;
            for c in 0..chunks {
                if (active & (1u64 << (2 * c + 1))) != 0 {
                    any_b = true;
                    if !bcast && !is_valid_guest_range(addr.wrapping_add(((2 * c + hi) * 8) as u64), 8) {
                        return false;
                    }
                }
            }
            if any_b && bcast {
                return is_valid_guest_range(addr, 8);
            }
            true
        }
        AVX512_VPUNPCKLDQ | AVX512_VPUNPCKHDQ => {
            let n = 4usize << vl;
            let active = k & ((1u64 << n) - 1);
            let chunks = 1usize << vl;
            let off = if sub == AVX512_VPUNPCKHDQ { 2usize } else { 0usize };
            let mut any_b = false;
            for c in 0..chunks {
                let base = 4 * c;
                if (active & (1u64 << (base + 1))) != 0 {
                    any_b = true;
                    if !bcast && !is_valid_guest_range(addr.wrapping_add(((base + off) * 4) as u64), 4) {
                        return false;
                    }
                }
                if (active & (1u64 << (base + 3))) != 0 {
                    any_b = true;
                    if !bcast && !is_valid_guest_range(addr.wrapping_add(((base + off + 1) * 4) as u64), 4) {
                        return false;
                    }
                }
            }
            if any_b && bcast {
                return is_valid_guest_range(addr, 4);
            }
            true
        }
        AVX512_VPBROADCASTQ => {
            let n = 2usize << vl;
            let active = k & ((1u64 << n) - 1);
            active == 0 || is_valid_guest_range(addr, 8)
        }
        AVX512_VPBROADCASTD => {
            let n = 4usize << vl;
            let active = k & ((1u64 << n) - 1);
            active == 0 || is_valid_guest_range(addr, 4)
        }
        AVX512_VSHUFI64X2 => {
            if vl == 1 {
                let active_hi = (k >> 2) & 0x3;
                if active_hi == 0 {
                    return true;
                }
                if bcast {
                    return is_valid_guest_range(addr, 8);
                }
                let chunk = ((imm8 >> 1) & 1) as u64 * 16;
                for j in 0..2u64 {
                    if (active_hi & (1u64 << j)) != 0
                        && !is_valid_guest_range(addr.wrapping_add(chunk + j * 8), 8)
                    {
                        return false;
                    }
                }
                true
            } else {
                let active_c2 = (k >> 4) & 0x3;
                let active_c3 = (k >> 6) & 0x3;
                if (active_c2 | active_c3) == 0 {
                    return true;
                }
                if bcast {
                    return is_valid_guest_range(addr, 8);
                }
                let off2 = ((imm8 >> 4) & 3) as u64 * 16;
                let off3 = ((imm8 >> 6) & 3) as u64 * 16;
                for j in 0..2u64 {
                    if (active_c2 & (1u64 << j)) != 0
                        && !is_valid_guest_range(addr.wrapping_add(off2 + j * 8), 8)
                    {
                        return false;
                    }
                    if (active_c3 & (1u64 << j)) != 0
                        && !is_valid_guest_range(addr.wrapping_add(off3 + j * 8), 8)
                    {
                        return false;
                    }
                }
                true
            }
        }
        AVX512_VSHUFI32X4 => {
            if vl == 1 {
                let active_hi = (k >> 4) & 0xF;
                if active_hi == 0 {
                    return true;
                }
                if bcast {
                    return is_valid_guest_range(addr, 4);
                }
                let chunk = ((imm8 >> 1) & 1) as u64 * 16;
                for j in 0..4u64 {
                    if (active_hi & (1u64 << j)) != 0
                        && !is_valid_guest_range(addr.wrapping_add(chunk + j * 4), 4)
                    {
                        return false;
                    }
                }
                true
            } else {
                let active_c2 = (k >> 8) & 0xF;
                let active_c3 = (k >> 12) & 0xF;
                if (active_c2 | active_c3) == 0 {
                    return true;
                }
                if bcast {
                    return is_valid_guest_range(addr, 4);
                }
                let off2 = ((imm8 >> 4) & 3) as u64 * 16;
                let off3 = ((imm8 >> 6) & 3) as u64 * 16;
                for j in 0..4u64 {
                    if (active_c2 & (1u64 << j)) != 0
                        && !is_valid_guest_range(addr.wrapping_add(off2 + j * 4), 4)
                    {
                        return false;
                    }
                    if (active_c3 & (1u64 << j)) != 0
                        && !is_valid_guest_range(addr.wrapping_add(off3 + j * 4), 4)
                    {
                        return false;
                    }
                }
                true
            }
        }
        AVX512_VEXTRACTI32X4 => {
            let active = k & 0xF;
            for j in 0..4u64 {
                if (active & (1u64 << j)) != 0 && !is_valid_guest_range(addr.wrapping_add(j * 4), 4) {
                    return false;
                }
            }
            true
        }
        AVX512_VEXTRACTI64X4 => {
            let active = k & 0xF;
            for j in 0..4u64 {
                if (active & (1u64 << j)) != 0 && !is_valid_guest_range(addr.wrapping_add(j * 8), 8) {
                    return false;
                }
            }
            true
        }
        AVX512_VBROADCASTI32X4 => {
            let chunks = 1usize << vl;
            let mut needed = 0u8;
            for c in 0..chunks {
                needed |= ((k >> (4 * c)) & 0xF) as u8;
            }
            for j in 0..4u64 {
                if (needed & (1u8 << j)) != 0 && !is_valid_guest_range(addr.wrapping_add(j * 4), 4) {
                    return false;
                }
            }
            true
        }
        _ => true,
    }
}

/// Core semantic executor shared across Generic, FastOp, Live JIT, Disk AOT, and Static Mach-O.
///
/// `addr_or_gpr` holds the guest effective address when `meta_has_mem(meta)` is true, or the live
/// guest GPR value when `meta_gpr_src(meta)` is true (because in JIT/AOT code live GPRs stay in
/// pinned ARM64 registers rather than `Cpu::gpr`).
///
/// When `direct == true` (JIT/AOT trampoline), validates every active memory lane upfront and
/// returns `false` without mutating any state if any active lane is out of `[0x1_0000, 2^47)`.
pub(super) unsafe fn exec_avx512_op(
    cpu: &mut Cpu,
    st: &mut Avx512State,
    meta: u64,
    addr_or_gpr: u64,
    direct: bool,
) -> bool {
    if direct && !validate_active_mem(cpu, st, meta, addr_or_gpr) {
        return false;
    }

    let addr = addr_or_gpr;
    let sub = meta_sub(meta);
    let vl = meta_vl(meta);
    let dst = meta_dst(meta);
    let src1 = meta_src1(meta);
    let src2 = meta_src2(meta);
    let kreg = meta_kreg(meta);
    let zeroing = meta_zeroing(meta);
    let has_mem = meta_has_mem(meta);
    let bcast = meta_broadcast(meta);
    let mem_is_op1 = meta_mem_is_op1(meta);
    let is_store = meta_is_store(meta);
    let gpr_src = meta_gpr_src(meta);
    let imm8 = meta_imm8(meta);
    let k = if kreg == 0 { u64::MAX } else { st.k[kreg as usize] };

    if direct && has_mem && is_store && mem::tso() {
        fence(Ordering::Release);
    }

    match sub {
        AVX512_KMOVW_KK => {
            st.k[dst as usize & 7] = st.k[src1 as usize & 7] & 0xFFFF;
        }
        AVX512_KMOVW_KR => {
            st.k[dst as usize & 7] = cpu.gpr[src1 as usize & 15] & 0xFFFF;
        }
        AVX512_KMOVW_RK => {
            let d = dst as usize & 15;
            cpu.gpr[d] = st.k[src1 as usize & 7] & 0xFFFF;
            cpu.last_bits[d] = 64;
        }
        AVX512_KMOVW_KM => {
            let v = load_u16(cpu, addr, direct);
            if !direct && fault_pending() {
                return true;
            }
            st.k[dst as usize & 7] = u64::from(v);
        }
        AVX512_KMOVW_MK => {
            let v = st.k[src1 as usize & 7] as u16;
            store_u16(cpu, addr, v, direct);
        }
        AVX512_XOP_VPROTD_IMM => {
            let mut lanes = if has_mem {
                let mut a = [0u32; 4];
                for (i, slot) in a.iter_mut().enumerate() {
                    *slot = load_u32(cpu, addr.wrapping_add((i * 4) as u64), direct);
                }
                if !direct && fault_pending() {
                    return true;
                }
                a
            } else {
                let s = cpu.xmm[src1 as usize & 15];
                [s as u32, (s >> 32) as u32, (s >> 64) as u32, (s >> 96) as u32]
            };
            let cnt = (imm8 & 31) as u32;
            for v in &mut lanes {
                *v = v.rotate_left(cnt);
            }
            let res = (lanes[0] as u128)
                | ((lanes[1] as u128) << 32)
                | ((lanes[2] as u128) << 64)
                | ((lanes[3] as u128) << 96);
            write_zmm_vl(cpu, st, dst, 0, [res, 0, 0, 0]);
        }
        AVX512_XOP_VPROTQ_IMM => {
            let mut lanes = if has_mem {
                let lo = load_u64(cpu, addr, direct);
                let hi = load_u64(cpu, addr.wrapping_add(8), direct);
                if !direct && fault_pending() {
                    return true;
                }
                [lo, hi]
            } else {
                let s = cpu.xmm[src1 as usize & 15];
                [s as u64, (s >> 64) as u64]
            };
            let cnt = (imm8 & 63) as u32;
            lanes[0] = lanes[0].rotate_left(cnt);
            lanes[1] = lanes[1].rotate_left(cnt);
            let res = (lanes[0] as u128) | ((lanes[1] as u128) << 64);
            write_zmm_vl(cpu, st, dst, 0, [res, 0, 0, 0]);
        }
        AVX512_XOP_VPROTD_VAR => {
            let load_128_u32 = |cpu: &mut Cpu| -> [u32; 4] {
                let mut a = [0u32; 4];
                for (i, slot) in a.iter_mut().enumerate() {
                    *slot = load_u32(cpu, addr.wrapping_add((i * 4) as u64), direct);
                }
                a
            };
            let from_xmm_u32 = |v: u128| -> [u32; 4] {
                [v as u32, (v >> 32) as u32, (v >> 64) as u32, (v >> 96) as u32]
            };
            let (vals, cnts) = if !has_mem {
                (from_xmm_u32(cpu.xmm[src1 as usize & 15]), from_xmm_u32(cpu.xmm[src2 as usize & 15]))
            } else if mem_is_op1 {
                let m = load_128_u32(cpu);
                if !direct && fault_pending() {
                    return true;
                }
                (m, from_xmm_u32(cpu.xmm[src2 as usize & 15]))
            } else {
                let m = load_128_u32(cpu);
                if !direct && fault_pending() {
                    return true;
                }
                (from_xmm_u32(cpu.xmm[src1 as usize & 15]), m)
            };
            let mut out = [0u32; 4];
            for i in 0..4 {
                let rot = (cnts[i] & 31) as u32;
                out[i] = vals[i].rotate_left(rot);
            }
            let res = (out[0] as u128)
                | ((out[1] as u128) << 32)
                | ((out[2] as u128) << 64)
                | ((out[3] as u128) << 96);
            write_zmm_vl(cpu, st, dst, 0, [res, 0, 0, 0]);
        }
        AVX512_XOP_VPROTQ_VAR => {
            let load_128_u64 = |cpu: &mut Cpu| -> [u64; 2] {
                [load_u64(cpu, addr, direct), load_u64(cpu, addr.wrapping_add(8), direct)]
            };
            let from_xmm_u64 = |v: u128| -> [u64; 2] { [v as u64, (v >> 64) as u64] };
            let (vals, cnts) = if !has_mem {
                (from_xmm_u64(cpu.xmm[src1 as usize & 15]), from_xmm_u64(cpu.xmm[src2 as usize & 15]))
            } else if mem_is_op1 {
                let m = load_128_u64(cpu);
                if !direct && fault_pending() {
                    return true;
                }
                (m, from_xmm_u64(cpu.xmm[src2 as usize & 15]))
            } else {
                let m = load_128_u64(cpu);
                if !direct && fault_pending() {
                    return true;
                }
                (from_xmm_u64(cpu.xmm[src1 as usize & 15]), m)
            };
            let mut out = [0u64; 2];
            for i in 0..2 {
                let rot = (cnts[i] & 63) as u32;
                out[i] = vals[i].rotate_left(rot);
            }
            let res = (out[0] as u128) | ((out[1] as u128) << 64);
            write_zmm_vl(cpu, st, dst, 0, [res, 0, 0, 0]);
        }
        AVX512_VPMULLQ
        | AVX512_VPXORQ
        | AVX512_VPANDQ
        | AVX512_VPORQ
        | AVX512_VPMINSQ
        | AVX512_VPMADD52LUQ
        | AVX512_VPMADD52HUQ
        | AVX512_VPADDQ
        | AVX512_VPMULUDQ
        | AVX512_VPSRLVQ
        | AVX512_VPSLLVQ => {
            const MASK52: u64 = (1u64 << 52) - 1;
            let n = 2usize << vl;
            let a = zmm_to_u64(read_zmm(cpu, st, src1));
            let old = zmm_to_u64(read_zmm(cpu, st, dst));
            let b_reg = if !has_mem { zmm_to_u64(read_zmm(cpu, st, src2)) } else { [0u64; 8] };
            let active = k & ((1u64 << n) - 1);
            let bcast_val = if has_mem && bcast && active != 0 {
                let v = load_u64(cpu, addr, direct);
                if !direct && fault_pending() {
                    return true;
                }
                v
            } else {
                0
            };
            let mut out = [0u64; 8];
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    let b = if !has_mem {
                        b_reg[i]
                    } else if bcast {
                        bcast_val
                    } else {
                        let v = load_u64(cpu, addr.wrapping_add((i * 8) as u64), direct);
                        if !direct && fault_pending() {
                            return true;
                        }
                        v
                    };
                    out[i] = match sub {
                        AVX512_VPMULLQ => a[i].wrapping_mul(b),
                        AVX512_VPXORQ => a[i] ^ b,
                        AVX512_VPANDQ => a[i] & b,
                        AVX512_VPORQ => a[i] | b,
                        AVX512_VPMINSQ => (a[i] as i64).min(b as i64) as u64,
                        AVX512_VPMADD52LUQ => {
                            let p = u128::from(a[i] & MASK52) * u128::from(b & MASK52);
                            old[i].wrapping_add((p as u64) & MASK52)
                        }
                        AVX512_VPMADD52HUQ => {
                            let p = u128::from(a[i] & MASK52) * u128::from(b & MASK52);
                            old[i].wrapping_add(((p >> 52) as u64) & MASK52)
                        }
                        AVX512_VPADDQ => a[i].wrapping_add(b),
                        AVX512_VPMULUDQ => (a[i] & 0xFFFF_FFFF).wrapping_mul(b & 0xFFFF_FFFF),
                        AVX512_VPSRLVQ => if b >= 64 { 0 } else { a[i] >> (b as u32) },
                        _ => if b >= 64 { 0 } else { a[i] << (b as u32) },
                    };
                } else if !zeroing {
                    out[i] = old[i];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u64_to_zmm(out));
        }
        AVX512_VPXORD | AVX512_VPADDD => {
            let n = 4usize << vl;
            let a = zmm_to_u32(read_zmm(cpu, st, src1));
            let old = zmm_to_u32(read_zmm(cpu, st, dst));
            let b_reg = if !has_mem { zmm_to_u32(read_zmm(cpu, st, src2)) } else { [0u32; 16] };
            let active = k & ((1u64 << n) - 1);
            let bcast_val = if has_mem && bcast && active != 0 {
                let v = load_u32(cpu, addr, direct);
                if !direct && fault_pending() {
                    return true;
                }
                v
            } else {
                0
            };
            let mut out = [0u32; 16];
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    let b = if !has_mem {
                        b_reg[i]
                    } else if bcast {
                        bcast_val
                    } else {
                        let m = load_u32(cpu, addr.wrapping_add((i * 4) as u64), direct);
                        if !direct && fault_pending() {
                            return true;
                        }
                        m
                    };
                    out[i] = if sub == AVX512_VPXORD { a[i] ^ b } else { a[i].wrapping_add(b) };
                } else if !zeroing {
                    out[i] = old[i];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u32_to_zmm(out));
        }
        AVX512_VPROLD | AVX512_VPSLLD_I | AVX512_VPSRLD_I => {
            let n = 4usize << vl;
            let old = zmm_to_u32(read_zmm(cpu, st, dst));
            let s_reg = if !has_mem { zmm_to_u32(read_zmm(cpu, st, src1)) } else { [0u32; 16] };
            let active = k & ((1u64 << n) - 1);
            let bcast_val = if has_mem && bcast && active != 0 {
                let v = load_u32(cpu, addr, direct);
                if !direct && fault_pending() {
                    return true;
                }
                v
            } else {
                0
            };
            let mut out = [0u32; 16];
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    let v = if !has_mem {
                        s_reg[i]
                    } else if bcast {
                        bcast_val
                    } else {
                        let m = load_u32(cpu, addr.wrapping_add((i * 4) as u64), direct);
                        if !direct && fault_pending() {
                            return true;
                        }
                        m
                    };
                    out[i] = match sub {
                        AVX512_VPROLD => v.rotate_left((imm8 & 31) as u32),
                        AVX512_VPSLLD_I => if imm8 >= 32 { 0 } else { v << (imm8 as u32) },
                        _ => if imm8 >= 32 { 0 } else { v >> (imm8 as u32) },
                    };
                } else if !zeroing {
                    out[i] = old[i];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u32_to_zmm(out));
        }
        AVX512_VPSRLQ_I | AVX512_VPSLLQ_I => {
            let n = 2usize << vl;
            let old = zmm_to_u64(read_zmm(cpu, st, dst));
            let s_reg = if !has_mem { zmm_to_u64(read_zmm(cpu, st, src1)) } else { [0u64; 8] };
            let active = k & ((1u64 << n) - 1);
            let bcast_val = if has_mem && bcast && active != 0 {
                let v = load_u64(cpu, addr, direct);
                if !direct && fault_pending() {
                    return true;
                }
                v
            } else {
                0
            };
            let mut out = [0u64; 8];
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    let v = if !has_mem {
                        s_reg[i]
                    } else if bcast {
                        bcast_val
                    } else {
                        let m = load_u64(cpu, addr.wrapping_add((i * 8) as u64), direct);
                        if !direct && fault_pending() {
                            return true;
                        }
                        m
                    };
                    out[i] = if imm8 >= 64 {
                        0
                    } else if sub == AVX512_VPSRLQ_I {
                        v >> (imm8 as u32)
                    } else {
                        v << (imm8 as u32)
                    };
                } else if !zeroing {
                    out[i] = old[i];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u64_to_zmm(out));
        }
        AVX512_VPSRLDQ_I => {
            let chunks = 1usize << vl;
            let s_reg = if !has_mem { read_zmm(cpu, st, src1) } else { [0u128; 4] };
            let mut out = [0u128; 4];
            let sh = if imm8 >= 16 { 128u32 } else { (imm8 as u32) * 8 };
            for c in 0..chunks {
                let chunk = if !has_mem {
                    s_reg[c]
                } else {
                    let lo = load_u64(cpu, addr.wrapping_add((c * 16) as u64), direct);
                    let hi = load_u64(cpu, addr.wrapping_add((c * 16 + 8) as u64), direct);
                    if !direct && fault_pending() {
                        return true;
                    }
                    (lo as u128) | ((hi as u128) << 64)
                };
                out[c] = if sh >= 128 { 0 } else { chunk >> sh };
            }
            write_zmm_vl(cpu, st, dst, vl, out);
        }
        AVX512_VPSHUFD => {
            let n = 4usize << vl;
            let chunks = 1usize << vl;
            let old = zmm_to_u32(read_zmm(cpu, st, dst));
            let s_reg = if !has_mem { zmm_to_u32(read_zmm(cpu, st, src1)) } else { [0u32; 16] };
            let active = k & ((1u64 << n) - 1);
            let bcast_val = if has_mem && bcast && active != 0 {
                let v = load_u32(cpu, addr, direct);
                if !direct && fault_pending() {
                    return true;
                }
                v
            } else {
                0
            };
            let mut out = [0u32; 16];
            for c in 0..chunks {
                for j in 0..4 {
                    let i = 4 * c + j;
                    if (active & (1u64 << i)) != 0 {
                        let s = 4 * c + (((imm8 >> (2 * j)) & 3) as usize);
                        out[i] = if !has_mem {
                            s_reg[s]
                        } else if bcast {
                            bcast_val
                        } else {
                            let m = load_u32(cpu, addr.wrapping_add((s * 4) as u64), direct);
                            if !direct && fault_pending() {
                                return true;
                            }
                            m
                        };
                    } else if !zeroing {
                        out[i] = old[i];
                    }
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u32_to_zmm(out));
        }
        AVX512_VPERMQ_I => {
            let n = 2usize << vl;
            let blocks256 = n / 4;
            let old = zmm_to_u64(read_zmm(cpu, st, dst));
            let s_reg = if !has_mem { zmm_to_u64(read_zmm(cpu, st, src1)) } else { [0u64; 8] };
            let active = k & ((1u64 << n) - 1);
            let bcast_val = if has_mem && bcast && active != 0 {
                let v = load_u64(cpu, addr, direct);
                if !direct && fault_pending() {
                    return true;
                }
                v
            } else {
                0
            };
            let mut out = [0u64; 8];
            for c in 0..blocks256 {
                for j in 0..4 {
                    let i = 4 * c + j;
                    if (active & (1u64 << i)) != 0 {
                        let s = 4 * c + (((imm8 >> (2 * j)) & 3) as usize);
                        out[i] = if !has_mem {
                            s_reg[s]
                        } else if bcast {
                            bcast_val
                        } else {
                            let m = load_u64(cpu, addr.wrapping_add((s * 8) as u64), direct);
                            if !direct && fault_pending() {
                                return true;
                            }
                            m
                        };
                    } else if !zeroing {
                        out[i] = old[i];
                    }
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u64_to_zmm(out));
        }
        AVX512_VPERMD => {
            let n = 4usize << vl;
            let mask_idx = n - 1;
            let idx = zmm_to_u32(read_zmm(cpu, st, src1));
            let old = zmm_to_u32(read_zmm(cpu, st, dst));
            let tbl = if !has_mem { zmm_to_u32(read_zmm(cpu, st, src2)) } else { [0u32; 16] };
            let active = k & ((1u64 << n) - 1);
            let bcast_val = if has_mem && bcast && active != 0 {
                let v = load_u32(cpu, addr, direct);
                if !direct && fault_pending() {
                    return true;
                }
                v
            } else {
                0
            };
            let mut out = [0u32; 16];
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    let sel = (idx[i] as usize) & mask_idx;
                    out[i] = if !has_mem {
                        tbl[sel]
                    } else if bcast {
                        bcast_val
                    } else {
                        let m = load_u32(cpu, addr.wrapping_add((sel * 4) as u64), direct);
                        if !direct && fault_pending() {
                            return true;
                        }
                        m
                    };
                } else if !zeroing {
                    out[i] = old[i];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u32_to_zmm(out));
        }
        AVX512_VPUNPCKLQDQ | AVX512_VPUNPCKHQDQ => {
            let n = 2usize << vl;
            let chunks = 1usize << vl;
            let hi = usize::from(sub == AVX512_VPUNPCKHQDQ);
            let a = zmm_to_u64(read_zmm(cpu, st, src1));
            let old = zmm_to_u64(read_zmm(cpu, st, dst));
            let b_reg = if !has_mem { zmm_to_u64(read_zmm(cpu, st, src2)) } else { [0u64; 8] };
            let active = k & ((1u64 << n) - 1);
            let mut any_b = false;
            for c in 0..chunks {
                if (active & (1u64 << (2 * c + 1))) != 0 {
                    any_b = true;
                }
            }
            let bcast_val = if has_mem && bcast && any_b {
                let v = load_u64(cpu, addr, direct);
                if !direct && fault_pending() {
                    return true;
                }
                v
            } else {
                0
            };
            let mut out = [0u64; 8];
            for c in 0..chunks {
                let i0 = 2 * c;
                let i1 = 2 * c + 1;
                if (active & (1u64 << i0)) != 0 {
                    out[i0] = a[2 * c + hi];
                } else if !zeroing {
                    out[i0] = old[i0];
                }
                if (active & (1u64 << i1)) != 0 {
                    out[i1] = if !has_mem {
                        b_reg[2 * c + hi]
                    } else if bcast {
                        bcast_val
                    } else {
                        let m = load_u64(cpu, addr.wrapping_add(((2 * c + hi) * 8) as u64), direct);
                        if !direct && fault_pending() {
                            return true;
                        }
                        m
                    };
                } else if !zeroing {
                    out[i1] = old[i1];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u64_to_zmm(out));
        }
        AVX512_VPUNPCKLDQ | AVX512_VPUNPCKHDQ => {
            let n = 4usize << vl;
            let chunks = 1usize << vl;
            let off = if sub == AVX512_VPUNPCKHDQ { 2usize } else { 0usize };
            let a = zmm_to_u32(read_zmm(cpu, st, src1));
            let old = zmm_to_u32(read_zmm(cpu, st, dst));
            let b_reg = if !has_mem { zmm_to_u32(read_zmm(cpu, st, src2)) } else { [0u32; 16] };
            let active = k & ((1u64 << n) - 1);
            let mut any_b = false;
            for c in 0..chunks {
                let base = 4 * c;
                if (active & ((1u64 << (base + 1)) | (1u64 << (base + 3)))) != 0 {
                    any_b = true;
                }
            }
            let bcast_val = if has_mem && bcast && any_b {
                let v = load_u32(cpu, addr, direct);
                if !direct && fault_pending() {
                    return true;
                }
                v
            } else {
                0
            };
            let mut out = [0u32; 16];
            for c in 0..chunks {
                let base = 4 * c;
                for pair in 0..2 {
                    let ia = base + 2 * pair;
                    let ib = base + 2 * pair + 1;
                    let src_idx = base + off + pair;
                    if (active & (1u64 << ia)) != 0 {
                        out[ia] = a[src_idx];
                    } else if !zeroing {
                        out[ia] = old[ia];
                    }
                    if (active & (1u64 << ib)) != 0 {
                        out[ib] = if !has_mem {
                            b_reg[src_idx]
                        } else if bcast {
                            bcast_val
                        } else {
                            let m = load_u32(cpu, addr.wrapping_add((src_idx * 4) as u64), direct);
                            if !direct && fault_pending() {
                                return true;
                            }
                            m
                        };
                    } else if !zeroing {
                        out[ib] = old[ib];
                    }
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u32_to_zmm(out));
        }
        AVX512_VPBROADCASTQ => {
            let n = 2usize << vl;
            let active = k & ((1u64 << n) - 1);
            let val = if has_mem {
                if active != 0 {
                    let m = load_u64(cpu, addr, direct);
                    if !direct && fault_pending() {
                        return true;
                    }
                    m
                } else {
                    0
                }
            } else if gpr_src {
                addr_or_gpr
            } else {
                read_zmm(cpu, st, src1)[0] as u64
            };
            let old = zmm_to_u64(read_zmm(cpu, st, dst));
            let mut out = [0u64; 8];
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    out[i] = val;
                } else if !zeroing {
                    out[i] = old[i];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u64_to_zmm(out));
        }
        AVX512_VPBROADCASTD => {
            let n = 4usize << vl;
            let active = k & ((1u64 << n) - 1);
            let val = if has_mem {
                if active != 0 {
                    let m = load_u32(cpu, addr, direct);
                    if !direct && fault_pending() {
                        return true;
                    }
                    m
                } else {
                    0
                }
            } else if gpr_src {
                addr_or_gpr as u32
            } else {
                read_zmm(cpu, st, src1)[0] as u32
            };
            let old = zmm_to_u32(read_zmm(cpu, st, dst));
            let mut out = [0u32; 16];
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    out[i] = val;
                } else if !zeroing {
                    out[i] = old[i];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u32_to_zmm(out));
        }
        AVX512_VMOVQ_LOAD => {
            let val = if has_mem {
                let m = load_u64(cpu, addr, direct);
                if !direct && fault_pending() {
                    return true;
                }
                m
            } else if gpr_src {
                addr_or_gpr
            } else {
                read_zmm(cpu, st, src1)[0] as u64
            };
            write_zmm_vl(cpu, st, dst, 0, [val as u128, 0, 0, 0]);
        }
        AVX512_VMOVQ_STORE => {
            let val = read_zmm(cpu, st, src1)[0] as u64;
            store_u64(cpu, addr, val, direct);
        }
        AVX512_VMOVQ_GX => {
            let d = dst as usize & 15;
            cpu.gpr[d] = read_zmm(cpu, st, src1)[0] as u64;
            cpu.last_bits[d] = 64;
        }
        AVX512_VMOVD32_LOAD => {
            let n = 4usize << vl;
            let old = zmm_to_u32(read_zmm(cpu, st, dst));
            let s_reg = if !has_mem { zmm_to_u32(read_zmm(cpu, st, src1)) } else { [0u32; 16] };
            let active = k & ((1u64 << n) - 1);
            let mut out = [0u32; 16];
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    out[i] = if !has_mem {
                        s_reg[i]
                    } else {
                        let m = load_u32(cpu, addr.wrapping_add((i * 4) as u64), direct);
                        if !direct && fault_pending() {
                            return true;
                        }
                        m
                    };
                } else if !zeroing {
                    out[i] = old[i];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u32_to_zmm(out));
        }
        AVX512_VMOVD32_STORE => {
            let n = 4usize << vl;
            let s = zmm_to_u32(read_zmm(cpu, st, src1));
            let active = k & ((1u64 << n) - 1);
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    store_u32(cpu, addr.wrapping_add((i * 4) as u64), s[i], direct);
                }
            }
        }
        AVX512_VMOVD64_LOAD => {
            let n = 2usize << vl;
            let old = zmm_to_u64(read_zmm(cpu, st, dst));
            let s_reg = if !has_mem { zmm_to_u64(read_zmm(cpu, st, src1)) } else { [0u64; 8] };
            let active = k & ((1u64 << n) - 1);
            let mut out = [0u64; 8];
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    out[i] = if !has_mem {
                        s_reg[i]
                    } else {
                        let m = load_u64(cpu, addr.wrapping_add((i * 8) as u64), direct);
                        if !direct && fault_pending() {
                            return true;
                        }
                        m
                    };
                } else if !zeroing {
                    out[i] = old[i];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u64_to_zmm(out));
        }
        AVX512_VMOVD64_STORE => {
            let n = 2usize << vl;
            let s = zmm_to_u64(read_zmm(cpu, st, src1));
            let active = k & ((1u64 << n) - 1);
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    store_u64(cpu, addr.wrapping_add((i * 8) as u64), s[i], direct);
                }
            }
        }
        AVX512_VSHUFI64X2 => {
            let a = zmm_to_u64(read_zmm(cpu, st, src1));
            let old = zmm_to_u64(read_zmm(cpu, st, dst));
            let b_reg = if !has_mem { zmm_to_u64(read_zmm(cpu, st, src2)) } else { [0u64; 8] };
            let mut out = [0u64; 8];
            if vl == 1 {
                let active = k & 0xF;
                let c0 = (imm8 & 1) as usize * 2;
                let c1 = ((imm8 >> 1) & 1) as usize * 2;
                let bcast_val = if has_mem && bcast && ((active >> 2) & 0x3) != 0 {
                    let v = load_u64(cpu, addr, direct);
                    if !direct && fault_pending() {
                        return true;
                    }
                    v
                } else {
                    0
                };
                for j in 0..2 {
                    if (active & (1u64 << j)) != 0 {
                        out[j] = a[c0 + j];
                    } else if !zeroing {
                        out[j] = old[j];
                    }
                }
                for j in 0..2 {
                    let i = 2 + j;
                    if (active & (1u64 << i)) != 0 {
                        out[i] = if !has_mem {
                            b_reg[c1 + j]
                        } else if bcast {
                            bcast_val
                        } else {
                            let m = load_u64(cpu, addr.wrapping_add(((c1 + j) * 8) as u64), direct);
                            if !direct && fault_pending() {
                                return true;
                            }
                            m
                        };
                    } else if !zeroing {
                        out[i] = old[i];
                    }
                }
            } else {
                let active = k & 0xFF;
                let c0 = (imm8 & 3) as usize * 2;
                let c1 = ((imm8 >> 2) & 3) as usize * 2;
                let c2 = ((imm8 >> 4) & 3) as usize * 2;
                let c3 = ((imm8 >> 6) & 3) as usize * 2;
                let bcast_val = if has_mem && bcast && ((active >> 4) & 0xF) != 0 {
                    let v = load_u64(cpu, addr, direct);
                    if !direct && fault_pending() {
                        return true;
                    }
                    v
                } else {
                    0
                };
                for j in 0..2 {
                    if (active & (1u64 << j)) != 0 {
                        out[j] = a[c0 + j];
                    } else if !zeroing {
                        out[j] = old[j];
                    }
                    let i1 = 2 + j;
                    if (active & (1u64 << i1)) != 0 {
                        out[i1] = a[c1 + j];
                    } else if !zeroing {
                        out[i1] = old[i1];
                    }
                }
                for j in 0..2 {
                    let i2 = 4 + j;
                    if (active & (1u64 << i2)) != 0 {
                        out[i2] = if !has_mem {
                            b_reg[c2 + j]
                        } else if bcast {
                            bcast_val
                        } else {
                            let m = load_u64(cpu, addr.wrapping_add(((c2 + j) * 8) as u64), direct);
                            if !direct && fault_pending() {
                                return true;
                            }
                            m
                        };
                    } else if !zeroing {
                        out[i2] = old[i2];
                    }
                }
                for j in 0..2 {
                    let i3 = 6 + j;
                    if (active & (1u64 << i3)) != 0 {
                        out[i3] = if !has_mem {
                            b_reg[c3 + j]
                        } else if bcast {
                            bcast_val
                        } else {
                            let m = load_u64(cpu, addr.wrapping_add(((c3 + j) * 8) as u64), direct);
                            if !direct && fault_pending() {
                                return true;
                            }
                            m
                        };
                    } else if !zeroing {
                        out[i3] = old[i3];
                    }
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u64_to_zmm(out));
        }
        AVX512_VSHUFI32X4 => {
            let a = zmm_to_u32(read_zmm(cpu, st, src1));
            let old = zmm_to_u32(read_zmm(cpu, st, dst));
            let b_reg = if !has_mem { zmm_to_u32(read_zmm(cpu, st, src2)) } else { [0u32; 16] };
            let mut out = [0u32; 16];
            if vl == 1 {
                let active = k & 0xFF;
                let c0 = (imm8 & 1) as usize * 4;
                let c1 = ((imm8 >> 1) & 1) as usize * 4;
                let bcast_val = if has_mem && bcast && ((active >> 4) & 0xF) != 0 {
                    let v = load_u32(cpu, addr, direct);
                    if !direct && fault_pending() {
                        return true;
                    }
                    v
                } else {
                    0
                };
                for j in 0..4 {
                    if (active & (1u64 << j)) != 0 {
                        out[j] = a[c0 + j];
                    } else if !zeroing {
                        out[j] = old[j];
                    }
                }
                for j in 0..4 {
                    let i = 4 + j;
                    if (active & (1u64 << i)) != 0 {
                        out[i] = if !has_mem {
                            b_reg[c1 + j]
                        } else if bcast {
                            bcast_val
                        } else {
                            let m = load_u32(cpu, addr.wrapping_add(((c1 + j) * 4) as u64), direct);
                            if !direct && fault_pending() {
                                return true;
                            }
                            m
                        };
                    } else if !zeroing {
                        out[i] = old[i];
                    }
                }
            } else {
                let active = k & 0xFFFF;
                let c0 = (imm8 & 3) as usize * 4;
                let c1 = ((imm8 >> 2) & 3) as usize * 4;
                let c2 = ((imm8 >> 4) & 3) as usize * 4;
                let c3 = ((imm8 >> 6) & 3) as usize * 4;
                let bcast_val = if has_mem && bcast && ((active >> 8) & 0xFF) != 0 {
                    let v = load_u32(cpu, addr, direct);
                    if !direct && fault_pending() {
                        return true;
                    }
                    v
                } else {
                    0
                };
                for j in 0..4 {
                    if (active & (1u64 << j)) != 0 {
                        out[j] = a[c0 + j];
                    } else if !zeroing {
                        out[j] = old[j];
                    }
                    let i1 = 4 + j;
                    if (active & (1u64 << i1)) != 0 {
                        out[i1] = a[c1 + j];
                    } else if !zeroing {
                        out[i1] = old[i1];
                    }
                }
                for j in 0..4 {
                    let i2 = 8 + j;
                    if (active & (1u64 << i2)) != 0 {
                        out[i2] = if !has_mem {
                            b_reg[c2 + j]
                        } else if bcast {
                            bcast_val
                        } else {
                            let m = load_u32(cpu, addr.wrapping_add(((c2 + j) * 4) as u64), direct);
                            if !direct && fault_pending() {
                                return true;
                            }
                            m
                        };
                    } else if !zeroing {
                        out[i2] = old[i2];
                    }
                }
                for j in 0..4 {
                    let i3 = 12 + j;
                    if (active & (1u64 << i3)) != 0 {
                        out[i3] = if !has_mem {
                            b_reg[c3 + j]
                        } else if bcast {
                            bcast_val
                        } else {
                            let m = load_u32(cpu, addr.wrapping_add(((c3 + j) * 4) as u64), direct);
                            if !direct && fault_pending() {
                                return true;
                            }
                            m
                        };
                    } else if !zeroing {
                        out[i3] = old[i3];
                    }
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u32_to_zmm(out));
        }
        AVX512_VEXTRACTI32X4 => {
            let s = zmm_to_u32(read_zmm(cpu, st, src1));
            let sel = if vl == 1 { (imm8 & 1) as usize } else { (imm8 & 3) as usize };
            let base = sel * 4;
            let active = k & 0xF;
            if has_mem {
                for j in 0..4 {
                    if (active & (1u64 << j)) != 0 {
                        store_u32(cpu, addr.wrapping_add((j * 4) as u64), s[base + j], direct);
                    }
                }
            } else {
                let old = zmm_to_u32(read_zmm(cpu, st, dst));
                let mut out = [0u32; 16];
                for j in 0..4 {
                    if (active & (1u64 << j)) != 0 {
                        out[j] = s[base + j];
                    } else if !zeroing {
                        out[j] = old[j];
                    }
                }
                write_zmm_vl(cpu, st, dst, 0, u32_to_zmm(out));
            }
        }
        AVX512_VEXTRACTI64X4 => {
            let s = zmm_to_u64(read_zmm(cpu, st, src1));
            let base = ((imm8 & 1) as usize) * 4;
            let active = k & 0xF;
            if has_mem {
                for j in 0..4 {
                    if (active & (1u64 << j)) != 0 {
                        store_u64(cpu, addr.wrapping_add((j * 8) as u64), s[base + j], direct);
                    }
                }
            } else {
                let old = zmm_to_u64(read_zmm(cpu, st, dst));
                let mut out = [0u64; 8];
                for j in 0..4 {
                    if (active & (1u64 << j)) != 0 {
                        out[j] = s[base + j];
                    } else if !zeroing {
                        out[j] = old[j];
                    }
                }
                write_zmm_vl(cpu, st, dst, 1, u64_to_zmm(out));
            }
        }
        AVX512_VBROADCASTI32X4 => {
            let chunks = 1usize << vl;
            let n = chunks * 4;
            let active = k & ((1u64 << n) - 1);
            let mut needed = 0u8;
            for c in 0..chunks {
                needed |= ((active >> (4 * c)) & 0xF) as u8;
            }
            let mut src4 = [0u32; 4];
            for j in 0..4 {
                if (needed & (1u8 << j)) != 0 {
                    src4[j] = load_u32(cpu, addr.wrapping_add((j * 4) as u64), direct);
                    if !direct && fault_pending() {
                        return true;
                    }
                }
            }
            let old = zmm_to_u32(read_zmm(cpu, st, dst));
            let mut out = [0u32; 16];
            for i in 0..n {
                if (active & (1u64 << i)) != 0 {
                    out[i] = src4[i & 3];
                } else if !zeroing {
                    out[i] = old[i];
                }
            }
            write_zmm_vl(cpu, st, dst, vl, u32_to_zmm(out));
        }
        _ => {}
    }

    if direct && has_mem && !is_store && mem::tso() {
        fence(Ordering::Acquire);
    }
    true
}

/// C-ABI helper called from ARM64 JIT/AOT blocks via `Cpu::jx.avx512_helper` (zero relocations).
/// Returns `1` on success, `0` when an active memory lane failed guest address validation
/// (leaving guest state and memory untouched so the JIT side-exits cleanly).
#[cfg(target_arch = "aarch64")]
pub(super) unsafe extern "C" fn avx512_exec_helper(
    cpu: *mut Cpu,
    st: *mut Avx512State,
    meta: u64,
    addr_or_gpr: u64,
) -> u64 {
    u64::from(exec_avx512_op(&mut *cpu, &mut *st, meta, addr_or_gpr, true))
}

#[cfg(target_arch = "aarch64")]
#[inline]
pub(super) fn avx512_helper_ptr() -> usize {
    avx512_exec_helper as *const () as usize
}

/// Generic `iced-x86` interpreter entry point for supported AMD XOP and AVX-512 ops.
pub(super) unsafe fn exec_avx512_or_xop_generic(cpu: &mut Cpu, ins: &Instruction) -> bool {
    let Some(dec) = decode_avx512_or_xop(ins) else {
        return false;
    };
    let addr_or_gpr = if dec.has_mem {
        cpu.eff_addr(ins)
    } else if meta_gpr_src(dec.meta) {
        cpu.gpr[dec.r1 as usize & 15]
    } else {
        0
    };
    with_avx512_mut(|st| {
        let _ = exec_avx512_op(cpu, st, dec.meta, addr_or_gpr, false);
    });
    true
}
