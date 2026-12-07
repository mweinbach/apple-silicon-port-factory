//! Register-only integer SIMD sequences, including the horizontal folds
//! that typically follow a packed loop. The decoder already holds every
//! operand. Cache only a validated prefix length alongside the chain stamp.

use super::*;

mod horizontal;
pub(in crate::emu) use horizontal::FIRST;

pub(in crate::emu) fn prepare(ops: &[FastOp]) -> Option<u16> {
    let mut count = 0;
    // Leave a real instruction for the dispatcher. In particular, never
    // jump past a generic instruction to enter the next block.
    for pair in ops.windows(2) {
        let op = &pair[0];
        if pair[1].kind == K_GENERIC || op.r0 >= 16 || op.r1 >= 16 {
            break;
        }
        let supported = match op.kind {
            // YMM lane insertion/extraction is register-only for w=0.
            // A memory destination is an observable store and ends the run.
            K_YMM_LANE => op.w == 0 && matches!(op.x, 3 | 4),
            K_VZU => true,
            K_MOVD_XG => matches!(op.imm, 32 | 64) && matches!(op.w, VM_LEG | VM_V128),
            K_MOVD_GX => writable(op.r0) && matches!(op.w, 32 | 64),
            K_VSHUF_RR | K_VINT_RR if op.w <= VM_V256 => {
                (op.kind == K_VSHUF_RR && matches!(op.x & 63, VS_MOV | VS_PSHUFD))
                    || Binary::parse(op).is_some()
            }
            _ => false,
        };
        if !supported {
            break;
        }
        count += 1;
    }
    (count >= 3).then_some(count)
}

pub(in crate::emu) fn plan(ops: &[FastOp]) -> Option<(u8, u16)> {
    let count = prepare(ops)?;
    Some(horizontal::prepare(&ops[..usize::from(count)]).unwrap_or((VECTOR_TAG, count)))
}

#[inline]
pub(in crate::emu) fn count(tag: u8, data: u16) -> usize {
    if tag == VECTOR_TAG {
        usize::from(data)
    } else {
        4 + 2 * usize::from(tag - FIRST)
    }
}

#[inline]
pub(in crate::emu) fn execute(cpu: &mut Cpu, ops: &[FastOp], tag: u8, data: u16) {
    debug_assert_eq!(ops.len(), count(tag, data));
    if tag == VECTOR_TAG {
        run(cpu, ops);
    } else {
        horizontal::run(cpu, ops, data);
    }
}

#[inline(always)]
fn apply(op: &FastOp, regs: &[u128; 16]) -> u128 {
    let b = regs[op.r1 as usize];
    if op.kind == K_VSHUF_RR {
        match op.x & 63 {
            VS_MOV => return b,
            VS_PSHUFD => return sk::pshufd(b, op.imm as u8),
            _ => {}
        }
    }
    let a = regs[(op.imm >> 8) as usize & 15];
    Binary::parse(op).unwrap().combine(a, b)
}

/// Called only for an immutable block whose prepared length and routing
/// stamp still match. Read both halves before modifying an aliasing input.
#[inline(never)]
pub(in crate::emu) fn run(cpu: &mut Cpu, ops: &[FastOp]) {
    for op in ops {
        match op.kind {
            K_VZU => cpu.clear_all_ymm_hi(),
            K_YMM_LANE => {
                let src = usize::from(op.r1);
                let upper = op.imm & 1 != 0;
                if op.x == 4 {
                    let lane = if upper { cpu.ymm_hi[src] } else { cpu.xmm[src] };
                    vector::put(cpu, op.r0, VM_V128, lane, 0);
                } else {
                    let keep = ((op.imm >> 8) & 15) as usize;
                    let lane = cpu.xmm[src];
                    let (lo, hi) = if upper {
                        (cpu.xmm[keep], lane)
                    } else {
                        (lane, cpu.ymm_hi[keep])
                    };
                    vector::put(cpu, op.r0, VM_V256, lo, hi);
                }
            }
            K_MOVD_GX => cpu.rset(op.r0, op.w, cpu.xmm[op.r1 as usize] as u64),
            K_MOVD_XG => {
                let src = cpu.rget(op.r1, op.imm as u8);
                vector::put(cpu, op.r0, op.w, u128::from(src), 0);
            }
            _ => {
                let lo = apply(op, &cpu.xmm);
                let hi = if op.w == VM_V256 {
                    apply(op, &cpu.ymm_hi)
                } else {
                    0
                };
                vector::put(cpu, op.r0, op.w, lo, hi);
            }
        }
    }
    VECTOR_PREFIX.record(ops.len() as u64);
}
