//! Preselect a small interpreter handler for each straight-line integer op.
//! The decoder and the handler stream are immutable for a burst. An opcode
//! selects one of 256 fixed rows in the signed image. Guest data cannot
//! choose a target or introduce executable bytes.

use super::*;
use crate::emu::block_cache::zeroed_slice;

mod chain;
mod dispatch;
mod edges;
mod lookups;
mod pending;
pub(in crate::emu) use chain::{prepare_edges, run_chain};
pub(in crate::emu) use edges::Edges;
use pending::Pending;

// Bits 0..4 give the count. Zero is reserved for a single transfer.
// Bit 5 distinguishes these tokens from the register-only handler.
// Bit 6 means the following instruction overwrites all arithmetic flags
// without observing them.
pub(in crate::emu) const FIRST: u8 = BLK_MAX_INSNS as u8;
pub(in crate::emu) const KILLED: u8 = FIRST * 2;
pub(in crate::emu) const LAST: u8 = FIRST | KILLED | (FIRST - 1);
// Region candidates get the first chance at the outer dispatcher. The
// short forms can also be reached inside a scalar chain. Set bit 7 only
// for these two exact tags, preserving the count and the live flags.
pub(in crate::emu) const REGION_CALL: u8 = FIRST | 0x80;
pub(in crate::emu) const REGION_BRANCH: u8 = REGION_CALL + 1;
const _: () = {
    assert!(BLK_MAX_INSNS == 32 && LAST < REGION_CALL);
    assert!(REGION_BRANCH < region::streams::TAG);
};

fn linkable(tag: u8) -> bool {
    matches!(tag, FIRST..=LAST | REGION_CALL | REGION_BRANCH)
}

const MEMORY: u8 = 40;
const LOAD: u8 = MEMORY + 2;

// Bit 7 selects a separate entry for an alternate operation. The low
// byte alone selects the row, leaving both register nibbles intact.
const VARIANT: u8 = 128;
// RSP's mask bit selects ordered width replay. It covers narrow writes
// and explicit frame adjustments. Implicit stack updates leave it alone.
const MIXED_WIDTHS: u16 = 1 << 4;

fn writes_register(op: &FastOp) -> bool {
    match op.kind {
        K_NOP | K_PUSH_R | K_MOV_MR | K_MOV_MI | K_ALU_MI | K_ALU_MR | K_MUL1_R | K_VSHUF_RM
        | K_VST | K_INC_M | K_DEC_M => false,
        K_SHIFT_RCL | K_CMOV_RR if op.w == 64 => false,
        K_BSR_RR | K_BSF_RR | K_TZCNT_RR | K_LZCNT_RR => false,
        K_HI8 => op.r0 != 0x40,
        K_CMPJ_RR | K_CMPJ_RI | K_CMPJ_RM | K_BT_RR | K_BT_RI => false,
        K_ALU_RR | K_ALU_RI | K_ALU_RM => !matches!(op.x & 63, A_CMP | A_TEST),
        _ => true,
    }
}

// SETcc can check an incoming producer at execution time. Once a local
// instruction writes any flags, only a new, complete comparison suffices.
// Even a variable shift is a barrier because its count may be zero.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Comparison {
    Incoming,
    // A local CMP, SUB or TEST proves the exact condition handler.
    Local(u8),
    Unavailable,
}

