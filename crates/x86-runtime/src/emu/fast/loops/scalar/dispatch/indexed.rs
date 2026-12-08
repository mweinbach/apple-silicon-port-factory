//! Keep a checked index or pointer live across a direct branch. A cold
//! entry always works from the register file. Only the proved link may
//! replace its first selector, never the shared instruction stream.

use super::*;

// A terminal ADD r64,imm / JMP can hand its result to a byte-range
// check. Prefer the longer form when a pair already ends in a load of
// the ADD destination. Leave the trailing row unchanged in that case.
pub(in super::super) fn advance(ops: &[FastOp], rows: &mut [u16]) {
    let n = rows.len();
    if rows[n - 1] as u8 != 22 {
        return;
    }
    if let [.., _, load, add] = ops {
        let first = rows[n - 3] as u8;
        // The two pair forms are independent LOAD64 / LOAD64 and
        // COPY / LOAD64. Preserve the pair's first register operands.
        if matches!(first, 179 | 180) && rows[n - 2] as u8 == 101 && load.r0 == add.r0 {
            let row = if first == 179 { 44 } else { 45 };
            rows[n - 3] = (rows[n - 3] & 0xff00) | u16::from(row | VARIANT);
            return;
        }
    }
    rows[n - 1] = (rows[n - 1] & 0xff00) | u16::from(73 | VARIANT);
}

// Bit 37 marks an ADD feeding the exact byte base. Pass the live sum
// directly into the guarded handler. Other incoming edges dispatch from
// the normal token or reconstruct the sum from the saved ADD operands.
macro_rules! forward_pointer {
    () => {
        "tbz {v}, #37, 628f\nubfx {d:w}, {tok:w}, #8, #4\nb 471b\n628:\n"
    };
}

// Bit 38 marks a proven LEA / MOVSXD / ADD table immediately after the
// bounds check. Publish LEA and advance past it before the table guard.
// A miss still resumes at MOVSXD with the original comparison flags.
// Bit 39 selects a leading store of the still-live byte pointer. It must
// commit that store before reading a possibly aliasing table entry.
// For a trailing store, bit 3 of the cached source nibble says the
// same pointer is live in target. Keep it in v across the slot read.
macro_rules! forward_index {
    () => {
        concat!(
            "tbz {v}, #38, 629f\nubfx {d:w}, {tok:w}, #8, #4\nubfx {s:w}, {tok:w}, #12, #4\n",
            "ldr {addr}, [{op}, #8]\nstr {addr}, [{regs}, {d}, lsl #3]\n",
            "add {op}, {op}, #32\nsub {left}, {left}, #1\n",
            "mov {v}, {target}\nadd {target}, {addr}, {pa}, lsl #2\nb 360f\n",
            "629: tbz {v}, #39, 722f\nubfx {s:w}, {tok:w}, #12, #4\n",
            guard!(base),
            "mov {v}, {target}\nb 723f\n722:\n"
        )
    };
}
pub(super) use {forward_index, forward_pointer};

