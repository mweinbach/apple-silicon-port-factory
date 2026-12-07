//! The table shares no writable state. Rows start 128 bytes apart.
//! The six-bit selector cannot branch outside this function. Address
//! formation masks register indices and tests the absent-index marker.

use super::*;

const _: () = {
    assert!(core::mem::size_of::<FastOp>() == 32);
    assert!(core::mem::offset_of!(FastOp, disp) == 8);
    assert!(core::mem::offset_of!(FastOp, imm) == 16);
    assert!(core::mem::offset_of!(FastOp, index) == 30);
    assert!(core::mem::offset_of!(FastOp, x) == 31);
    assert!(RNONE == 16 && MEMORY == 40 && LOAD == 42);
    assert!(W_LAST[2] == 64 && W_LAST[4] == 64);
    assert!(A_ADD == 0 && A_SUB == 1 && A_AND == 2 && A_OR == 3 && A_XOR == 4);
    assert!(S_SHL == 0 && S_SHR == 1 && S_SAR == 2);
};

// Put a dispatch at the end of every row. The next indirect branch then
// has a different PC for each current instruction. No address is stored in
// the decoded stream, only a selector and two register numbers.
macro_rules! select {
    () => {
        concat!(
            "ldrh {tok:w}, [{stream}], #2\n",
            "ubfx {target}, {tok}, #8, #6\n",
            "and {d:w}, {tok:w}, #15\n",
            "ubfx {s:w}, {tok:w}, #4, #4\n",
            "add {target}, {table}, {target}, lsl #7\n",
            "br {target}\n"
        )
    };
}
macro_rules! row {
    ($($work:expr),*) => {
        concat!(
            ".p2align 7\n",
            $($work, "\n",)*
            "add {op}, {op}, #32\nsubs {left}, {left}, #1\nb.eq 9f\n",
            select!()
        )
    };
}
macro_rules! put {
    () => {
        "str {v}, [{regs}, {d}, lsl #3]"
    };
}
macro_rules! rr {
    () => {
        "ldr {pb}, [{regs}, {s}, lsl #3]"
    };
}
macro_rules! ri {
    () => {
        "ldr {pb}, [{op}, #16]"
    };
}
macro_rules! binary {
    ($w:literal, $ins:literal, $rhs:expr) => {
        row!(
            $rhs,
            "ldr {pa}, [{regs}, {d}, lsl #3]",
            "mov {pending}, {op}",
            concat!($ins, " {v:", $w, "}, {pa:", $w, "}, {pb:", $w, "}"),
            put!()
        )
    };
}
macro_rules! alu {
    ($w:literal, $rhs:expr) => {
        concat!(
            binary!($w, "add", $rhs),
            binary!($w, "sub", $rhs),
            binary!($w, "and", $rhs),
            binary!($w, "orr", $rhs),
            binary!($w, "eor", $rhs)
        )
    };
}
macro_rules! unary {
    ($w:literal) => {
        concat!(
            row!(
                "ldr {v}, [{regs}, {s}, lsl #3]",
                concat!("mov {v:", $w, "}, {v:", $w, "}"),
                put!()
            ),
            row!(
                "ldr {pa}, [{regs}, {d}, lsl #3]",
                "mov {pending}, {op}",
                concat!("neg {v:", $w, "}, {pa:", $w, "}"),
                put!()
            ),
            row!(
                "ldr {v}, [{regs}, {d}, lsl #3]",
                concat!("mvn {v:", $w, "}, {v:", $w, "}"),
                put!()
            )
        )
    };
}
macro_rules! shifts {
    ($w:literal) => {
        concat!(
            binary!($w, "lsl", ri!()),
            binary!($w, "lsr", ri!()),
            binary!($w, "asr", ri!())
        )
    };
}
// Count zero still zero-extends a word, with the previous flags intact.
macro_rules! cl {
    ($ins:literal) => {
        row!(
            "ldr {v}, [{regs}, {d}, lsl #3]",
            "mov {v:w}, {v:w}",
            "ldr {tmp:w}, [{regs}, #8]",
            "and {tmp:w}, {tmp:w}, #31",
            "cbz {tmp:w}, 5f",
            "mov {pending}, {op}",
            "mov {pa}, {v}",
            "mov {pb}, {tmp}",
            concat!($ins, " {v:w}, {v:w}, {tmp:w}"),
            "5:",
            put!()
        )
    };
}
macro_rules! extend {
    ($ins:literal, $w:literal) => {
        row!(
            "ldr {v}, [{regs}, {s}, lsl #3]",
            concat!($ins, " {v:", $w, "}, {v:w}"),
            put!()
        )
    };
}
macro_rules! address {
    () => {
        concat!(
            "ldrh {tok:w}, [{op}, #30]\nldr {addr}, [{op}, #8]\n",
            "ldr {tmp}, [{regs}, {s}, lsl #3]\nadd {addr}, {addr}, {tmp}\n",
            "tbnz {tok:w}, #4, 7f\nand {s:w}, {tok:w}, #15\n",
            "lsr {tmp:w}, {tok:w}, #14\nldr {s}, [{regs}, {s}, lsl #3]\n",
            "lsl {s}, {s}, {tmp}\nadd {addr}, {addr}, {s}\n7:\n"
        )
    };
}
macro_rules! guard {
    () => {
        concat!(
            address!(),
            "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 9f\n"
        )
    };
    ($mask:literal) => {
        concat!(guard!(), "tst {addr}, #", $mask, "\nb.ne 9f\n")
    };
}

