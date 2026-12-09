//! Conditional and unconditional transfers inside the signed dispatch table.
//! The final, unexecuted token in a complete block describes its tail.
//! A condition uses a statically known producer or validates an inherited
//! one at run time. No branch is charged until the next prefix passes
//! every check.

use super::*;

pub(in super::super) fn tail(prefix: &[FastOp], branch: &FastOp) -> u16 {
    // 0xc000 holds register transfers, 0xc020 partial flags, 0xc080
    // zero/sign results, 0xc100 logical results and 0xc800 an inherited compare. Direct jumps,
    // calls and returns have distinct top nibbles.
    // Memory transfers use bits 10 (call), 9 (memory), 8 (absolute).
    // Keep segment overrides and 32-bit address forms on faddr.
    if matches!(branch.kind, K_CALL_M | K_JMP_M) {
        let operand = if branch.base < RNONE && branch.index <= RNONE {
            u16::from(branch.base)
        } else if branch.base == RNONE && branch.index == RNONE {
            1 << 8
        } else {
            return 0;
        };
        return 0xc200 | (u16::from(branch.kind == K_CALL_M) << 10) | operand;
    }
    if branch.kind == K_RET {
        return 0xf000;
    }
    if branch.kind == K_CALL {
        return 0xe000;
    }
    if branch.kind == K_JMP {
        return 0xd000;
    }
    // The register CALL form reads its target before changing RSP.
    if matches!(branch.kind, K_JMP_R | K_CALL_R) {
        return 0xc000 | u16::from(branch.r0 & 15);
    }
    let cc = branch.x & 63;
    if branch.kind != K_JCC || !matches!(cc, 1..=10 | 13..=16) {
        return 0;
    }
    // Restrict the search to rows known to preserve both saved operands.
    // An intervening variable shift or partial flag write ends the proof.
    // A failed memory guard exits before reading this token.
    let Some((distance, previous)) = prefix.iter().rev().enumerate().find(|(_, op)| {
        !matches!(
            op.kind,
            K_NOP
                | K_CMOV_RR
                | K_SETCC_R
                | K_MOV_RR
                | K_MOV_RI
                | K_MOV_RM
                | K_MOV_MR
                | K_MOV_MI
                | K_VSHUF_RM
                | K_VST
                | K_MOVSX_RR
                | K_MOVSX_RM
                | K_MOVZX_RR
                | K_MOVZX_RM
                | K_LEA
                | K_HI8
                | K_PUSH_R
                | K_POP_R
                | K_NOT_R
        )
    }) else {
        // No operation here wrote flags. Validate the incoming
        // producer dynamically before using its saved operands.
        return 0xc800 | u16::from(cc - 1);
    };
    if let Some(token) = branches::result(previous, cc, distance == 0) {
        return token;
    }
    // The signed rows preserve the underlying operands and write a
    // two-bit override for each partial flag. Link only when the most
    // recent producer definitely supplied the one flag this branch reads.
    let partial_bit = match (previous.kind, cc) {
        (K_IMUL_RR | K_IMUL_RRI, 1 | 2) => Some(20),
        (
            K_BT_RR | K_BT_RI | K_IMUL_RR | K_IMUL_RRI | K_BSF_RR | K_TZCNT_RR | K_LZCNT_RR,
            3 | 4,
        ) => Some(16),
        (K_BSF_RR | K_BSR_RR | K_TZCNT_RR | K_LZCNT_RR, 5 | 6) => Some(18),
        _ => None,
    };
    if let Some(bit) = partial_bit {
        return 0xc020 | bit | (u16::from(cc & 1 == 0) << 6);
    }
    if !matches!(
        previous.kind,
        K_CMPJ_RR | K_CMPJ_RI | K_CMPJ_RM | K_ALU_RR | K_ALU_RI | K_ALU_MR | K_ALU_MI | K_ALU_RM
    ) {
        return 0;
    }
    let operation = match previous.x & 63 {
        A_SUB | A_CMP | A_SBB => 0,
        A_TEST | A_AND => 1,
        A_ADD | A_ADC => 2,
        sub @ (A_XOR | A_OR) => {
            return 0xc100 | (u16::from(sub == A_OR) << 4) | u16::from(cc - 1);
        }
        _ => return 0,
    };
    // For ADC/SBB with immediate zero the saved RHS is the input carry.
    // Only this form is admitted by encode(). Bits 15:14 select SUB, TEST,
    // ADD or an unconditional transfer. The low 11 bits are a truth table.
    let table = if operation == 2 { &ADD } else { &SUB };
    table[usize::from(cc - 1)] | (u16::from((64 - previous.w) / 8) << 11) | (operation << 14)
}

