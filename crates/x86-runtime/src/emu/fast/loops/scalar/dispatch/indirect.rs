//! Resolve live guest control transfers. Only the proof of a stamped
//! destination can be reused. A pointer in guest memory, a register or
//! a saved return slot is read anew on every visit.

use super::BLK_MAX_INSNS;

// Once a transfer reads memory it cannot be declined and retried.
// No prefix has 32 operations. At a tail, left == 0 means no read,
// 32 means a memory CALL/JMP, and a guarded RSP (>= 64 KiB) means RET.
// Keep the target intact through every possible failure. On exit Rust
// receives this same value and handles any unlinked transfer exactly once.
const _: () = assert!(BLK_MAX_INSNS == 32);
macro_rules! read_target {
    () => {
        concat!(
            // Register CALL reads its target before the push. Computed
            // table jumps enter at 365 with the live sum already in target.
            "tbnz {tok:w}, #9, 310f\nand {tmp}, {tok}, #15\n",
            "ldr {target}, [{regs}, {tmp}, lsl #3]\nb 365f\n",
            // Require the same budget as run_chain before consuming a
            // memory operand. The pointer may alias the CALL's return slot.
            "310: ldrb {tmp:w}, [{current}, #12]\nadd {tmp:w}, {tmp:w}, #1\n",
            "cmp {budget:w}, {tmp:w}\nb.ls 119f\ntbz {tok:w}, #10, 311f\n",
            "ldr {addr}, [{regs}, #32]\nsub {addr}, {addr}, #8\n",
            "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 119f\n",
            "311: tbnz {tok:w}, #8, 319f\nand {s}, {tok}, #15\n",
            address!(),
            "b 320f\n319: ldr {addr}, [{op}, #8]\n320: ",
            guard!(transfer),
            ordered_load!(checked, 7, "", "{target}"),
            "mov {left}, #32\nb 365f\n",
            // A completed POP span can enter at 316 with RSP live.
            // The return slot itself still needs its own range check.
            "305: ldr {addr}, [{regs}, #32]\n",
            "316: ldrb {tmp:w}, [{current}, #12]\nadd {tmp:w}, {tmp:w}, #1\n",
            "cmp {budget:w}, {tmp:w}\nb.ls 119f\n",
            guard!(transfer),
            ordered_load!(checked, 7, "", "{target}"),
            "mov {left}, {addr}\n"
        )
    };
}

// Only the target and the generation identify this destination. Use
// both banks, falling back to the regular slot proof on any mismatch,
// a disabled cache or an address wider than the complete 48-bit field.
macro_rules! lookup {
    () => {
        concat!(
            "365: ldp {memo}, {key}, [{graph}, #48]\nlsl {key}, {key}, #15\ncbz {memo}, 315f\n",
            "lsr {tmp}, {target}, #48\ncbnz {tmp}, 314f\norr {key}, {key}, {target}\n",
            "eor {tmp}, {target}, {target}, lsr #12\nubfx {tmp}, {tmp}, #0, #{edge_width}\n",
            "add {memo}, {memo}, {tmp}, lsl #4\nldp {tmp}, {v}, [{memo}]\n",
            "cmp {tmp}, {key}\nb.ne 315f\n",
            "ldrb {d:w}, [{current}, #12]\nubfx {tok}, {v}, #38, #5\n",
            "sub {d:w}, {budget:w}, {d:w}\ncmp {d:w}, {tok:w}\nb.ls 119f\n",
            "ldp {addr}, {s}, [{graph}]\nldr {stream}, [{graph}, #16]\n",
            "ubfx {tmp}, {v}, #20, #18\nadd {addr}, {addr}, {tmp}, lsl #5\n",
            "and {tmp}, {v}, #0xfffff\nadd {s}, {s}, {tmp}, lsl #5\n",
            "add {stream}, {stream}, {tmp}, lsl #1\n",
            // The same destination can be reached by CALL, JMP and RET.
            // Apply only this edge's stack effects after its budget fits.
            "cmp {left}, #32\nb.ls 317f\n",
            self::indirect::pop_return!(),
            "b 318f\n",
            "317: ldrb {tmp:w}, [{op}, #24]\ncmp {tmp:w}, #{call_reg}\n",
            "ccmp {tmp:w}, #{call_mem}, #4, ne\nb.ne 318f\n",
            links::push_return!("{tmp:w}"),
            // Pass the just-pushed RSP to a matching frame setup, without
            // specializing the stored selector shared by other transfers.
            "ubfx {tmp}, {v}, #48, #8\ncmp {tmp}, #{frame_setup}\n",
            "b.ne 318f\norr {v}, {v}, #0x2000000000000\n",
            "318: mov {op}, {s}\nmov {left}, {tok}\nmov {current}, {addr}\n",
            "mov {budget:w}, {d:w}\nadd {links:w}, {links:w}, #1\n",
            "add {stream}, {stream}, #2\nlsr {tok}, {v}, #48\n",
            select!(ready),
            "314: mov {memo}, xzr\n315: ldr {tmp}, [{graph}, #40]\nmul {tmp}, {tmp}, {target}\n",
            "lsr {tmp}, {tmp}, #{slot_shift}\nb 113f\n"
        )
    };
}

// left is the checked pre-return RSP. RET imm16 also pops the arguments.
macro_rules! pop_return {
    () => {
        concat!(
            "ldr {tmp}, [{op}, #16]\nadd {left}, {left}, #8\n",
            "add {left}, {left}, {tmp}\nstr {left}, [{regs}, #32]\n"
        )
    };
}
pub(super) use {lookup, pop_return, read_target};
