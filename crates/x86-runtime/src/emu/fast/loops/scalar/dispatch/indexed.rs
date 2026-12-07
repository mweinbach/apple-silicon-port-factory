//! Keep a checked index or pointer live across a direct branch. A cold
//! entry always works from the register file. Only the proved link may
//! replace its first selector, never the shared instruction stream.

use super::*;

// Alternate selectors on ADD/SUB r64,imm and the word/dword store rows.
pub(super) const COUNT_BYTE: u8 = 22 | VARIANT;
const FROM_ADD: u8 = 23 | VARIANT;
pub(super) const FROM_COPY: u8 = 71 | VARIANT;
pub(super) const AFTER_STORE: u8 = 72 | VARIANT;
const _: () = {
    assert!(COUNT_BYTE | 1 == FROM_ADD);
    assert!(K_ALU_RI == 13 && A_ADD == 0 && K_INC_R == 17);
};

// The last CMP is already specialized for unsigned JA. Only combine a
// register increment with an independent byte load. The load can overwrite
// either register, but the increment must not change the address it reads.
pub(in super::super) fn count_byte(ops: &[FastOp], rows: &mut [u16]) {
    let [.., counter, load, cmp] = ops else {
        return;
    };
    let n = rows.len();
    let increment = match rows[n - 3] as u8 {
        22 => counter.imm == 1,
        code if code == (64 | VARIANT) => counter.kind == K_INC_R && counter.w == 64,
        _ => false,
    };
    if increment
        && rows[n - 2] as u8 == 98 // MOVZX byte, base and displacement
        && rows[n - 1] as u8 == (119 | VARIANT) // CMP immediate followed by JA
        && load.r0 == cmp.r0
        && cmp.w == 64
        && counter.r0 != load.base
    {
        rows[n - 3] = u16::from_le_bytes([COUNT_BYTE, counter.r0 | (load.base << 4)]);
    }
}

// target holds the first selector and tmp the packed edge. The source
// must own the pending operation immediately before its terminator.
// A one-op jump inherits flags and cannot prove a GPR's current value.
macro_rules! specialize {
    () => {
        concat!(
            "377: ldrb {v:w}, [{current}, #12]\ncmp {v:w}, #1\nb.ls 366f\n",
            "sub {v}, {op}, #32\ncmp {pending}, {v}\nb.ne 366f\n",
            "cmp {target:w}, #{count_byte}\nb.eq 504f\n",
            "ldrb {v:w}, [{op}, #24]\ncmp {v:w}, #{cond_branch}\nb.ne 366f\n",
            "ldurb {v:w}, [{op}, #-8]\ncmp {v:w}, #{cmp_imm}\nb.ne 366f\n",
            // For a terminal LEA/MOVSXD/ADD, the comparison input must
            // be exactly the register used as the scaled table index.
            "cmp {target:w}, #{relative_lea}\nb.ne 501f\n",
            "tbz {tmp}, #61, 366f\ncmp {tok:w}, #3\nb.lo 366f\n",
            "ldurb {target:w}, [{op}, #-5]\nldrb {v:w}, [{s}, #62]\ncmp {target:w}, {v:w}\n",
            "b.ne 366f\norr {tmp}, {tmp}, #0x4000000000000000\nb 366f\n",
            // Also admit one leading MOV r32,r32 or qword store. The
            // original marker still proves the entire table suffix.
            "501: cmp {tok:w}, #4\nb.lo 366f\ncmp {target:w}, #105\n",
            "ccmp {target:w}, #5, #4, ne\nb.ne 366f\nldrh {v:w}, [{stream}, #2]\n",
            "tbz {v:w}, #13, 366f\nand {v:w}, {v:w}, #255\ncmp {v:w}, #{relative_lea}\nb.ne 366f\n",
            "ldrb {v:w}, [{s}, #94]\ncmp {target:w}, #5\nb.eq 502f\n",
            "ldurb {target:w}, [{op}, #-5]\ncmp {v:w}, {target:w}\nb.ne 366f\n",
            "mov {v:w}, #{after_store}\nb 503f\n",
            "502: ldrb {target:w}, [{s}, #27]\ncmp {v:w}, {target:w}\nb.ne 366f\n",
            "ldurb {target:w}, [{op}, #-5]\nldrb {v:w}, [{s}, #28]\ncmp {v:w}, {target:w}\nb.ne 366f\n",
            "mov {v:w}, #{from_copy}\n503: bfi {tmp}, {v}, #48, #8\nb 366f\n",
            // ADD r64,imm / JMP can supply the incoming byte pointer
            // from its two live flag operands. Never forward a narrow ADD.
            "504: ldrb {v:w}, [{op}, #24]\ncmp {v:w}, #{jump_op}\nb.ne 366f\n",
            "ldurb {v:w}, [{op}, #-8]\ncmp {v:w}, #13\nb.ne 366f\n",
            "ldurb {v:w}, [{op}, #-6]\ncmp {v:w}, #64\nb.ne 366f\n",
            "ldurb {v:w}, [{op}, #-1]\ncbnz {v:w}, 366f\n",
            "ldurb {v:w}, [{op}, #-5]\ncmp {v}, {tmp}, lsr #60\nb.ne 366f\n",
            "orr {tmp}, {tmp}, #0x1000000000000\n366:\n"
        )
    };
}

