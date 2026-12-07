//! Mixed scalar and vector frame instructions before a warm loop or after
//! a vector reduction. Leave one real operation for normal dispatch. Stop
//! at the first unsupported operation or failed guard without replaying a
//! completed push, load or store.

use super::*;
use crate::emu::simd_kernels as sk;

// A direct loop entry uses at most 31 setup instructions. Split
// entries store a second block length in byte 1 (at most 32), so
// bit 15 distinguishes a prepared broadcast without adding a slot.
const BROADCAST: u16 = 1 << 15;
const _: () = assert!(BLK_MAX_INSNS == 32);

pub(in crate::emu) fn prepare(ops: &[FastOp]) -> Option<u16> {
    if ops.len() >= BLK_MAX_INSNS {
        return None;
    }
    let start = ops.iter().position(|op| op.kind == K_MOVD_XG)?;
    let [mov, splat, zero, read, tail @ ..] = &ops[start..] else {
        return None;
    };
    if mov.imm != 32
        || !matches!(mov.w, VM_LEG | VM_V128)
        || mov.r0 >= 16
        || mov.r1 >= 16
        || splat.r1 != mov.r0
        || splat.r0 >= 16
        || (zero.kind, zero.w, zero.x) != (K_ALU_RR, 32, A_XOR)
        || zero.r0 != zero.r1
        || zero.r0 >= 16
        || (read.kind, read.w) != (K_MOV_RM, 64)
        || read.r0 >= 16
        || read.base > RNONE
        || read.index > RNONE
    {
        return None;
    }
    let mode = match splat.kind {
        K_VSHUF_RR
            if splat.x == VS_PSHUFD
                && splat.imm as u8 == 0
                && matches!(splat.w, VM_LEG | VM_V128) =>
        {
            splat.w
        }
        K_VBROADCAST
            if splat.x & 0x20 == 0
                && splat.w >> 4 == 2
                && matches!(splat.w & 3, VM_V128 | VM_V256) =>
        {
            splat.w & 3
        }
        _ => return None,
    };
    let copies = tail
        .iter()
        .take_while(|op| {
            (op.kind, op.w, op.x, op.r1) == (K_VSHUF_RR, mode, VS_MOV, splat.r0) && op.r0 < 16
        })
        .count();
    if copies == 0 || !tail[copies..].iter().all(|op| op.kind == K_NOP) {
        return None;
    }
    Some(BROADCAST | ((copies as u16) << 10) | ((start as u16) << 5) | ops.len() as u16)
}

#[inline]
pub(in crate::emu) fn length(data: u16) -> usize {
    usize::from(if data & BROADCAST != 0 {
        data & 31
    } else {
        data
    })
}

/// # Safety
/// The routing stamp must still own both the setup and its cached recipe.
/// The memory and budget requirements of run apply to the whole prefix.
#[inline]
pub(in crate::emu) unsafe fn enter(cpu: &mut Cpu, ops: &[FastOp], data: u16) -> usize {
    if data & BROADCAST == 0 {
        return unsafe { run(cpu, ops) };
    }
    unsafe { broadcast(cpu, ops, data) }
}

#[inline(never)]
unsafe fn broadcast(cpu: &mut Cpu, ops: &[FastOp], data: u16) -> usize {
    let at = usize::from((data >> 5) & 31);
    let n = usize::from((data >> 10) & 31);
    debug_assert!(n > 0 && length(data) + 1 == ops.len());
    if at != 0 {
        let done = unsafe { run(cpu, &ops[..=at]) };
        if done != at {
            return done;
        }
    } else if !mem::tso() || !mem::tso_vec() {
        return 0;
    }
    let seed = &ops[at..at + 4 + n];
    let (mov, splat, zero, read) = (&seed[0], &seed[1], &seed[2], &seed[3]);
    let value = u128::from(cpu.gpr[usize::from(mov.r1)] as u32);
    let lane = sk::pbroadcast(value, 32);
    let mode = splat.w & 3;
    if mov.r0 != splat.r0 || (mov.w != VM_LEG && mode == VM_LEG) {
        vector::put(cpu, mov.r0, mov.w, value, 0);
    }
    vector::put(cpu, splat.r0, mode, lane, lane);
    cpu.update_flags_logic(0, 32);
    cpu.rset(zero.r0, 32, 0);
    let Some(p) = address(cpu, read, 8) else {
        FRAME.record(3);
        return at + 3;
    };
    cpu.rset(read.r0, 64, unsafe { mem::load_acq(p, 64) });
    for op in &seed[4..] {
        vector::put(cpu, op.r0, mode, lane, lane);
    }
    FRAME.record((ops.len() - 1 - at) as u64);
    ops.len() - 1
}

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
            K_SHIFT_RI
                if matches!(op.w, 32 | 64)
                    && matches!(op.x, S_SHL | S_SHR | S_SAR)
                    && (1..u64::from(op.w)).contains(&op.imm) =>
            {
                let value = cpu.shift(op.x, cpu.gpr[d], op.imm as u32, op.w);
                cpu.rset(op.r0, op.w, value);
            }
            K_ALU_RR if op.w == 64 && op.x == A_OR => {
                let result = cpu.gpr[d] | cpu.gpr[s];
                cpu.update_flags_logic(result, 64);
                cpu.rset(op.r0, 64, result);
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