#[inline(always)]
pub(super) unsafe fn run(
    regs: &mut [u64; 16],
    ops: *const FastOp,
    tokens: *const u16,
    n: usize,
) -> (usize, *const FastOp, u64, u64) {
    debug_assert!((4..BLK_MAX_INSNS).contains(&n));
    let mut left = n;
    let (pending, a, b);
    // SAFETY: every row has at most 29 instructions before alignment.
    // Acquire/release accesses require the natural alignment and a numeric
    // guard for eight bytes. Anything else resumes at the original op.
    // A guard precedes every mutation of the pending producer for that op.
    unsafe {
        core::arch::asm!(
            "adr {table}, 3f",
            "mov {pending}, xzr", "mov {pa}, xzr", "mov {pb}, xzr",
            select!(),
            ".p2align 7",
            "3:",
            alu!("w", rr!()), unary!("w"), alu!("x", rr!()), unary!("x"),
            alu!("w", ri!()), row!("ldr {v:w}, [{op}, #16]", put!()),
            alu!("x", ri!()), row!("ldr {v}, [{op}, #16]", put!()),
            shifts!("w"), shifts!("x"), cl!("lsl"), cl!("lsr"), cl!("asr"),
            extend!("uxtb", "w"), extend!("uxth", "w"), row!(),
            row!(address!(), "mov {v:w}, {addr:w}", put!()),
            row!(address!(), "str {addr}, [{regs}, {d}, lsl #3]"),
            row!(guard!(), "ldarb {v:w}, [{addr}]", put!()),
            row!(guard!(1), "ldarh {v:w}, [{addr}]", put!()),
            row!(guard!(3), "ldar {v:w}, [{addr}]", put!()),
            row!(guard!(7), "ldar {v}, [{addr}]", put!()),
            row!(guard!(), "ldr {v}, [{regs}, {d}, lsl #3]", "stlrb {v:w}, [{addr}]"),
            row!(guard!(1), "ldr {v}, [{regs}, {d}, lsl #3]", "stlrh {v:w}, [{addr}]"),
            row!(guard!(3), "ldr {v}, [{regs}, {d}, lsl #3]", "stlr {v:w}, [{addr}]"),
            row!(guard!(7), "ldr {v}, [{regs}, {d}, lsl #3]", "stlr {v}, [{addr}]"),
            alu!("w", concat!(guard!(3), "ldar {pb:w}, [{addr}]")),
            alu!("x", concat!(guard!(7), "ldar {pb}, [{addr}]")),
            extend!("sxtb", "w"), extend!("sxth", "w"),
            extend!("sxtb", "x"), extend!("sxth", "x"),
            "9:",
            regs = in(reg) regs.as_mut_ptr(),
            stream = inout(reg) tokens => _,
            op = inout(reg) ops => _,
            left = inout(reg) left,
            limit = in(reg) (1u64 << 47) - 0x10000 - 8,
            pending = out(reg) pending, pa = out(reg) a, pb = out(reg) b,
            table = out(reg) _, target = out(reg) _, tok = out(reg) _,
            d = out(reg) _, s = out(reg) _, tmp = out(reg) _,
            v = out(reg) _, addr = out(reg) _,
            options(nostack),
        );
    }
    (n - left, pending, a, b)
}