fn comparison(op: &FastOp, previous: Comparison) -> Comparison {
    match op.kind {
        K_ALU_RR | K_ALU_RI | K_ALU_RM | K_ALU_MI | K_ALU_MR
            if matches!(op.x & 63, A_CMP | A_SUB | A_TEST) =>
        {
            let Some(width) = size(op.w) else {
                return Comparison::Unavailable;
            };
            // Columns correspond to byte, word, dword and qword. A
            // consumer still uses the saved inputs if a MOV, SETcc or
            // CMOV between them overwrote either guest register.
            let rows = if op.x & 63 == A_TEST {
                [228, 229, 232, 233]
            } else {
                [141, 161, 226, 227]
            };
            Comparison::Local(rows[usize::from(width)])
        }
        K_ALU_RR | K_ALU_RI | K_ALU_RM | K_ALU_MI | K_ALU_MR | K_SHIFT_RI | K_SHIFT_RCL
        | K_MUL1_R | K_NEG_R | K_BSR_RR | K_BSF_RR | K_TZCNT_RR | K_LZCNT_RR | K_IMUL_RR
        | K_IMUL_RRI | K_BT_RR | K_BT_RI | K_INC_R | K_DEC_R | K_INC_M | K_DEC_M => {
            Comparison::Unavailable
        }
        _ => previous,
    }
}