// Keep the intermediate load in a host register. If its guard fails,
// only the first operation has completed. Incoming flags remain intact.
macro_rules! load_advance {
    () => {
        concat!(
            "674: ldr {pa}, [{regs}, {d}, lsl #3]\nldr {pb}, [{op}, #16]\n",
            "mov {pending}, {op}\nadd {op}, {op}, #32\nadd {stream}, {stream}, #2\nb 675f\n",
            "624: ",
            guard!(base),
            ordered_load!(checked, 7, "", "{v}"),
            "b 625f\n",
            "623: ldr {v}, [{regs}, {s}, lsl #3]\n",
            "625: ldrh {tok:w}, [{stream}]\nldr {addr}, [{op}, #40]\n",
            put!(),
            "\n",
            "ubfx {s:w}, {tok:w}, #12, #4\nubfx {d:w}, {tok:w}, #8, #4\n",
            "ldr {v}, [{regs}, {s}, lsl #3]\nadd {addr}, {addr}, {v}\n",
            "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 626f\n",
            "ldr {pb}, [{op}, #80]\n",
            ordered_load!(checked, 7, "", "{pa}"),
            "add {pending}, {op}, #64\nadd {op}, {op}, #96\nadd {stream}, {stream}, #6\n",
            "675: add {target}, {pa}, {pb}\nstr {target}, [{regs}, {d}, lsl #3]\n",
            "mov {left}, xzr\n",
            links::cached!(taken; self::indexed::forward_pointer!()),
            "626: sub {left}, {left}, #1\nb 9f\n"
        )
    };
}
pub(super) use load_advance;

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
// The byte-load and merge cases prove the whole fused source suffix
// from its immutable token. None of these selectors reach other callers.
macro_rules! specialize {
    () => {
        concat!(
            // On a direct link, stream now points to the destination's
            // first token. Undo the token byte distance to find the branch
            // token. A fused byte load starts two tokens before it.
            "377: cmp {target:w}, #{masked_merge}\nb.eq 635f\n",
            "sub {v:w}, {target:w}, #{sign_byte}\ncmp {v:w}, #1\nb.hi 519f\n",
            "635: ldrb {v:w}, [{current}, #12]\ncmp {v:w}, #3\nb.lo 366f\n",
            "sub {v}, {stream}, {tmp:w}, sxtw\n",
            "ldurh {v:w}, [{v}, #-4]\nand {target:w}, {v:w}, #254\n",
            "cmp {target:w}, #{sign_byte}\nb.ne 366f\n",
            "ubfx {target}, {tmp}, #48, #8\ncmp {target:w}, #{masked_merge}\nb.eq 636f\n",
            // A following sign test needs the same base and the first
            // load must not have overwritten it. Forward no memory data.
            "eor {target}, {v}, {tmp}, lsr #48\ntst {target}, #0xf000\nb.ne 366f\n",
            "ubfx {v}, {v}, #8, #4\ncmp {v}, {tmp}, lsr #60\nb.eq 366f\n",
            "mov {v}, #2\nadd {tmp}, {tmp}, {v}, lsl #48\nb 366f\n",
            // A following merge uses the byte value instead of the base.
            "636: ubfx {v}, {v}, #8, #4\ncmp {v}, {tmp}, lsr #60\nb.ne 366f\n",
            "orr {tmp}, {tmp}, #0x1000000000000\nb 366f\n",
            "519: ldrb {v:w}, [{current}, #12]\ncmp {v:w}, #1\nb.ls 366f\n",
            "sub {v}, {op}, #32\ncmp {pending}, {v}\nb.ne 366f\n",
            "cmp {target:w}, #{count_byte}\nb.eq 504f\n",
            "ldrb {v:w}, [{op}, #24]\ncmp {v:w}, #{cond_branch}\nb.ne 366f\n",
            "ldurb {v:w}, [{op}, #-8]\ncmp {v:w}, #{cmp_imm}\nb.ne 366f\n",
            // For a terminal LEA/MOVSXD/ADD, the comparison input must
            // be exactly the register used as the scaled table index.
            "cmp {target:w}, #{relative_lea}\nb.ne 501f\n",
            "tbz {tmp}, #61, 366f\ncmp {tok:w}, #3\nb.lo 366f\n",
            "ldurb {target:w}, [{op}, #-5]\nldrb {v:w}, [{s}, #62]\ncmp {target:w}, {v:w}\n",
            "b.ne 366f\norr {tmp}, {tmp}, #0x4000000000000000\n",
            "orr {tmp}, {tmp}, #0x4000000000\ntbz {tmp}, #60, 366f\n",
            "cmp {tok:w}, #4\nb.hs 720f\nb 366f\n",
            // Also admit one leading MOV r32,r32 or qword store. The
            // original marker still proves the entire table suffix.
            "501: cmp {tok:w}, #4\nb.lo 366f\ncmp {target:w}, #105\n",
            "ccmp {target:w}, #5, #4, ne\nb.ne 366f\nldrh {v:w}, [{stream}, #2]\n",
            "tbz {v:w}, #13, 366f\nand {v:w}, {v:w}, #255\ncmp {v:w}, #{relative_lea}\nb.ne 366f\n",
            "ldrb {v:w}, [{s}, #94]\ncmp {target:w}, #5\nb.eq 502f\n",
            "ldurb {target:w}, [{op}, #-5]\ncmp {v:w}, {target:w}\nb.ne 366f\n",
            "mov {v:w}, #{after_store}\nbfi {tmp}, {v}, #48, #8\n",
            // A leading or trailing store can reuse the count/load/CMP
            // pointer. The counter did not change the base (count_byte).
            // Check that the byte load did not change it either.
            "720: ldrb {v:w}, [{current}, #12]\ncmp {v:w}, #4\nb.lo 366f\n",
            "sub {v}, {stream}, {tmp:w}, sxtw\n",
            "ldurb {v:w}, [{v}, #-6]\ncmp {v:w}, #{count_byte}\nb.ne 366f\n",
            "ldurb {v:w}, [{op}, #-35]\ncmp {v:w}, {target:w}\nb.eq 366f\n",
            "tbnz {tmp}, #38, 721f\n",
            "ubfx {target}, {tmp}, #56, #4\ncmp {target:w}, {v:w}\nb.ne 366f\n",
            "orr {tmp}, {tmp}, #0x8000000000\nb 366f\n",
            // The trailing store must read that base after LEA and ADD.
            // Neither destination may have replaced the pointer. Set
            // source bit 3 only on this direct edge's cached LEA token.
            "721: ldrb {target:w}, [{s}, #124]\ncmp {v:w}, {target:w}\nb.ne 366f\n",
            "ldrb {target:w}, [{s}, #27]\ncmp {v:w}, {target:w}\nb.eq 366f\n",
            "ldrb {target:w}, [{s}, #59]\ncmp {v:w}, {target:w}\nb.eq 366f\n",
            "orr {tmp}, {tmp}, #0x8000000000000000\nb 366f\n",
            "502: ldrb {target:w}, [{s}, #27]\ncmp {v:w}, {target:w}\nb.ne 366f\n",
            "ldurb {target:w}, [{op}, #-5]\nldrb {v:w}, [{s}, #28]\ncmp {v:w}, {target:w}\nb.ne 366f\n",
            "mov {v:w}, #{from_copy}\nbfi {tmp}, {v}, #48, #8\nb 366f\n",
            // ADD r64,imm / JMP can supply the incoming byte pointer
            // from its two live flag operands. Never forward a narrow ADD.
            "504: ldrb {v:w}, [{op}, #24]\ncmp {v:w}, #{jump_op}\nb.ne 366f\n",
            "ldurb {v:w}, [{op}, #-8]\ncmp {v:w}, #13\nb.ne 366f\n",
            "ldurb {v:w}, [{op}, #-6]\ncmp {v:w}, #64\nb.ne 366f\n",
            "ldurb {v:w}, [{op}, #-1]\ncbnz {v:w}, 366f\n",
            "ldurb {v:w}, [{op}, #-5]\ncmp {v}, {tmp}, lsr #60\nb.ne 366f\n",
            "orr {tmp}, {tmp}, #0x1000000000000\norr {tmp}, {tmp}, #0x2000000000\n366:\n"
        )
    };
}