// NZCV never exceeds 0b1010. N and Z are disjoint. Negative signed
// overflow from a positive minuend minus a negative operand or two
// positive addends has C=0. TEST compares its result against zero.
pub(super) const SUB: [u16; 16] = conditions(false);
const ADD: [u16; 16] = conditions(true);
const fn conditions(adding: bool) -> [u16; 16] {
    let mut table = [0; 16];
    let mut bits = 0;
    while bits <= 10 {
        let (s, z, o) = (bits & 8 != 0, bits & 4 != 0, bits & 1 != 0);
        let c = (bits & 2 != 0) == adding;
        let less = s != o;
        let conds = [
            o,
            !o,
            c,
            !c,
            z,
            !z,
            c || z,
            !c && !z,
            s,
            !s,
            false,
            false,
            less,
            !less,
            less || z,
            !less && !z,
        ];
        let mut i = 0;
        while i < 16 {
            table[i] |= (conds[i] as u16) << bits;
            i += 1;
        }
        bits += 1;
    }
    table
}

#[repr(C)]
pub(in super::super) struct Graph {
    index: *const BlkEntry,
    ops: *const FastOp,
    stream: *const u16,
    slots: u32,
    capacity: u32,
    stamp: u64,
    factor: u64,
    bank: edges::Bank,
}

impl Graph {
    pub(in super::super) fn new(cache: &BlockCache, epoch: u32) -> Self {
        Self {
            index: cache.index.as_ptr(),
            ops: cache.ops.as_ptr(),
            stream: cache.arm_tokens.as_ptr(),
            slots: cache.index.len() as u32,
            capacity: cache.ops.len().min(cache.arm_tokens.len()) as u32,
            stamp: u64::from(epoch) << 32,
            factor: BlockCache::SLOT_FACTOR,
            bank: cache
                .scalar_edges
                .bank(epoch != 0 && epoch == cache.fast_gen),
        }
    }
}

#[derive(Default)]
pub(in super::super) struct Cursor {
    pub entry: *const BlkEntry,
    /// Remaining steps after this entry's prefix and one more instruction.
    pub budget: u32,
    pub links: u32,
    /// A consumed memory operand whose successor failed a later check.
    pub loaded_target: Option<u64>,
    /// Exercise an upper-bound exit with ordinary, allocated test memory.
    #[cfg(test)]
    pub last_scalar_address: Option<u64>,
}

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<BlkEntry>() == 32);
    assert!(offset_of!(BlkEntry, ip) == 0 && offset_of!(BlkEntry, off) == 8);
    assert!(offset_of!(BlkEntry, len) == 12 && offset_of!(BlkEntry, burst_tag) == 13);
    assert!(offset_of!(BlkEntry, gen) == 16 && offset_of!(BlkEntry, fast_gen) == 20);
    assert!(offset_of!(BlkEntry, taken_slot) == 24 && offset_of!(BlkEntry, fall_slot) == 28);
    assert!(offset_of!(FastOp, kind) == 24);
    assert!(offset_of!(FastOp, ip) == 0 && offset_of!(FastOp, len) == 25);
    assert!(offset_of!(Graph, index) == 0 && offset_of!(Graph, ops) == 8);
    assert!(offset_of!(Graph, stream) == 16 && offset_of!(Graph, slots) == 24);
    assert!(offset_of!(Graph, capacity) == 28 && offset_of!(Graph, stamp) == 32);
    assert!(offset_of!(Graph, factor) == 40 && offset_of!(Graph, bank) == 48);
    assert!(FIRST == 32 && LAST == 127 && cfg!(target_endian = "little"));
};

