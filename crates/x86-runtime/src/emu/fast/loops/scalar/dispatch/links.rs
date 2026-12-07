//! Conditional and unconditional transfers inside the signed dispatch table.
//! The final, unexecuted token in a complete block describes its tail.
//! A condition uses a statically known producer or validates an inherited
//! one at run time. No branch is charged until the next prefix passes
//! every check.

use super::*;

pub(in super::super) fn tail(prefix: &[FastOp], branch: &FastOp) -> u16 {
    // 0xc000 holds register transfers, 0xc020 partial flags, 0xc100
    // logical results and 0xc800 an inherited compare. Direct jumps,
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
    let Some(previous) = prefix.iter().rev().find(|op| {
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
    sides: [edges::Side; 2],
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
            sides: cache
                .scalar_edges
                .sides(epoch != 0 && epoch == cache.fast_gen),
        }
    }
}

#[derive(Default)]
pub(in super::super) struct Cursor {
    pub entry: *const BlkEntry,
    pub budget: u32,
    pub links: u32,
    /// A consumed memory operand whose successor failed a later check.
    pub loaded_target: Option<u64>,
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
    assert!(offset_of!(Graph, factor) == 40 && offset_of!(Graph, sides) == 48);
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

// Both banks use the same proof. Give each outcome its own final
// indirect branch so the host predictor can distinguish the next rows.
macro_rules! cached {
    ($bank:literal $(, $commit:expr_2021)?) => {
        concat!(
            "ldp {memo}, {key}, [{graph}, #",
            $bank,
            "]\n",
            "cbz {memo}, 132f\nubfx {tmp}, {op}, #5, #{edge_bits}\nbfi {key}, {op}, #0, #32\n",
            "add {memo}, {memo}, {tmp}, lsl #4\nldp {tmp}, {v}, [{memo}]\n",
            "cmp {tmp}, {key}\nb.ne 132f\n",
            // op names the branch. stream points just past its token.
            // The new entry consumes its first token from this record,
            // so those two cursors advance by the very same distance.
            "ldrb {d:w}, [{current}, #12]\nubfx {s}, {v}, #40, #5\n",
            "sub {d:w}, {budget:w}, {d:w}\ncmp {d:w}, {s:w}\nb.ls 119f\n",
            "sbfx {addr}, {v}, #21, #19\nsbfx {tmp}, {v}, #0, #21\n",
            $($commit,)?
            "add {current}, {current}, {addr}, lsl #5\n",
            "add {op}, {op}, {tmp}, lsl #5\nadd {stream}, {stream}, {tmp}, lsl #1\n",
            "mov {left}, {s}\nmov {budget:w}, {d:w}\nadd {links:w}, {links:w}, #1\n",
            "lsr {tok}, {v}, #48\n",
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
            // The selected bank supplies the generation and arm. A null
            // bank or a key miss goes through full validation below.
            "108: ",
            links::cached!(48),
            "107: ",
            links::cached!(64),
            branch_table!(branch_exits),
            // A warm direct call still guards and writes a new stack slot.
            "303: tbnz {tok:w}, #12, 305f\n",
            links::cached!(64, links::push_return!("{tok:w}")),
            "132: tbnz {key}, #32, 133f\nldr {tmp:w}, [{current}, #28]\nldr {target}, [{op}]\n",
            "ldrb {d:w}, [{op}, #25]\nadd {target}, {target}, {d}\nb 112f\n",
            "110: tbnz {tok:w}, #14, 111f\n",
            "ubfx {tmp}, {tok}, #11, #3\nlsl {tmp}, {tmp}, #3\n",
            "lsl {d}, {pa}, {tmp}\nlsl {s}, {pb}, {tmp}\ncmn {d}, {s}\nb 106b\n",
            "111: tbnz {tok:w}, #5, 116f\ntbnz {tok:w}, #11, 454f\n",
            "tbnz {tok:w}, #9, 310f\ntbnz {tok:w}, #8, 457f\n",
            self::indirect::read_target!(),
            self::indirect::lookup!(),
            "133: ldr {tmp:w}, [{current}, #24]\nldr {target}, [{op}, #16]\n",
            // A zero hint becomes an out-of-range index.
            "112: sub {tmp:w}, {tmp:w}, #1\n113: ldr {v:w}, [{graph}, #24]\n",
            "cmp {tmp:w}, {v:w}\nb.hs 119f\n",
            "ldr {addr}, [{graph}]\nadd {addr}, {addr}, {tmp}, lsl #5\n",
            "ldr {d}, [{addr}]\ncmp {d}, {target}\nb.ne 119f\n",
            "ldr {d}, [{addr}, #16]\nldr {s}, [{graph}, #32]\n",
            "cmp {d}, {s}\nb.ne 119f\n",
            "ldrb {tok:w}, [{addr}, #13]\ntbz {tok:w}, #5, 119f\n",
            "tbnz {tok:w}, #7, 119f\nands {tok:w}, {tok:w}, #31\nb.ne 452f\n",
            "ldrh {d:w}, [{addr}, #12]\nmov {s:w}, #{single_stamp}\ncmp {d:w}, {s:w}\nb.ne 119f\n452:\n",
            "ldrb {d:w}, [{addr}, #12]\ncmp {tok:w}, {d:w}\nb.hs 119f\n",
            // Charge the current block only if the successor fits,
            // including at least one unexecuted instruction.
            "ldrh {d:w}, [{current}, #12]\nubfx {tmp:w}, {d:w}, #8, #5\n",
            "and {d:w}, {d:w}, #255\nadd {tmp:w}, {tmp:w}, #1\n",
            "cmp {d:w}, {tmp:w}\nb.ne 119f\nsub {d:w}, {budget:w}, {d:w}\n",
            "cmp {d:w}, {tok:w}\nb.ls 119f\n",
            "ldr {tmp:w}, [{addr}, #8]\nldr {s:w}, [{graph}, #28]\n",
            "add {v}, {tmp}, {tok}\ncmp {v}, {s}\nb.hs 119f\n",
            "ldr {s}, [{graph}, #8]\nadd {s}, {s}, {tmp}, lsl #5\n",
            "ldr {v}, [{s}]\ncmp {v}, {target}\nb.ne 119f\n",
            "ldr {v}, [{graph}, #16]\nadd {stream}, {v}, {tmp}, lsl #1\n",
            // Direct hits need no arena bases. The two signed distances
            // cover the full range of slot pairs and FastOp pairs. The
            // stream advances by the same number of tokens as FastOps.
            // Indirect hits keep absolute indices, valid for every caller.
            // Layout is op[20:0], slot[39:21], count[44:40], row[63:48].
            // block_cache bounds the two arenas to 2^20 and 2^18 entries.
            branches::validate_single!(),
            "cbz {memo}, 134f\nlsr {v}, {key}, #48\ncbnz {v}, 460f\n",
            "sub {tmp}, {s}, {op}\nubfx {tmp}, {tmp}, #5, #21\n",
            "sub {v}, {addr}, {current}\nb 461f\n",
            "460: ldr {v}, [{graph}]\nsub {v}, {addr}, {v}\n",
            "461: lsr {v}, {v}, #5\nbfi {tmp}, {v}, #21, #19\n",
            "ldrh {v:w}, [{stream}]\nbfi {tmp}, {tok}, #40, #5\nbfi {tmp}, {v}, #48, #16\n",
            // An indirect proof is destination-only. Its first selector
            // must work for every caller, including a jump or return.
            "lsr {v}, {key}, #48\ncbnz {v}, 366f\nlsr {v}, {tmp}, #48\n",
            // Specialize only this proved edge, never the shared stream.
            // A direct call passes its newly pushed RSP in memo. Set
            // bit 1 of the cached SETUP selector only on that edge.
            "and {target:w}, {v:w}, #255\ncmp {target:w}, #{frame_setup}\nb.ne 377f\n",
            "ldrb {v:w}, [{op}, #24]\ncmp {v:w}, #{call_op}\nb.ne 366f\n",
            "orr {tmp}, {tmp}, #0x2000000000000\nb 366f\n",
            // A terminal relative table has a second op with a real index.
            // CMPJ_RI saved the unmodified GPR and was the last operation
            // before the branch. No intervening write can change the index.
            "377: cmp {target:w}, #{relative_lea}\nb.ne 366f\n",
            "tbz {v:w}, #13, 366f\ncmp {tok:w}, #3\nb.lo 366f\n",
            "ldrb {target:w}, [{op}, #24]\ncmp {target:w}, #{cond_branch}\nb.ne 366f\n",
            // A single Jcc only inherits its producer. Arena adjacency
            // alone says nothing about the path to this block.
            "ldrb {target:w}, [{current}, #12]\ncmp {target:w}, #1\nb.ls 366f\n",
            "sub {target}, {op}, #32\ncmp {pending}, {target}\nb.ne 366f\n",
            "ldurb {target:w}, [{op}, #-8]\ncmp {target:w}, #{cmp_imm}\nb.ne 366f\n",
            "ldurb {target:w}, [{op}, #-5]\nldrb {v:w}, [{s}, #62]\ncmp {target:w}, {v:w}\n",
            "b.ne 366f\norr {tmp}, {tmp}, #0x4000000000000000\n366:\n",
            "stp {key}, {tmp}, [{memo}]\n",
            // The stack operation belongs to the current terminator.
            "134: cmp {left}, #32\nb.ls 309f\n",
            self::indirect::pop_return!(),
            "b 304f\n",
            "309: ldrb {v:w}, [{op}, #24]\ncmp {v:w}, #{call_op}\n",
            "ccmp {v:w}, #{call_reg}, #4, ne\nccmp {v:w}, #{call_mem}, #4, ne\n",
            "b.ne 304f\n",
            links::push_return!("{v:w}"),
            "304: mov {op}, {s}\nmov {left}, {tok}\nmov {current}, {addr}\n",
            "mov {budget:w}, {d:w}\nadd {links:w}, {links:w}, #1\n",
            select!(),
            // The low five bits give the saved flag's value position.
            // Bit 6 inverts it for JNO, JAE and JNE.
            "116: and {tmp:w}, {tok:w}, #31\nlsr {tmp}, {written}, {tmp}\n",
            "eor {tmp:w}, {tmp:w}, {tok:w}, lsr #6\ntbnz {tmp:w}, #0, 107b\nb 108b\n",
            branches::inherited!(),
            branches::logical!(),
            "119:"
        )
    };
}
pub(super) use follow;
