//! Preselect a small interpreter handler for each straight-line integer op.
//! The decoder and the handler stream are immutable for a burst. An opcode
//! selects one of 64 fixed rows in the signed image. Guest data cannot
//! choose a target or introduce executable bytes.

use super::*;
use crate::emu::block_cache::zeroed_slice;

mod dispatch;

// Bits 0..4 give the count. Bit 5 distinguishes a scalar prefix from the
// older register-only handler. Bit 6 means the following instruction
// unconditionally overwrites all arithmetic flags without observing them.
pub(in crate::emu) const FIRST: u8 = BLK_MAX_INSNS as u8;
pub(in crate::emu) const KILLED: u8 = FIRST * 2;
pub(in crate::emu) const LAST: u8 = FIRST | KILLED | (FIRST - 1);
const _: () = assert!(BLK_MAX_INSNS == 32 && LAST < VECTOR_TAG);

const MEMORY: u8 = 40;
const LOAD: u8 = MEMORY + 2;

fn encode(op: &FastOp) -> Option<(u16, u16)> {
    let sub = op.x & 63;
    let wide = u8::from(op.w == 64);
    let mut dst = op.r0;
    let mut src = op.r1;
    let mut writes = true;
    let id = match op.kind {
        K_NOP => {
            writes = false;
            39
        }
        K_MOV_MR => {
            dst = op.r1;
            writes = false;
            46 + size(op.w)?
        }
        _ if !writable(dst) || !matches!(op.w, 32 | 64) => return None,
        K_ALU_RR if sub < A_CMP => 8 * wide + sub,
        K_MOV_RR => 8 * wide + 5,
        K_NEG_R => 8 * wide + 6,
        K_NOT_R => 8 * wide + 7,
        K_ALU_RI if sub < A_CMP => 16 + 6 * wide + sub,
        K_MOV_RI => 16 + 6 * wide + 5,
        K_SHIFT_RI if sub <= S_SAR && (1..u64::from(op.w)).contains(&op.imm) => 28 + 3 * wide + sub,
        // At count zero a 64-bit shift would leave last_bits unmodified.
        K_SHIFT_RCL if sub <= S_SAR && op.w == 32 => 34 + sub,
        K_MOVZX_RR if matches!(sub, 8 | 16) => 37 + size(sub)?,
        K_LEA => MEMORY + wide,
        K_MOVZX_RM if matches!(sub, 8 | 16) => LOAD + size(sub)?,
        K_MOV_RM => LOAD + 2 + wide,
        K_ALU_RM if sub < A_CMP => 50 + 5 * wide + sub,
        K_MOVSX_RR if matches!(sub, 8 | 16) => 60 + 2 * wide + size(sub)?,
        _ => return None,
    };
    if (MEMORY..60).contains(&id) {
        if op.index > RNONE {
            return None;
        }
        src = op.base;
    }
    if dst >= 16 || src >= 16 {
        return None;
    }
    let token = u16::from_le_bytes([dst | (src << 4), id]);
    Some((token, if writes { 1 << dst } else { 0 }))
}

fn size(w: u8) -> Option<u8> {
    match w {
        8 => Some(0),
        16 => Some(1),
        32 => Some(2),
        64 => Some(3),
        _ => None,
    }
}

pub(in crate::emu) fn prepare(
    arena: &[FastOp],
    tokens: &mut Box<[u16]>,
    off: usize,
    len: usize,
) -> Option<(u8, u16)> {
    if len <= 4 || !mem::tso() {
        return None;
    }
    let block = &arena[off..off + len];
    let mut mask = 0;
    let mut n = 0;
    let mut rows = [0; BLK_MAX_INSNS];
    for pair in block.windows(2) {
        if pair[1].kind == K_GENERIC {
            break;
        }
        let Some((token, writes)) = encode(&pair[0]) else {
            break;
        };
        rows[n] = token;
        mask |= writes;
        n += 1;
    }
    if n < 4 {
        return None;
    }
    if tokens.is_empty() {
        // SAFETY: every bit pattern of u16 is valid. Shared with the
        // register-only interpreter, never allocated for compiled blocks.
        *tokens = unsafe { zeroed_slice(arena.len()) };
    }
    tokens[off..off + n].copy_from_slice(&rows[..n]);
    let next = block[n];
    let dead = matches!(next.kind, K_CMPJ_RR | K_CMPJ_RI | K_NEG_R | K_SHIFT_RI)
        || (matches!(next.kind, K_ALU_RR | K_ALU_RI) && next.x & 63 <= A_TEST);
    Some((FIRST | n as u8 | if dead { KILLED } else { 0 }, mask))
}

#[inline]
pub(in crate::emu) fn count(tag: u8) -> usize {
    usize::from(tag & (FIRST - 1))
}

#[inline(never)]
fn flags(cpu: &mut Cpu, op: &FastOp, lhs: u64, rhs: u64) {
    match op.kind {
        K_SHIFT_RI | K_SHIFT_RCL => {
            cpu.shift(op.x & 63, lhs, rhs as u32, op.w);
        }
        K_NEG_R => {
            cpu.update_flags_sub(0, lhs, op.w as u32);
        }
        _ => {
            cpu.alu(op.x & 63, lhs, rhs, op.w as u32);
        }
    }
}

/// # Safety
/// The caller must have validated the arena, matching token span and
/// following instruction in this epoch, with sufficient step budget.
#[inline(never)]
pub(in crate::emu) unsafe fn run(
    cpu: &mut Cpu,
    ops: *const FastOp,
    tokens: *const u16,
    tag: u8,
    mut writes: u16,
) -> usize {
    let n = count(tag);
    let (done, producer, lhs, rhs) = unsafe { dispatch::run(&mut cpu.gpr, ops, tokens, n) };
    if done < n {
        // An address guard stopped before the access. Only the successful
        // prefix has defined registers. No guest access is repeated.
        writes = 0;
        for op in unsafe { core::slice::from_raw_parts(ops, done) } {
            if !matches!(op.kind, K_NOP | K_MOV_MR) {
                writes |= 1 << op.r0;
            }
        }
    }
    if cpu.jx.lb_on != 0 {
        while writes != 0 {
            cpu.last_bits[writes.trailing_zeros() as usize] = 64;
            writes &= writes - 1;
        }
    }
    if !producer.is_null() && (done < n || tag & KILLED == 0) {
        // The dispatcher only copies the current FastOp pointer here.
        flags(cpu, unsafe { &*producer }, lhs, rhs);
    }
    SCALAR_PREFIX.record(done as u64);
    done
}
