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
            // Register CALL reads its target before the push.
            "and {tmp}, {tok}, #15\n",
            "ldr {target}, [{regs}, {tmp}, lsl #3]\nb 365f\n",
            // As in run_chain, require two more steps beyond the
            // reserved transfer before reading memory. The pointer
            // may alias the CALL's return slot.
            "310: cmp {budget:w}, #1\nb.ls 119f\ntbz {tok:w}, #10, 311f\n",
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
            "316: cmp {budget:w}, #1\nb.ls 119f\n",
            guard!(transfer),
            ordered_load!(checked, 7, "", "{target}"),
            "mov {left}, {addr}\n"
        )
    };
}

// Both forms of indirect CALL share an entry with the corresponding
// JMP. Only a call pushes its return IP after the target and budget fit.
macro_rules! call_if_needed {
    () => {
        concat!(
            "ldrb {tmp:w}, [{op}, #24]\ncmp {tmp:w}, #{call_reg}\n",
            "ccmp {tmp:w}, #{call_mem}, #4, ne\nb.ne 318f\n",
            links::push_return!("{tmp:w}"),
            // Pass the just-pushed RSP to a matching frame setup, without
            // specializing the stored selector shared by other transfers.
            "ubfx {tmp}, {v}, #48, #8\ncmp {tmp}, #{frame_setup}\n",
            "b.ne 318f\norr {v}, {v}, #0x2000000000000\n",
            "318:\n"
        )
    };
}
pub(super) use call_if_needed;

// The slot address is ready before the displacement. Use it to start
// fetching a candidate in parallel with the guest read. Drop the two
// alignment bits so adjacent dwords can use adjacent records. An
// unaligned slot still has its full, unmodified guest address in target.
// The optional spill must preserve memo, key and tok.
macro_rules! probe_slot {
    () => {
        concat!(
            "eor {memo}, {target}, {target}, lsr #12\nubfx {memo}, {memo}, #2, #{edge_width}\n",
            "add {memo}, {bank}, {memo}, lsl #4\ncbz {bank}, 369f\n",
            "ldp {key}, {tok}, [{memo}]\n369:\n"
        )
    };
}

// A validated LEA has already published the table base. target names
// the live guest slot, including any store made by an earlier row.
// Issue the edge probe before waiting on the signed displacement.
// Keep the candidate in key and tok through an optional later spill.
macro_rules! read_relative {
    () => {
        concat!(
            "sub {tmp}, {target}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 9f\n",
            self::indirect::probe_slot!(),
            "tst {target}, #3\nb.ne 84f\nldar {pa:w}, [{target}]\nb 85f\n",
            "84: ldr {pa:w}, [{target}]\ndmb ishld\n",
            "85: sxtw {pa}, {pa:w}\nmov {pb}, {addr}\n",
            "ldrb {d:w}, [{op}, #27]\nand {d:w}, {d:w}, #15\n",
            "add {pending}, {op}, #32\nadd {target}, {pa}, {pb}\n",
            "str {target}, [{regs}, {d}, lsl #3]\n",
            "add {stream}, {stream}, #4\nadd {op}, {op}, #64\n"
        )
    };
}

// All indirect transfers check the same generation and full live IP.
// Only the choice of record differs. A changed displacement or collision
// goes to ordinary validation with the already consumed target intact.
// Emit a separate BR for the table, RET and CALL/JMP distributions.
macro_rules! lookup {
    (relative) => {
        self::indirect::lookup!("{s}", "mov {v}, {tok}\nmov {tmp}, {key}\n", "", "")
    };
    ($commit:expr_2021) => {
        self::indirect::lookup!(
            "{tmp}",
            "",
            concat!(
                "eor {tmp}, {target}, {target}, lsr #12\nubfx {tmp}, {tmp}, #0, #{edge_width}\n",
                "add {memo}, {bank}, {tmp}, lsl #4\nldp {tmp}, {v}, [{memo}]\n"
            ),
            $commit
        )
    };
    ($scratch:literal, $early:literal, $late:expr_2021, $commit:expr_2021) => {
        concat!(
            $early,
            "orr {key}, {generation}, #0x100000000\ncbz {bank}, 314f\n",
            "lsr ",
            $scratch,
            ", {target}, #48\ncbnz ",
            $scratch,
            ", 314f\n",
            "orr {key}, {target}, {key}, lsl #16\n",
            $late,
            "cmp {tmp}, {key}\nb.ne 315f\n",
            "ubfx {tok}, {v}, #40, #5\n",
            "subs {d:w}, {budget:w}, {tok:w}\nb.ls 119f\n",
            "ldp {addr}, {s}, [{graph}]\nldr {stream}, [{graph}, #16]\n",
            "ubfx {tmp}, {v}, #21, #18\nadd {addr}, {addr}, {tmp}, lsl #5\n",
            "and {tmp}, {v}, #0xfffff\nadd {s}, {s}, {tmp}, lsl #5\n",
            "add {stream}, {stream}, {tmp}, lsl #1\n",
            $commit,
            "mov {op}, {s}\nmov {left}, {tok}\nmov {current}, {addr}\n",
            "sub {budget:w}, {d:w}, #1\nadd {links:w}, {links:w}, #1\n",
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
pub(super) use {lookup, pop_return, probe_slot, read_relative, read_target};
