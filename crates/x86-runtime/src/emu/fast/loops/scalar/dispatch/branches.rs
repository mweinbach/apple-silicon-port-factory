//! Link a single jump or a conditional block with no local flag producer.
//! These rows only run as successors. An outer entry with a zero prefix
//! stays on the regular FastOp path.

use super::*;

// The 64-bit AND and OR rows have an unused alternate selector.
// The destination nibble can carry the condition instead of a register.
pub(super) const JUMP: u8 = 10 | VARIANT;
pub(super) const CONDITIONAL: u8 = 11 | VARIANT;

pub(in super::super) fn single(op: &FastOp) -> Option<u16> {
    match op.kind {
        K_JMP => Some(u16::from(JUMP)),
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
// this check only. The row sets left to zero without advancing the IP.
macro_rules! validate_single {
    () => {
        concat!(
            "cbnz {tok:w}, 459f\ncmp {d:w}, #1\nb.ls 119f\n",
            "ldrb {v:w}, [{s}, #24]\ncmp {v:w}, #{jump_op}\nb.eq 453f\n",
            "cmp {v:w}, #{cond_branch}\nb.ne 119f\n",
            "ldrb {v:w}, [{s}, #31]\nsub {v:w}, {v:w}, #1\ncmp {v:w}, #15\nb.hi 119f\n",
            "sub {tok:w}, {v:w}, #10\ncmp {tok:w}, #1\nb.ls 119f\n",
            "lsl {v:w}, {v:w}, #8\nadd {v:w}, {v:w}, #{only_cond}\nb 458f\n",
            "453: mov {v:w}, #{only_jump}\n",
            "458: ldrh {tok:w}, [{stream}]\ncmp {v:w}, {tok:w}\nb.ne 119f\n",
            "mov {tok:w}, #1\n459:\n"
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
macro_rules! inherited {
    () => {
        concat!(
            "454: and {s:w}, {tok:w}, #15\n",
            "455: cbz {pending}, 119f\ntbnz {pending}, #0, 119f\n",
            "ldrb {v:w}, [{pending}, #24]\nsub {tmp:w}, {v:w}, #34\ncmp {tmp:w}, #2\nb.ls 456f\n",
            "sub {tmp:w}, {v:w}, #12\ncmp {tmp:w}, #4\nb.hi 119f\n",
            "ldrb {tmp:w}, [{pending}, #31]\nand {tmp:w}, {tmp:w}, #63\n",
            "cmp {tmp:w}, #1\nb.eq 456f\nsub {tmp:w}, {tmp:w}, #5\ncmp {tmp:w}, #1\nb.hi 119f\n",
            "456: ldrh {tok:w}, [{conditions}, {s}, lsl #1]\n",
            compare_cc!(),
            "\nb 106b\n"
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
pub(super) use {inherited, logical, validate_single};
