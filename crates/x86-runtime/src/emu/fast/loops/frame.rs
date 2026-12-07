//! Mixed scalar and vector frame instructions before a warm loop or after
//! a vector reduction. Leave one real operation for normal dispatch. Stop
//! at the first unsupported operation or failed guard without replaying a
//! completed push, load or store.

use super::*;
use crate::emu::simd_kernels as sk;

#[inline(always)]
fn address(cpu: &Cpu, op: &FastOp, size: usize) -> Option<usize> {
    if op.base > RNONE || op.index > RNONE {
        return None;
    }
    let addr = cpu.faddr(op);
    is_valid_guest_range(addr, size).then_some(addr as usize)
}

/// # Safety
/// The caller checked the current block stamp and the whole instruction
/// budget. As in a loop plan, no precise fault, callback or observer can
/// intervene. All memory operands retain the original width and order.
#[inline(never)]
pub(in crate::emu) unsafe fn run(cpu: &mut Cpu, ops: &[FastOp]) -> usize {
    if !mem::tso() || !mem::tso_vec() {
        return 0;
    }
    let mut done = 0;
    for pair in ops.windows(2) {
        let op = &pair[0];
        if pair[1].kind == K_GENERIC {
            break;
        }
        let (d, s) = ((op.r0 & 15) as usize, (op.r1 & 15) as usize);
        match op.kind {
            K_NOP => {}
            K_PUSH_R | K_POP_R if op.w == 64 => {
                let rsp = cpu.gpr[4];
                let push = op.kind == K_PUSH_R;
                let slot = if push { rsp.wrapping_sub(8) } else { rsp };
                if !is_valid_guest_range(slot, 8) {
                    break;
                }
                if push {
                    let value = cpu.gpr[d];
                    cpu.gpr[4] = slot;
                    unsafe { mem::store_rel(slot as usize, 64, value) };
                } else {
                    let value = unsafe { mem::load_acq(slot as usize, 64) };
                    cpu.gpr[4] = rsp.wrapping_add(8);
                    cpu.rset(op.r0, 64, value);
                }
            }
            K_LEA if op.base <= RNONE && op.index <= RNONE => {
                cpu.rset(op.r0, op.w, cpu.faddr(op));
            }
            K_MOV_RR => cpu.rset(op.r0, op.w, cpu.rget(op.r1, op.w)),
            K_MOV_RI => cpu.rset(op.r0, op.w, op.imm),
            K_MOVZX_RR => cpu.rset(op.r0, op.w, cpu.rget(op.r1, op.x & 63)),
            K_MOV_RM if matches!(op.w, 32 | 64) => {
                let Some(p) = address(cpu, op, usize::from(op.w / 8)) else {
                    break;
                };
                cpu.rset(op.r0, op.w, unsafe { mem::load_acq(p, u32::from(op.w)) });
            }
            K_ALU_RR if op.x == A_XOR && d == s => {
                cpu.update_flags_logic(0, u32::from(op.w));
                cpu.rset(op.r0, op.w, 0);
            }
            K_ALU_RI if op.w == 64 && matches!(op.x, A_ADD | A_SUB) => {
                let value = if op.x == A_ADD {
                    cpu.update_flags_add(cpu.gpr[d], op.imm, 64)
                } else {
                    cpu.update_flags_sub(cpu.gpr[d], op.imm, 64)
                };
                cpu.rset(op.r0, 64, value);
            }
            K_MOVD_XG if matches!(op.imm, 32 | 64) && matches!(op.w, VM_LEG | VM_V128) => {
                let value = cpu.rget(op.r1, op.imm as u8);
                vector::put(cpu, op.r0, op.w, u128::from(value), 0);
            }
            K_VST if op.w >> 4 == 4 => {
                let Some(p) = address(cpu, op, 16) else { break };
                unsafe { mem::store128_rel(p, cpu.xmm[s]) };
            }
            K_VSHUF_RM if op.x & 63 == VS_MOV && op.w >> 4 == 4 && op.w & 3 <= VM_V128 => {
                let Some(p) = address(cpu, op, 16) else { break };
                let value = unsafe { mem::load128_acq(p) };
                vector::put(cpu, op.r0, op.w & 3, value, 0);
            }
            K_VSHUF_RR if op.w <= VM_V256 => {
                let (lo, hi) = match op.x {
                    VS_MOV => (cpu.xmm[s], cpu.ymm_hi[s]),
                    VS_XOR if ((op.imm >> 8) & 15) as usize == s => (0, 0),
                    VS_PSHUFD if op.w != VM_V256 => (sk::pshufd(cpu.xmm[s], op.imm as u8), 0),
                    _ => break,
                };
                vector::put(cpu, op.r0, op.w, lo, hi);
            }
            K_VBROADCAST if op.w >> 4 == 2 && matches!(op.w & 3, VM_V128 | VM_V256) => {
                let value = if op.x & 0x20 != 0 {
                    let Some(p) = address(cpu, op, 4) else { break };
                    unsafe { mem::load_acq(p, 32) as u128 }
                } else {
                    cpu.xmm[s]
                };
                let lane = sk::pbroadcast(value, 32);
                vector::put(cpu, op.r0, op.w & 3, lane, lane);
            }
            K_VZU => cpu.clear_all_ymm_hi(),
            _ => break,
        }
        done += 1;
    }
    if done != 0 {
        FRAME.record(done as u64);
    }
    done
}