fn encode(op: &FastOp, inputs: Comparison) -> Option<(u16, u16)> {
    let local = match inputs {
        Comparison::Local(row) => Some(row),
        _ => None,
    };
    let sub = op.x & 63;
    let wide = u8::from(op.w == 64);
    let mut dst = op.r0;
    let mut src = op.r1;
    let writes = writes_register(op);
    let id = match op.kind {
        K_NOP => 39,
        // Legacy MOV loads preserve the upper lanes. VEX loads must
        // clear them and stay on their existing vector path.
        K_VSHUF_RM | K_VST if op.index <= RNONE && mem::tso_vec() => {
            src = op.base;
            match op.kind {
                K_VSHUF_RM if op.w == (4 << 4 | VM_LEG) && sub == VS_MOV => 96 | VARIANT,
                K_VST if op.w == 4 << 4 => {
                    dst = op.r1;
                    97 | VARIANT
                }
                _ => return None,
            }
        }
        // The index is masked by the operand width. BT is read-only
        // and can use SP as either input. The memory forms stay out.
        K_BT_RR if matches!(op.w, 16 | 32 | 64) => 91 | VARIANT,
        K_BT_RI if matches!(op.w, 16 | 32 | 64) => {
            src = 0;
            93 | VARIANT
        }
        K_SETCC_R
            if inputs != Comparison::Unavailable
                && matches!(op.x, 1..=10 | 13..=16)
                && op.w == 8
                && writable(dst) =>
        {
            src = sub - 1;
            // Without a local proof, check the live producer at the row.
            local.unwrap_or(8 | VARIANT)
        }
        // DIV writes the implicit pair directly, preserving the previous
        // width metadata and arithmetic flags exactly as FastOp does.
        K_MUL1_R if op.x == 2 && matches!(op.w, 32 | 64) => {
            src = wide;
            63 | VARIANT
        }
        // INC and DEC preserve the preceding carry. The otherwise unused
        // operand nibble holds log2(bytes) and a decrement bit. A memory
        // update must be an ordinary, unlocked 64-bit address form.
        K_INC_R | K_DEC_R if writable(dst) && op.imm == 0 => {
            src = size(op.w)? | (u8::from(op.kind == K_DEC_R) << 2);
            64 | VARIANT
        }
        K_INC_M | K_DEC_M if op.base < RNONE && op.index <= RNONE => {
            dst = size(op.w)? | (u8::from(op.kind == K_DEC_M) << 2);
            src = op.base;
            65 | VARIANT
        }
        K_PUSH_R if op.w == 64 => 27 | VARIANT,
        K_POP_R if op.w == 64 && writable(dst) => 94 | VARIANT,
        K_ALU_RI if dst == 4 && op.w == 64 && matches!(sub, A_ADD | A_SUB) => 22 + sub,
        // An ordinary byte or word MOV preserves the upper bits of the
        // destination. Only low-register forms can use the narrow writer.
        K_MOV_RM if writable(dst) && matches!(op.w, 8 | 16) => LOAD | VARIANT,
        K_MOV_MR => {
            dst = op.r1;
            46 + size(op.w)?
        }
        K_HI8 if op.r0 == 0x40 && (0x80..=0x83).contains(&op.r1) && op.w == 8 && sub == 0 => {
            dst = op.r1 & 15;
            46 | VARIANT
        }
        // An absolute dword comparison can use the resolved displacement.
        // Keep segment overrides and 32-bit addressing on the generic path.
        K_ALU_MI | K_ALU_RM | K_CMPJ_RM
            if op.base == RNONE
                && op.index == RNONE
                && op.w == 32
                && matches!(sub, A_CMP | A_TEST) =>
        {
            src = u8::from(op.kind != K_ALU_MI);
            12 | VARIANT
        }
        K_ALU_RR | K_ALU_RI | K_ALU_RM | K_CMPJ_RR | K_CMPJ_RI | K_CMPJ_RM
            if matches!(sub, A_CMP | A_TEST) =>
        {
            let width = size(op.w)?;
            match op.kind {
                K_ALU_RR | K_CMPJ_RR => 64,
                K_ALU_RI | K_CMPJ_RI => 65,
                _ => 66 + width,
            }
        }
        // Reuse the absent destination as an indexed-address bit.
        // The index and the base still pass the memory checks below.
        K_MOV_MI => {
            dst = u8::from(op.index != RNONE);
            70 + size(op.w)?
        }
        K_ALU_MI if matches!(sub, A_ADD | A_SUB | A_OR | A_AND) => {
            // Memory-immediate operations have no register destination.
            // Share each ordered read/write row with a logical operation.
            dst = u8::from(matches!(sub, A_OR | A_AND));
            74 + u8::from(matches!(sub, A_SUB | A_AND)) * 4 + size(op.w)?
        }
        K_ALU_MI if matches!(sub, A_CMP | A_TEST) => 82 + size(op.w)?,
        K_ALU_MR if matches!(sub, A_CMP | A_TEST | A_ADD) => {
            dst = op.r1;
            (if sub == A_ADD { 124 } else { 86 }) + size(op.w)?
        }
        K_ALU_RM
            if writable(dst)
                && matches!(op.w, 8 | 16)
                && matches!(sub, A_AND | A_OR | A_XOR)
                && op.base < RNONE
                && op.index <= RNONE =>
        {
            src = op.base;
            9 | VARIANT
        }
        _ if writable(dst) && matches!(op.w, 8 | 16) => {
            let row = match op.kind {
                K_ALU_RR if sub < A_CMP => sub,
                K_MOV_RR => 5,
                K_NEG_R => 6,
                K_NOT_R => 7,
                K_ALU_RI if sub < A_CMP => 16 + sub,
                K_MOV_RI => 21,
                _ => return None,
            };
            row | VARIANT
        }
        _ if !writable(dst) || !matches!(op.w, 32 | 64) => return None,
        K_ALU_RR if sub < A_CMP => 8 * wide + sub,
        K_MOV_RR => 8 * wide + 5,
        K_ALU_RI if local.is_some() && matches!(sub, A_ADC | A_SBB) && op.imm == 0 => {
            // The source nibble describes width and add vs subtract. The
            // handler snapshots the original carry as the second operand.
            src = wide | (u8::from(sub == A_SBB) << 1);
            61 | VARIANT
        }
        K_IMUL_RR => 14 | VARIANT,
        K_IMUL_RRI => 15 | VARIANT,
        K_NEG_R => 8 * wide + 6,
        K_NOT_R => 8 * wide + 7,
        K_ALU_RI if sub < A_CMP => 16 + 6 * wide + sub,
        K_MOV_RI => 16 + 6 * wide + 5,
        K_SHIFT_RI if sub <= S_SAR && (1..u64::from(op.w)).contains(&op.imm) => 28 + 3 * wide + sub,
        K_SHIFT_RCL if sub <= S_SAR => {
            // CL is implicit. Its old source field can encode the width.
            src = wide;
            34 + sub
        }
        K_HI8 if matches!(sub, 1 | 2) && (0x80..=0x83).contains(&op.r1) => {
            src = op.r1 & 15;
            (if sub == 1 { 37 } else { 60 + 2 * wide }) | VARIANT
        }
        K_MOVZX_RR if matches!(sub, 8 | 16) => 37 + size(sub)?,
        K_BSR_RR | K_BSF_RR | K_TZCNT_RR | K_LZCNT_RR if op.r1 < 16 => {
            // The handler reads the source register from FastOp. The
            // selector nibble carries width, reverse, scan and high index.
            src = wide
                | match op.kind {
                    K_TZCNT_RR => 2,
                    K_BSF_RR => 2 | 4,
                    K_BSR_RR => 4 | 8,
                    _ => 0,
                };
            38 | VARIANT
        }
        K_LEA if wide != 0 && op.base == RNONE && op.index == RNONE => {
            // The decoder has already resolved an IP-relative displacement.
            41 | VARIANT
        }
        K_LEA => MEMORY + wide,
        K_MOVZX_RM if matches!(sub, 8 | 16) => LOAD + size(sub)?,
        // A resolved IP-relative load has no base or index. The source
        // nibble selects MOV r32 (0), MOV r64 (1) or MOVSXD (2).
        K_MOV_RM if op.base == RNONE && op.index == RNONE => 92 | VARIANT,
        K_MOVSX_RM if wide != 0 && op.x == 32 && op.base == RNONE && op.index == RNONE => {
            92 | VARIANT
        }
        K_MOV_RM => LOAD + 2 + wide,
        K_ALU_RM if sub < A_CMP => 50 + 5 * wide + sub,
        K_MOVSX_RR if matches!(sub, 8 | 16) => 60 + 2 * wide + size(sub)?,
        K_MOVSX_RM if matches!(sub, 8 | 16) => 90 + 2 * wide + size(sub)?,
        K_MOVSX_RR if sub == 32 && wide != 0 => 94,
        K_MOVSX_RM if sub == 32 && wide != 0 => 95,
        // A 32-bit conditional move always zero-extends the result and
        // updates last_bits, including when the condition is false.
        K_CMOV_RR if matches!(sub, 1..=10 | 13..=16) && src < 16 => {
            // Share the saved-condition test with SETcc. The unmodified
            // register operand remains in the decoded instruction.
            src = sub - 1;
            local?
        }
        _ => return None,
    };
    if matches!(id & !VARIANT, MEMORY..=59 | 66..=93 | 95 | 124..=127)
        && !matches!(op.kind, K_BT_RR | K_BT_RI)
    {
        if op.index > RNONE {
            return None;
        }
        src = if id == (41 | VARIANT) {
            0
        } else if id == (92 | VARIANT) {
            if op.kind == K_MOVSX_RM {
                2
            } else {
                wide
            }
        } else {
            op.base
        };
    }
    if dst >= 16 || src >= 16 {
        return None;
    }
    // The scalar stream already validated the base register. Give the
    // common base + displacement forms their own rows. Keep indexed,
    // IP-relative and high-byte variants on their original handlers.
    let id = if op.index == RNONE && op.base < RNONE {
        match id {
            MEMORY..=49 => 96 + (id - MEMORY),
            95 => 106, // MOVSXD
            82 => 107, // byte memory-immediate CMP or TEST
            84 => 108, // dword
            85 => 109, // qword
            _ => id,
        }
    } else {
        id
    };
    let token = u16::from_le_bytes([id, dst | (src << 4)]);
    let mask = if !writes {
        0
    } else if op.w < 32 {
        MIXED_WIDTHS
    } else {
        1 << dst
    };
    Some((token, mask))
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

// An immediately preceding register CMP or a self TEST can choose the
// arm in its own row. Keep the tail token too. A longer fused operation
// may consume this row as a suffix and use the ordinary link handler.
fn specialize_branch(token: &mut u16, op: &FastOp, cc: u8) {
    let code = *token as u8;
    if code == 64 && op.kind == K_CMPJ_RR && op.x == A_TEST && op.r0 == op.r1 {
        let id = match cc {
            5 => 110,
            6 => 111,
            9 => 112,
            10 => 113,
            _ => return,
        };
        *token = u16::from_le_bytes([id, op.r0 | ((64 - op.w) / 8) << 4]);
    } else if matches!(code, 64 | 65) && matches!(op.kind, K_CMPJ_RR | K_CMPJ_RI) && op.x == A_CMP {
        let id = match cc {
            3..=8 => 114 + cc - 3,
            13..=16 => 120 + cc - 13,
            _ => return,
        };
        let source = if code == 65 { VARIANT } else { 0 };
        *token = (*token & 0xff00) | u16::from(id | source);
    }
}

fn kills_flags(op: &FastOp) -> bool {
    matches!(op.kind, K_CMPJ_RR | K_CMPJ_RI | K_NEG_R)
        || op.kind == K_SHIFT_RI && op.imm != 0
        || matches!(op.kind, K_ALU_RR | K_ALU_RI) && op.x & 63 <= A_TEST
}

fn token_buffer(tokens: &mut Box<[u16]>, len: usize) -> &mut [u16] {
    if tokens.is_empty() {
        // SAFETY: every bit pattern of u16 is valid. Shared with the
        // register-only interpreter, never allocated for compiled blocks.
        *tokens = unsafe { zeroed_slice(len) };
    }
    tokens
}

/// The caller already recognized a potential region. Retain its normal
/// entry even if a call is indirect or scalar encoding is unavailable.
pub(in crate::emu) fn prepare_region(
    arena: &[FastOp],
    tokens: &mut Box<[u16]>,
    off: usize,
    len: usize,
) -> (u8, u16) {
    let region_only = (region::TAG, 0);
    let dual = match &arena[off..off + len] {
        [call] if call.kind == K_CALL => REGION_CALL,
        [_, branch] if branch.kind == K_JCC => REGION_BRANCH,
        _ => return region_only,
    };
    match prepare(arena, tokens, off, len) {
        Some((tag, 0)) if tag | 0x80 == dual => (dual, 0),
        _ => region_only,
    }
}

pub(in crate::emu) fn prepare(
    arena: &[FastOp],
    tokens: &mut Box<[u16]>,
    off: usize,
    len: usize,
) -> Option<(u8, u16)> {
    if len == 0 || !mem::tso() {
        return None;
    }
    let block = &arena[off..off + len];
    if len == 1 {
        let marker = dispatch::branches::single(&block[0])?;
        token_buffer(tokens, arena.len())[off] = marker;
        return Some((FIRST, 0));
    }
    let mut mask = 0;
    let mut n = 0;
    let mut compare = Comparison::Incoming;
    let mut rows = [0; BLK_MAX_INSNS];
    let mut stack_start = 0;
    for pair in block.windows(2) {
        if pair[1].kind == K_GENERIC {
            break;
        }
        let Some((token, writes)) = encode(&pair[0], compare) else {
            break;
        };
        rows[n] = token;
        if matches!(pair[0].kind, K_PUSH_R | K_POP_R) {
            // Stack rows have no second register. The first row names up to
            // fifteen further identical operations. Preserve every row for
            // exact restart if only the beginning of the span is accessible.
            rows[n] &= !0xf000;
            if n != 0 && n - stack_start < 16 && block[n - 1].kind == pair[0].kind {
                rows[stack_start] += 1 << 12;
            } else {
                stack_start = n;
            }
        }
        compare = comparison(&pair[0], compare);
        mask |= writes;
        n += 1;
    }
    // Even a short prefix can link to a stamped branch target. For
    // partial blocks, amortize dispatch over at least four operations.
    let complete = n + 1 == len
        && matches!(
            block[n].kind,
            K_JCC | K_JMP | K_JMP_R | K_JMP_M | K_CALL | K_CALL_R | K_CALL_M | K_RET
        );
    if n == 0 || (n < 4 && !complete) {
        return None;
    }
    lookups::fuse(&block[..n], &mut rows[..n]);
    if complete && block[n].kind == K_JCC {
        specialize_branch(&mut rows[n - 1], &block[n - 1], block[n].x);
    } else if complete && block[n].kind == K_JMP_R {
        lookups::relative_jump(&block[..n], &mut rows[..n], &block[n]);
    }
    dispatch::frames::fuse(&block[..n], &mut rows[..n]);
    dispatch::bytes::fuse(&block[..n], &mut rows[..n]);
    dispatch::pairs::fuse(&block[..n], &mut rows[..n]);
    if complete && block[n].kind == K_JCC {
        dispatch::indexed::count_byte(&block[..n], &mut rows[..n]);
        dispatch::predicates::fuse(&block[..n], &mut rows[..n], block[n].x);
    } else if complete && block[n].kind == K_JMP {
        dispatch::indexed::advance(&block[..n], &mut rows[..n]);
    }
    let tokens = token_buffer(tokens, arena.len());
    tokens[off..off + n].copy_from_slice(&rows[..n]);
    tokens[off + n] = if complete {
        dispatch::links::tail(&block[..n], &block[n])
    } else {
        0
    };
    let dead = kills_flags(&block[n]);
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
        // With a zero immediate, ADC and SBB are exactly ADD and SUB of
        // the saved input carry (including at signed and unsigned wrap).
        K_ALU_RI if op.x & 63 == A_ADC => {
            cpu.update_flags_add(lhs, rhs, op.w as u32);
        }
        K_ALU_RI if op.x & 63 == A_SBB => {
            cpu.update_flags_sub(lhs, rhs, op.w as u32);
        }
        _ => {
            cpu.alu(op.x & 63, lhs, rhs, op.w as u32);
        }
    }
}

