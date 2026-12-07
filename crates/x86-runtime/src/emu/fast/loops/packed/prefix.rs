//! Integer SIMD prefixes, including unrolled memory reductions and the
//! horizontal folds that typically follow a packed loop. The decoder holds
//! the operands. Only the checked prefix shape accompanies the chain stamp.

use super::*;

mod horizontal;
mod linear;
pub(in crate::emu::fast::loops) const LINEAR: u8 = horizontal::FIRST - 1;
const DOUBLE: u8 = LINEAR - 1;
pub(in crate::emu) const FIRST: u8 = DOUBLE - 1;
const _: () = assert!(scalar::LAST < FIRST);

pub(in crate::emu) fn prepare(ops: &[FastOp]) -> Option<u16> {
    length::<false>(ops)
}

fn length<const MEMORY: bool>(ops: &[FastOp]) -> Option<u16> {
    let mut count = 0;
    // Leave a real instruction for the dispatcher. In particular, never
    // jump past a generic instruction to enter the next block.
    for pair in ops.windows(2) {
        let op = &pair[0];
        if pair[1].kind == K_GENERIC || op.r0 >= 16 {
            break;
        }
        if MEMORY && linear::memory(op) && Address::new(op).is_some() {
            count += 1;
            continue;
        }
        if op.r1 >= 16 {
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
    let Some(count) = prepare(ops) else {
        return linear::plan(ops)
            .map(|data| (LINEAR, data))
            .or_else(|| length::<true>(ops).map(|len| (FIRST, len)));
    };
    // Two adjacent six-instruction XMM trees have two source
    // registers each. Pack both plans and execute in original order.
    if count == 12 {
        if let (Some((_, lo)), Some((_, hi))) = (
            horizontal::prepare(&ops[..6]),
            horizontal::prepare(&ops[6..12]),
        ) {
            return Some((DOUBLE, lo | (hi << 8)));
        }
    }
    Some(horizontal::prepare(&ops[..usize::from(count)]).unwrap_or((VECTOR_TAG, count)))
}

#[inline]
pub(in crate::emu) fn count(tag: u8, data: u16) -> usize {
    if tag == DOUBLE {
        12
    } else if matches!(tag, FIRST | LINEAR | VECTOR_TAG) {
        usize::from(data as u8)
    } else {
        4 + 2 * usize::from((tag - horizontal::FIRST) & 3)
    }
}

/// # Safety
/// The tag and data must have been compiled for this prefix. The same
/// guest memory and routing guarantees as the enclosing burst apply.
#[inline]
pub(in crate::emu) unsafe fn execute(cpu: &mut Cpu, ops: &[FastOp], tag: u8, data: u16) -> usize {
    debug_assert_eq!(ops.len(), count(tag, data));
    if tag == FIRST {
        return unsafe { mixed(cpu, ops) };
    }
    if tag == LINEAR {
        return unsafe { linear::run(cpu, ops, data) };
    }
    if tag == DOUBLE {
        horizontal::run(cpu, &ops[..6], data & 255, false);
        horizontal::run(cpu, &ops[6..], data >> 8, false);
    } else if tag == VECTOR_TAG {
        run(cpu, ops);
    } else {
        horizontal::run(cpu, ops, data, tag >= horizontal::FINAL_PAIR);
    }
    ops.len()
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
        register(cpu, op);
    }
    VECTOR_PREFIX.record(ops.len() as u64);
}

#[inline(always)]
fn register(cpu: &mut Cpu, op: &FastOp) {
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

#[inline(always)]
unsafe fn binary_memory(cpu: &mut Cpu, op: &FastOp, p: usize) {
    let mode = op.w & 3;
    let src = (op.imm >> 8) as usize & 15;
    let (x, y) = unsafe { vector::load(p, mode == VM_V256) };
    let op_kind = Binary::parse(op).expect("checked memory operation");
    let lo = op_kind.combine(cpu.xmm[src], x);
    let hi = if mode == VM_V256 {
        op_kind.combine(cpu.ymm_hi[src], y)
    } else {
        0
    };
    vector::put(cpu, op.r0, mode, lo, hi);
}

// A final incomplete group can interleave its memory operands and
// register tree. Recompute the address after each MOVD to a GPR.
#[inline(never)]
unsafe fn mixed(cpu: &mut Cpu, ops: &[FastOp]) -> usize {
    if !mem::tso_vec() {
        return 0;
    }
    let mut done = 0;
    for op in ops {
        if matches!(op.kind, K_VSHUF_RM | K_VINT_RM) {
            let addr = cpu.faddr(op);
            if !is_valid_guest_range(addr, 1 << (op.w >> 4)) {
                break;
            }
            unsafe { binary_memory(cpu, op, addr as usize) };
        } else {
            register(cpu, op);
        }
        done += 1;
    }
    if done != 0 {
        VECTOR_PREFIX.record(done as u64);
    }
    done
}