// Run only after the target and budget pass. As in run_chain, check
// the complete stack slot before changing RSP, then store the real
// return address with the ordering and width of mem::store_rel.
// No further admission check may exit after this point.
macro_rules! push_return {
    ($len:literal) => {
        concat!(
            "ldr {memo}, [{regs}, #32]\nsub {memo}, {memo}, #8\n",
            "sub {key}, {memo}, #16, lsl #12\ncmp {key}, {limit}\nb.hi 119f\n",
            "ldr {key}, [{op}]\nldrb ",
            $len,
            ", [{op}, #25]\n",
            "add {key}, {key}, ",
            $len,
            ", uxtw\n",
            "str {memo}, [{regs}, #32]\ntst {memo}, #7\nb.ne 301f\n",
            "stlr {key}, [{memo}]\nb 302f\n",
            "301: dmb ish\nstr {key}, [{memo}]\n302:\n",
        )
    };
}
pub(super) use push_return;

// One masked FastOp address finds both records. The taken arm is the
// second record. Give each outcome its own native dispatch site so the
// host predictor sees separate histories. A miss must publish only to
// the selected record, including when the other arm already has a hit.
macro_rules! fetch {
    (fall) => {
        links::fetch!(691, 0, 132)
    };
    (taken) => {
        links::fetch!(692, 16, 693)
    };
    ($disabled:literal, $offset:literal, $miss:literal) => {
        concat!(
            "cbz {bank}, ",
            $disabled,
            "f\n",
            "and {tmp}, {op}, #{edge_mask}\nadd {memo}, {bank}, {tmp}\n",
            "ldp {tmp}, {v}, [{memo}, #",
            $offset,
            "]\n",
            "add {key}, {generation}, {op:w}, uxtw\n",
            "cmp {key}, {tmp}, lsr #16\nb.ne ",
            $miss,
            "f\n"
        )
    };
}
pub(super) use fetch;

// Bit 39 is local to the source handler. For CALL it proves SETUP
// with the just-pushed RSP in memo. Bypass the indirect table branch,
// entering at the callee's own stack guard.
macro_rules! enter_frame {
    () => {
        "tbz {v}, #39, 665f\nubfx {s:w}, {tok:w}, #12, #4\nubfx {d:w}, {tok:w}, #8, #4\nb 371b\n665:\n"
    };
}
pub(super) use enter_frame;

macro_rules! cached {
    ($arm:ident $(, $commit:expr_2021)? $(; $jump:expr_2021)?) => {
        concat!(
            links::fetch!($arm),
            // op names the branch. stream points just past its token.
            // The new entry consumes its first token from this record,
            // so both cursors advance by the same number of entries.
            // The current prefix and branch are already reserved. Need
            // strictly more than the new prefix. Keep the old budget
            // intact until the stack guard (if any) has also passed.
            "ubfx {s}, {v}, #32, #5\n",
            "subs {d:w}, {budget:w}, {s:w}\nb.ls 119f\n",
            $($commit,)?
            "add {current}, {current}, {v}, asr #40\n",
            "add {op}, {op}, {v:w}, sxtw #4\nadd {stream}, {stream}, {v:w}, sxtw\n",
            "mov {left}, {s}\nsub {budget:w}, {d:w}, #1\nadd {links:w}, {links:w}, #1\n",
            "uxth {tok:w}, {tmp:w}\n",
            $($jump,)?
            select!(ready),
        )
    };
}
pub(super) use cached;

