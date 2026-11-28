//! FastOp lowering and execution for AMD XOP rotates (`vprotd`/`vprotq`) and the AVX-512F/VL/DQ/
//! opmask integer subset (`K_AVX512 = 141`).

use super::decode::put_mem;
use super::*;
use crate::emu::avx512::{decode_avx512_or_xop, exec_avx512_op, meta_gpr_src, meta_has_mem, with_avx512_mut};
use crate::emu::Cpu;
use iced_x86::Instruction;

/// Pre-decoded AMD XOP / AVX-512 instruction (`FastOp::x & 0x3F` holds `AVX512_*` sub-op,
/// `FastOp::imm` holds the packed `meta` descriptor).
pub(in crate::emu) const K_AVX512: u8 = 141;

/// Lower one AMD XOP or AVX-512 instruction into a [`FastOp`] (`K_AVX512`).
pub(super) fn lower_avx512(ins: &Instruction, mut f: FastOp) -> Option<FastOp> {
    let dec = decode_avx512_or_xop(ins)?;
    f.kind = K_AVX512;
    f.r0 = dec.r0;
    f.r1 = dec.r1;
    f.x = dec.sub & 0x3F;
    f.imm = dec.meta;
    if dec.has_mem {
        put_mem(ins, &mut f)?;
    }
    Some(f)
}

/// FastOp interpreter execution for [`K_AVX512`].
pub(super) unsafe fn exec_avx512_fast(cpu: &mut Cpu, op: &FastOp) {
    let addr_or_gpr = if meta_has_mem(op.imm) {
        cpu.faddr(op)
    } else if meta_gpr_src(op.imm) {
        cpu.gpr[op.r1 as usize & 15]
    } else {
        0
    };
    with_avx512_mut(|st| {
        let _ = exec_avx512_op(cpu, st, op.imm, addr_or_gpr, false);
    });
}