// pa and pb can be replaced by the bounds comparison only after the
// byte access passes its range check. Otherwise commit precisely the
// counter operation, including INC's preservation of the earlier carry.
macro_rules! count_and_compare {
    () => {
        concat!(
            "472: add {addr}, {pa}, {pb}\nb 471f\n",
            "470: ldr {addr}, [{regs}, {s}, lsl #3]\n",
            "471: ldr {tmp}, [{op}, #40]\nldr {v}, [{regs}, {d}, lsl #3]\n",
            "add {addr}, {addr}, {tmp}\nsub {tmp}, {addr}, #16, lsl #12\n",
            "cmp {tmp}, {limit}\nb.hi 475f\nadd {v}, {v}, #1\n",
            put!(),
            "\n",
            "ldrb {d:w}, [{op}, #59]\nand {d}, {d}, #15\nldr {pb}, [{op}, #80]\n",
            "ldarb {pa:w}, [{addr}]\nstr {pa}, [{regs}, {d}, lsl #3]\n",
            "add {pending}, {op}, #64\nadd {op}, {op}, #96\nadd {stream}, {stream}, #6\n",
            "mov {left}, xzr\ncbz {graph}, 119f\ncmp {pa}, {pb}\nb.hi 219f\nb 218f\n",
            "475: ldrb {tmp:w}, [{op}, #24]\ncmp {tmp:w}, #17\nb.ne 476f\n",
            updates::remember!(),
            "b 477f\n",
            "476: mov {pending}, {op}\nmov {pa}, {v}\nmov {pb}, #1\n",
            "477: add {v}, {v}, #1\n",
            put!(),
            "\n",
            "add {op}, {op}, #32\nsub {left}, {left}, #1\nb 9f\n"
        )
    };
}

// A copy zero-extends a 32-bit index. A spill may alias the table, so
// publish it before reading the displacement. Retire both the MOV and
// LEA before the table guard, preserving the original compare on a miss.
macro_rules! before_table {
    () => {
        concat!(
            "505: mov {target:w}, {pa:w}\nstr {target}, [{regs}, {d}, lsl #3]\nb 507f\n",
            "506: ",
            guard!(base),
            "ldr {v}, [{regs}, {d}, lsl #3]\ntst {addr}, #7\nb.ne 6f\n",
            "stlr {v}, [{addr}]\nb 8f\n6: dmb ish\nstr {v}, [{addr}]\n8: mov {target}, {pa}\n",
            "507: ldrh {tok:w}, [{stream}], #2\nldr {addr}, [{op}, #40]\n",
            "ubfx {s:w}, {tok:w}, #12, #4\nubfx {d:w}, {tok:w}, #8, #4\n",
            "str {addr}, [{regs}, {d}, lsl #3]\nadd {op}, {op}, #64\nsub {left}, {left}, #2\n",
            "add {target}, {addr}, {target}, lsl #2\nb 360f\n"
        )
    };
}

pub(super) use {before_table, count_and_compare, specialize};
