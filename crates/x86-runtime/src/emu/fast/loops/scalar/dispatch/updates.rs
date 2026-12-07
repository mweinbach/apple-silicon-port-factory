//! Signed handlers for ordinary INC and DEC. Keep the previous producer
//! and any carry override intact until a consumer actually needs them.

// The previous full producer still owns CF. Drop any ZF and OF overrides
// and mark the saved increment active. A later full producer drops the tag.
macro_rules! remember {
    () => {
        concat!(
            "stp {op}, {v}, [{step}]\n",
            partial!(),
            "\nand {written}, {written}, #0x3ffff\norr {written}, {written}, #0x400000\n"
        )
    };
}

// Use the original access width and order. A failed alignment check leaves
// the whole memory operation to FastOp, including its flag changes.
macro_rules! update {
    ($size:literal, $before:literal, $after:literal) => {
        concat!(
            "ldar",
            $size,
            " ",
            $before,
            ", [{addr}]\n",
            "add ",
            $after,
            ", ",
            $before,
            ", ",
            $after,
            "\n",
            "stlr",
            $size,
            " ",
            $after,
            ", [{addr}]\nb 386f\n"
        )
    };
}

macro_rules! increment {
    () => {
        concat!(
            // A narrow register update shares the exact byte/word writer.
            "380: ldr {v}, [{regs}, {d}, lsl #3]\n",
            updates::remember!(),
            "mov {tmp}, #1\ntst {s:w}, #4\ncneg {tmp}, {tmp}, ne\nadd {v}, {v}, {tmp}\n",
            "tbz {s:w}, #1, 40f\ntbnz {s:w}, #0, 382f\nmov {v:w}, {v:w}\n382: ",
            put!(),
            "\nb 389f\n",
            "381: ",
            guard!(),
            "mov {tmp}, #1\ntst {d:w}, #4\ncneg {tmp}, {tmp}, ne\n",
            "tbnz {d:w}, #1, 384f\ntbnz {d:w}, #0, 383f\n",
            updates::update!("b", "{v:w}", "{tmp:w}"),
            "383: tbnz {addr}, #0, 9f\n",
            updates::update!("h", "{v:w}", "{tmp:w}"),
            "384: tst {addr}, #3\nb.ne 9f\ntbnz {d:w}, #0, 385f\n",
            updates::update!("", "{v:w}", "{tmp:w}"),
            "385: tbnz {addr}, #2, 9f\n",
            updates::update!("", "{v}", "{tmp}"),
            "386: ",
            updates::remember!(),
            "389: add {op}, {op}, #32\nsubs {left}, {left}, #1\nb.eq 9f\n",
            select!()
        )
    };
}
pub(super) use {increment, remember, update};