// Only scratch registers change on a miss. Parity uses Rust. Rows that
// already read the tail branch to 117. Fused handlers enter at the top,
// checking for a partial prefix before consuming the remaining token.
macro_rules! follow {
    () => {
        concat!(
            "cbnz {left}, 119f\nldrh {tok:w}, [{stream}], #2\n",
            "117: cbz {graph}, 119f\ncmp {tok:w}, #13, lsl #12\n",
            "b.eq 107f\nb.hi 303f\ncbz {tok:w}, 119f\n",
            "tbnz {tok:w}, #15, 110f\n",
            "ubfx {tmp}, {tok}, #11, #3\nlsl {tmp}, {tmp}, #3\n",
            "lsl {d}, {pa}, {tmp}\nlsl {s}, {pb}, {tmp}\n",
            "tbz {tok:w}, #14, 105f\nand {d}, {d}, {s}\nmov {s}, xzr\n",
            "105: cmp {d}, {s}\n106: mrs {tmp}, nzcv\nlsr {tmp}, {tmp}, #28\n",
            "lsr {tmp}, {tok}, {tmp}\ntbnz {tmp:w}, #0, 107f\n",
            // Even a null bank can use full validation if chaining is
            // enabled. A null graph must exit before any graph access.
            "108: ",
            links::cached!(fall),
            "107: ",
            links::cached!(taken),
            branch_table!(branch_exits),
            predicates::low!(branch_exits),
            predicates::high!(branch_exits),
            branch_exits!(516, 515),
            branch_exits!(518, 517),
            predicates::memory!(branch_exits),
            // A warm direct call still guards and writes a new stack slot.
            "303: tbnz {tok:w}, #12, 305f\n",
            links::cached!(taken, links::push_return!("{tok:w}"); links::enter_frame!()),
            // No bank means no cached record to update. The dedicated
            // conditional rows can also arrive here with a null graph.
            "692: cbz {graph}, 119f\nmov {memo}, xzr\nb 133f\n",
            // Move to the chosen half before publishing a taken edge.
            "693: add {memo}, {memo}, #16\nb 133f\n",
            "691: cbz {graph}, 119f\nmov {memo}, xzr\n",
            "132: ldr {tmp:w}, [{current}, #28]\nldr {target}, [{op}]\n",
            "ldrb {d:w}, [{op}, #25]\nadd {target}, {target}, {d}\nb 112f\n",
            "110: tbnz {tok:w}, #14, 111f\n",
            "ubfx {tmp}, {tok}, #11, #3\nlsl {tmp}, {tmp}, #3\n",
            "lsl {d}, {pa}, {tmp}\nlsl {s}, {pb}, {tmp}\ncmn {d}, {s}\nb 106b\n",
            "111: tbnz {tok:w}, #7, 876f\ntbnz {tok:w}, #5, 116f\ntbnz {tok:w}, #11, 454f\n",
            "tbnz {tok:w}, #9, 310f\ntbnz {tok:w}, #8, 457f\n",
            // Returns fall through to their own dispatch site. A register
            // or memory transfer reaches 365 with a freshly read target.
            self::indirect::read_target!(),
            self::indirect::lookup!(self::indirect::pop_return!()),
            "365:",
            self::indirect::lookup!(self::indirect::call_if_needed!()),
            "133: ldr {tmp:w}, [{current}, #24]\nldr {target}, [{op}, #16]\n",
            // A zero hint becomes an out-of-range index.
            "112: sub {tmp:w}, {tmp:w}, #1\n113: ldr {v:w}, [{graph}, #24]\n",
            "cmp {tmp:w}, {v:w}\nb.hs 119f\n",
            "ldr {addr}, [{graph}]\nadd {addr}, {addr}, {tmp}, lsl #5\n",
            "ldr {d}, [{addr}]\ncmp {d}, {target}\nb.ne 119f\n",
            "ldr {d}, [{addr}, #16]\nldr {s}, [{graph}, #32]\n",
            "cmp {d}, {s}\nb.ne 119f\n",
            "ldrb {tok:w}, [{addr}, #13]\ntbz {tok:w}, #5, 119f\n",
            // High stamps belong to other plans except the two
            // short region candidates with an independent scalar stream.
            "tbz {tok:w}, #7, 895f\nsub {tmp:w}, {tok:w}, #{region_call}\n",
            "cmp {tmp:w}, #1\nb.hi 119f\n",
            // As in run_chain, leave a possible counting-loop backedge
            // to the region runner. Do not publish it as a direct hit.
            "ldrb {tmp:w}, [{op}, #24]\ncmp {tmp:w}, #{cond_branch}\nb.ne 895f\n",
            "ldrb {tmp:w}, [{op}, #31]\ncmp {tmp:w}, #6\nb.ne 895f\n",
            "ldr {tmp}, [{op}]\ncmp {target}, {tmp}\nb.lo 119f\n",
            "895: ands {tok:w}, {tok:w}, #31\nb.ne 452f\n",
            "ldrh {d:w}, [{addr}, #12]\nbic {d:w}, {d:w}, #0x8000\nmov {s:w}, #{single_stamp}\ncmp {d:w}, {s:w}\nb.ne 119f\n452:\n",
            "ldrb {d:w}, [{addr}, #12]\ncmp {tok:w}, {d:w}\nb.hs 119f\n",
            // A partial prefix must never link. Its spare instruction
            // belongs to the outer interpreter. Try reserving the next
            // prefix only after proving we are at a real terminator.
            "ldrh {d:w}, [{current}, #12]\nubfx {tmp:w}, {d:w}, #8, #5\n",
            "and {d:w}, {d:w}, #255\nadd {tmp:w}, {tmp:w}, #1\n",
            "cmp {d:w}, {tmp:w}\nb.ne 119f\n",
            "subs {d:w}, {budget:w}, {tok:w}\nb.ls 119f\n",
            "ldr {tmp:w}, [{addr}, #8]\nldr {s:w}, [{graph}, #28]\n",
            "add {v}, {tmp}, {tok}\ncmp {v}, {s}\nb.hs 119f\n",
            "ldr {s}, [{graph}, #8]\nadd {s}, {s}, {tmp}, lsl #5\n",
            "ldr {v}, [{s}]\ncmp {v}, {target}\nb.ne 119f\n",
            "ldr {v}, [{graph}, #16]\nadd {stream}, {v}, {tmp}, lsl #1\n",
            branches::validate_single!(),
            "cbz {memo}, 134f\nlsr {v}, {key}, #48\ncbnz {v}, 460f\n",
            // Direct payload, low to high: signed 32-bit token byte
            // distance, 5-bit prefix length, 3 handler-specific bits,
            // signed 24-bit slot byte distance. The arenas have at most
            // 2^20 FastOps and 2^18 slots. A FastOp is 16 times
            // the size of a token. The signed shift handles back edges.
            "sub {tmp:w}, {s:w}, {op:w}\nasr {tmp:w}, {tmp:w}, #4\n",
            "ldrh {v:w}, [{stream}]\nbfi {tmp}, {tok}, #32, #5\nbfi {tmp}, {v}, #48, #16\n",
            // Temporarily keep the first token in the top halfword.
            // Specialize only the proved direct edge. A CALL can enter
            // SETUP with the freshly published RSP and skip one BR.
            "and {target:w}, {v:w}, #255\ncmp {target:w}, #{frame_setup}\nb.ne 377f\n",
            "ldrb {v:w}, [{op}, #24]\ncmp {v:w}, #{call_op}\nb.ne 366f\n",
            "orr {tmp}, {tmp}, #0x2000000000000\norr {tmp}, {tmp}, #0x8000000000\nb 366f\n",
            self::indexed::specialize!(),
            "lsr {v}, {tmp}, #48\norr {key}, {v}, {key}, lsl #16\n",
            "and {tmp}, {tmp}, #0xffffffffff\nsub {v}, {addr}, {current}\n",
            "orr {tmp}, {tmp}, {v}, lsl #40\nb 461f\n",
            // An indirect entry is shared by every caller. Store absolute
            // op and slot indices and the unmodified first token.
            "460: ldr {v}, [{graph}]\nsub {v}, {addr}, {v}\nlsr {v}, {v}, #5\n",
            "bfi {tmp}, {v}, #21, #19\nldrh {v:w}, [{stream}]\n",
            "bfi {tmp}, {tok}, #40, #5\nbfi {tmp}, {v}, #48, #16\n",
            "461: stp {key}, {tmp}, [{memo}]\n",
            // The stack operation belongs to the current terminator.
            "134: cmp {left}, #32\nb.ls 309f\n",
            self::indirect::pop_return!(),
            "b 304f\n",
            "309: ldrb {v:w}, [{op}, #24]\ncmp {v:w}, #{call_op}\n",
            "ccmp {v:w}, #{call_reg}, #4, ne\nccmp {v:w}, #{call_mem}, #4, ne\n",
            "b.ne 304f\n",
            links::push_return!("{v:w}"),
            "304: mov {op}, {s}\nmov {left}, {tok}\nmov {current}, {addr}\n",
            "sub {budget:w}, {d:w}, #1\nadd {links:w}, {links:w}, #1\n",
            select!(),
            // The low five bits give the saved flag's value position.
            // Bit 6 inverts it for JNO, JAE and JNE.
            "116: and {tmp:w}, {tok:w}, #31\nlsr {tmp}, {written}, {tmp}\n",
            "eor {tmp:w}, {tmp:w}, {tok:w}, lsr #6\ntbnz {tmp:w}, #0, 107b\nb 108b\n",
            branches::inherited!(),
            branches::logical!(),
            branches::result_branch!(),
            "119:"
        )
    };
}
pub(super) use follow;