// Keep the unadjusted base in target through the bounds check. The
// saved operands can be replaced by the bounds comparison only after the
// byte access passes its range check. Otherwise commit precisely the
// counter operation, including INC's preservation of the earlier carry.
macro_rules! count_and_compare {
    () => {
        concat!(
            "472: add {target}, {pa}, {pb}\nb 471f\n",
            "470: ldr {target}, [{regs}, {s}, lsl #3]\n",
            "471: ldr {tmp}, [{op}, #40]\nldr {v}, [{regs}, {d}, lsl #3]\n",
            "add {addr}, {target}, {tmp}\nsub {tmp}, {addr}, #16, lsl #12\n",
            "cmp {tmp}, {limit}\nb.hi 475f\nadd {v}, {v}, #1\n",
            put!(),
            "\n",
            "ldrb {d:w}, [{op}, #59]\nand {d}, {d}, #15\nldr {pb}, [{op}, #80]\n",
            "ldarb {pa:w}, [{addr}]\nstr {pa}, [{regs}, {d}, lsl #3]\n",
            "add {pending}, {op}, #64\nadd {op}, {op}, #96\nadd {stream}, {stream}, #6\n",
            "mov {left}, xzr\ncmp {pa}, {pb}\nb.hi 219f\n",
            links::cached!(fall; self::indexed::forward_index!()),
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
            "ldr {v}, [{regs}, {d}, lsl #3]\n723: tst {addr}, #7\nb.ne 6f\n",
            "stlr {v}, [{addr}]\nb 8f\n6: dmb ish\nstr {v}, [{addr}]\n8: mov {target}, {pa}\n",
            "507: ldrh {tok:w}, [{stream}], #2\nldr {addr}, [{op}, #40]\n",
            "ubfx {s:w}, {tok:w}, #12, #4\nubfx {d:w}, {tok:w}, #8, #4\n",
            "str {addr}, [{regs}, {d}, lsl #3]\nadd {op}, {op}, #64\nsub {left}, {left}, #2\n",
            "add {target}, {addr}, {target}, lsl #2\ntbnz {s:w}, #0, 360f\n"
        )
    };
}

pub(super) use {before_table, count_and_compare, specialize};