/// # Safety
/// The caller must have validated the arena, matching token span and
/// following instruction in this epoch, with sufficient step budget.
#[inline(always)]
unsafe fn finish(
    cpu: &mut Cpu,
    ops: *const FastOp,
    tag: u8,
    mut writes: u16,
    pending: &mut Pending,
    (left, conditional): (usize, u16),
) -> usize {
    let n = count(tag);
    let done = n - left;
    if cpu.jx.lb_on != 0 {
        if done < n || writes & MIXED_WIDTHS != 0 {
            // Replay metadata only, never guest operations. A narrow
            // write clears any earlier conditional write in the dispatcher.
            writes = 0;
            for op in unsafe { core::slice::from_raw_parts(ops, done) } {
                if writes_register(op) {
                    cpu.last_bits[op.r0 as usize] = W_LAST[(op.w >> 4) as usize];
                }
            }
        }
        writes |= conditional;
        while writes != 0 {
            cpu.last_bits[writes.trailing_zeros() as usize] = 64;
            writes &= writes - 1;
        }
    }
    if done == n && tag & KILLED != 0 {
        pending.clear();
    }
    done
}

#[cfg(test)]
pub(in crate::emu) unsafe fn run(
    cpu: &mut Cpu,
    ops: *const FastOp,
    tokens: *const u16,
    tag: u8,
    writes: u16,
) -> usize {
    unsafe { run_guarded(cpu, ops, tokens, tag, writes, None) }
}

// A test can lower the scalar guard to an address inside its allocation.
// This lets the real handler retire just part of a fused operation.
#[cfg(test)]
#[inline(never)]
pub(super) unsafe fn run_guarded(
    cpu: &mut Cpu,
    ops: *const FastOp,
    tokens: *const u16,
    tag: u8,
    writes: u16,
    last_scalar_address: Option<u64>,
) -> usize {
    if count(tag) == 0 {
        return 0;
    }
    let mut pending = Pending::default();
    let progress = unsafe {
        dispatch::run(
            cpu,
            ops,
            tokens,
            count(tag),
            &mut pending,
            core::ptr::null(),
            &mut dispatch::links::Cursor {
                last_scalar_address,
                ..Default::default()
            },
        )
    };
    let done = unsafe { finish(cpu, ops, tag, writes, &mut pending, progress) };
    unsafe { pending.commit(cpu) };
    done
}
