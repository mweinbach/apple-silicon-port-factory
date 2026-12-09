//! Link single transfers and conditional blocks with no local flag producer.
//! These rows only run as successors. An outer entry with a zero prefix
//! stays on the regular FastOp path.

use super::*;

// The 64-bit AND and OR rows have an unused alternate selector.
// The destination nibble carries a transfer kind or condition. The high
// nibble of JUMP and CALL stays zero for the direct-call path at 303.
pub(super) const JUMP: u8 = 10 | VARIANT;
pub(super) const CALL: u16 = JUMP as u16 | (1 << 8);
pub(super) const RETURN: u16 = JUMP as u16 | (2 << 8);
pub(super) const CONDITIONAL: u8 = 11 | VARIANT;

pub(in super::super) fn single(op: &FastOp) -> Option<u16> {
    match op.kind {
        K_JMP => Some(u16::from(JUMP)),
        K_CALL => Some(CALL),
        K_RET => Some(RETURN),
        K_JCC if matches!(op.x, 1..=10 | 13..=16) => {
            Some(u16::from(CONDITIONAL) | (u16::from(op.x - 1) << 8))
        }
        _ => None,
    }
}

// The normal link proof already checked the epoch, entry, arena bounds
// and first IP. A zero prefix additionally needs the exact one-op stamp,
// opcode and matching selector. A one-op block requires two steps of
// budget on entry, just like run_chain. Pack 1 in the length field for
// this check only. Match the cached subtraction here on a cold hit.
// The transfer row immediately returns the extra reserved step.
macro_rules! validate_single {
    () => {
        concat!(
            "cbnz {tok:w}, 459f\ncmp {d:w}, #1\nb.ls 119f\n",
            "ldrb {v:w}, [{s}, #24]\ncmp {v:w}, #{jump_op}\nb.eq 453f\n",
            "cmp {v:w}, #{call_op}\nb.ne 896f\nmov {v:w}, #{only_call}\nb 458f\n",
            "896: cmp {v:w}, #{ret_op}\nb.ne 897f\nmov {v:w}, #{only_ret}\nb 458f\n897:\n",
            "cmp {v:w}, #{cond_branch}\nb.ne 119f\n",
            "ldrb {v:w}, [{s}, #31]\nsub {v:w}, {v:w}, #1\ncmp {v:w}, #15\nb.hi 119f\n",
            "sub {tok:w}, {v:w}, #10\ncmp {tok:w}, #1\nb.ls 119f\n",
            "lsl {v:w}, {v:w}, #8\nadd {v:w}, {v:w}, #{only_cond}\nb 458f\n",
            "453: mov {v:w}, #{only_jump}\n",
            "458: ldrh {tok:w}, [{stream}]\ncmp {v:w}, {tok:w}\nb.ne 119f\n",
            "mov {tok:w}, #1\nsub {d:w}, {d:w}, #1\n459:\n"
        )
    };
}

// An untagged pointer is an intact full producer. Variable shifts,
// partial flag writes and missing producers must fall back to Rust.
// compare_cc! preserves the original operands for later consumers.
const _: () = {
    assert!(K_CMPJ_RR == 34 && K_CMPJ_RI == 35 && K_CMPJ_RM == 36);
    assert!(K_ALU_RR == 12 && K_ALU_RI == 13 && K_ALU_RM == 14 && K_ALU_MR == 15 && K_ALU_MI == 16);
    assert!(A_SUB == 1 && A_CMP == 5 && A_TEST == 6);
};
// A Jcc stops at its terminator on failure. A SETcc must instead leave
// its own row unexecuted. Neither path can change the live flag inputs.
macro_rules! require_compare {
    ($miss:literal) => {
        concat!(
            "cbz {pending}, ",
            $miss,
            "f\ntbnz {pending}, #0, ",
            $miss,
            "f\n",
            "ldrb {v:w}, [{pending}, #24]\nsub {tmp:w}, {v:w}, #34\ncmp {tmp:w}, #2\nb.ls 456f\n",
            "sub {tmp:w}, {v:w}, #12\ncmp {tmp:w}, #4\nb.hi ",
            $miss,
            "f\n",
            "ldrb {tmp:w}, [{pending}, #31]\nand {tmp:w}, {tmp:w}, #63\n",
            "cmp {tmp:w}, #1\nb.eq 456f\nsub {tmp:w}, {tmp:w}, #5\ncmp {tmp:w}, #1\nb.hi ",
            $miss,
            "f\n456:\n"
        )
    };
}

macro_rules! inherited {
    () => {
        concat!(
            "454: and {s:w}, {tok:w}, #15\n455: ",
            branches::require_compare!(119),
            "ldrh {tok:w}, [{conditions}, {s}, lsl #1]\n",
            compare_cc!(),
            "\nb 106b\n"
        )
    };
}

// Result tokens use bit 7 for this family, bit 6 for SF instead of ZF
// and bit 4 to invert. An immediate shift leaves the result in its GPR.
// For INC/DEC (bit 5) use the saved pre-update operand even if a later
// move overwrote the GPR or memory. No flag, including CF, is consumed.
pub(super) fn result(op: &FastOp, cc: u8, last: bool) -> Option<u16> {
    if !matches!(cc, 5 | 6 | 9 | 10) {
        return None;
    }
    let source = match op.kind {
        K_SHIFT_RI if last => u16::from(op.r0),
        K_INC_R | K_DEC_R | K_INC_M | K_DEC_M => {
            let decrement = matches!(op.kind, K_DEC_R | K_DEC_M);
            0x20 | (u16::from((64 - op.w) / 8) << 1) | u16::from(decrement)
        }
        _ => return None,
    };
    Some(0xc080 | (u16::from(cc >= 9) << 6) | (u16::from(cc & 1 == 0) << 4) | source)
}

macro_rules! result_branch {
    () => {
        concat!(
            "876: tbnz {tok:w}, #5, 879f\nand {d}, {tok}, #15\nldr {v}, [{regs}, {d}, lsl #3]\n",
            "ldurb {tmp:w}, [{op}, #-6]\nneg {tmp:w}, {tmp:w}\nb 880f\n",
            "879: ldr {v}, [{step}, #8]\nmov {tmp}, #1\ntst {tok:w}, #1\ncneg {tmp}, {tmp}, ne\n",
            "add {v}, {v}, {tmp}\nubfx {tmp}, {tok}, #1, #3\nlsl {tmp}, {tmp}, #3\n",
            "880: lsl {v}, {v}, {tmp}\ntbnz {tok:w}, #6, 877f\ncmp {v}, #0\ncset {v}, eq\nb 878f\n",
            "877: lsr {v}, {v}, #63\n",
            "878: eor {v:w}, {v:w}, {tok:w}, lsr #4\ntbnz {v:w}, #0, 107b\nb 108b\n"
        )
    };
}

// OR and XOR clear CF and OF. Align the result to the guest sign bit
// before comparing with zero, exactly as the TEST tail does.
macro_rules! logical {
    () => {
        concat!(
            "457: and {s:w}, {tok:w}, #15\nldrb {d:w}, [{pending}, #26]\nneg {d:w}, {d:w}\n",
            "eor {v}, {pa}, {pb}\norr {tmp}, {pa}, {pb}\ntst {tok:w}, #16\n",
            "csel {v}, {v}, {tmp}, eq\nlsl {v}, {v}, {d}\n",
            "ldrh {tok:w}, [{conditions}, {s}, lsl #1]\ncmp {v}, #0\nb 106b\n"
        )
    };
}
pub(super) use {inherited, logical, require_compare, result_branch, validate_single};
