//! The table shares no writable state. Its 128 rows start 128 bytes apart.
//! On a 16 KiB boundary the seven-bit selector replaces exactly bits 7–13
//! of the previous row address. It cannot branch outside this function. Address
//! formation masks register indices and tests the absent-index marker.

use super::*;

pub(super) mod links;

const _: () = {
    assert!(core::mem::size_of::<FastOp>() == 32);
    assert!(core::mem::align_of::<FastOp>() >= 4);
    assert!(core::mem::offset_of!(FastOp, disp) == 8);
    assert!(core::mem::offset_of!(FastOp, imm) == 16);
    assert!(core::mem::offset_of!(FastOp, w) == 26);
    assert!(core::mem::offset_of!(FastOp, r0) == 27);
    assert!(core::mem::offset_of!(FastOp, r1) == 28);
    assert!(core::mem::offset_of!(FastOp, base) == 29);
    assert!(core::mem::offset_of!(FastOp, index) == 30);
    assert!(core::mem::offset_of!(FastOp, x) == 31);
    assert!(RNONE == 16 && MEMORY == 40 && LOAD == 42);
    assert!(W_LAST[2] == 64 && W_LAST[4] == 64);
    assert!(A_ADD == 0 && A_SUB == 1 && A_AND == 2 && A_OR == 3 && A_XOR == 4);
    assert!(A_TEST == 6);
    assert!(S_SHL == 0 && S_SHR == 1 && S_SAR == 2);
};

// Put a dispatch at the end of every row. The next indirect branch then
// has a different PC for each current instruction. No address is stored in
// the decoded stream, only a selector and two register numbers. Only
// this macro writes the table address after the initial alignment check.
macro_rules! select {
    () => {
        concat!(
            "ldrh {tok:w}, [{stream}], #2\n",
            "bfi {table}, {tok}, #7, #7\n",
            "ubfx {d:w}, {tok:w}, #8, #4\n",
            "ubfx {s:w}, {tok:w}, #12, #4\n",
            "br {table}\n"
        )
    };
}
macro_rules! row {
    ($($work:expr),* $(,)?) => {
        concat!(
            ".p2align 7\n2:\n",
            $($work, "\n",)*
            "add {op}, {op}, #32\nsubs {left}, {left}, #1\nb.eq 9f\n",
            select!(),
            ".if (. - 2b) > 128\n.error \"scalar handler exceeds 128 bytes\"\n.endif\n"
        )
    };
}
macro_rules! put {
    () => {
        "str {v}, [{regs}, {d}, lsl #3]"
    };
}
macro_rules! put_integer {
    () => {
        concat!("tbnz {tok:w}, #7, 40f\n", put!())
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
    ($w:literal, $ins:literal, $rhs:expr, $store:expr) => {
        row!(
            $rhs,
            "ldr {pa}, [{regs}, {d}, lsl #3]",
            "mov {pending}, {op}",
            concat!($ins, " {v:", $w, "}, {pa:", $w, "}, {pb:", $w, "}"),
            $store
        )
    };
}
macro_rules! alu {
    ($w:literal, $rhs:expr, $store:expr) => {
        concat!(
            binary!($w, "add", $rhs, $store),
            binary!($w, "sub", $rhs, $store),
            binary!($w, "and", $rhs, $store),
            binary!($w, "orr", $rhs, $store),
            binary!($w, "eor", $rhs, $store)
        )
    };
}
macro_rules! unary {
    ($w:literal, $store:expr, $neg_variant:expr, $not_variant:expr) => {
        concat!(
            row!(
                "ldr {v}, [{regs}, {s}, lsl #3]",
                concat!("mov {v:", $w, "}, {v:", $w, "}"),
                $store
            ),
            row!(
                $neg_variant,
                "ldr {pa}, [{regs}, {d}, lsl #3]",
                "mov {pending}, {op}",
                concat!("neg {v:", $w, "}, {pa:", $w, "}"),
                $store
            ),
            row!(
                $not_variant,
                "ldr {v}, [{regs}, {d}, lsl #3]",
                concat!("mvn {v:", $w, "}, {v:", $w, "}"),
                $store
            )
        )
    };
}
macro_rules! shifts {
    ($w:literal $(, $alternate:expr)?) => {
        concat!(
            binary!($w, "lsl", ri!(), put!()),
            binary!($w, "lsr", ri!(), put!()),
            binary!($w, "asr", concat!($($alternate, "\n",)? ri!()), put!())
        )
    };
}
// Bits 0..15 track conditional GPR writes. Bits 16..21 track updates
// to individual flags. Clear only the latter at the first partial update
// following a full producer, including across linked block boundaries.
macro_rules! partial {
    () => {
        "tbnz {pending}, #0, 5f\nuxth {written:w}, {written:w}\norr {pending}, {pending}, #1\n5:"
    };
}
macro_rules! record_write {
    () => {
        "mov {s}, #1\nlsl {s}, {s}, {d}\norr {written}, {written}, {s}"
    };
}

// Count zero still zero-extends a word, with the previous flags intact.
// A zero-count doubleword shift makes no write at all.
macro_rules! cl {
    ($ins:literal) => {
        row!(
            "ldr {v}, [{regs}, {d}, lsl #3]",
            "ldr {tmp:w}, [{regs}, #8]",
            "tbnz {tok:w}, #7, 6f",
            "mov {v:w}, {v:w}",
            "and {tmp:w}, {tmp:w}, #31",
            "cbz {tmp:w}, 5f",
            "mov {pending}, {op}",
            "mov {pa}, {v}",
            "mov {pb}, {tmp}",
            concat!($ins, " {v:w}, {v:w}, {tmp:w}"),
            "b 5f",
            "6: and {tmp:w}, {tmp:w}, #63",
            "cbz {tmp:w}, 8f",
            "mov {pending}, {op}",
            "mov {pa}, {v}",
            "mov {pb}, {tmp}",
            concat!($ins, " {v}, {v}, {tmp}"),
            record_write!(),
            "5:",
            put!(),
            "8:"
        )
    };
}
macro_rules! extend {
    ($ins:literal, $w:literal) => {
        row!(
            "ldr {v}, [{regs}, {s}, lsl #3]",
            "tbz {tok:w}, #7, 6f",
            "lsr {v}, {v}, #8",
            "6:",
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
        concat!(address!(), guard!(range))
    };
    (range) => {
        "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 9f\n"
    };
    ($mask:literal) => {
        concat!(guard!(), "tst {addr}, #", $mask, "\nb.ne 9f\n")
    };
}

// Mirror mem::load_acq. Never form an unaligned reference or issue an
// unaligned LDAR. One width-matched ordinary load and an acquire barrier
// cover both intra-granule and crossing accesses on the slow arm.
macro_rules! ordered_load {
    ($mask:literal, $size:literal, $dst:literal) => {
        concat!(guard!(), ordered_load!(checked, $mask, $size, $dst))
    };
    (checked, $mask:literal, $size:literal, $dst:literal) => {
        concat!(
            "tst {addr}, #",
            $mask,
            "\nb.ne 6f\n",
            "ldar",
            $size,
            " ",
            $dst,
            ", [{addr}]\nb 8f\n",
            "6: ldr",
            $size,
            " ",
            $dst,
            ", [{addr}]\ndmb ishld\n8:\n"
        )
    };
}

// A misaligned guest MOV is still one store at the original width. As
// in mem::store_rel_misaligned, use a release fence before that access.
// Aligned stores retain the atomic STLR path.
macro_rules! ordered_store {
    ($mask:literal, $size:literal, $src:literal, $load:literal) => {
        concat!(
            row!(
                guard!(),
                $load,
                concat!("tst {addr}, #", $mask),
                "b.ne 6f",
                concat!("stlr", $size, " ", $src, ", [{addr}]"),
                "8:"
            ),
            // Keep the aligned path straight through to the next row.
            "6: dmb ish\nstr",
            $size,
            " ",
            $src,
            ", [{addr}]\nb 8b\n",
            ".if (. - 2b) > 128\n.error \"scalar store exceeds 128 bytes\"\n.endif\n"
        )
    };
}

macro_rules! compare {
    ($rhs:expr) => {
        row!(
            $rhs,
            "ldr {pa}, [{regs}, {d}, lsl #3]",
            "mov {pending}, {op}"
        )
    };
}
// Subtraction after left alignment preserves signed and unsigned ordering
// and overflow at every guest width. TEST compares (lhs & rhs) with zero.
// Keep the raw snapshots untouched for later CMOVs and exit flag recovery.
macro_rules! compare_cc {
    (word) => {
        "cmp {pa:w}, {pb:w}"
    };
    (general) => {
        concat!(
            "ldrb {tmp:w}, [{pending}, #26]\nneg {tmp:w}, {tmp:w}\n",
            "lsl {addr}, {pa}, {tmp}\nlsl {target}, {pb}, {tmp}\n",
            "ldrb {tmp:w}, [{pending}, #31]\nand {tmp:w}, {tmp:w}, #63\n",
            "cmp {tmp:w}, #6\nand {tmp}, {addr}, {target}\n",
            "csel {addr}, {tmp}, {addr}, eq\ncsel {target}, xzr, {target}, eq\n",
            "cmp {addr}, {target}"
        )
    };
}
macro_rules! select_cc {
    ($w:ident, $cc:literal) => {
        row!(
            // Normalize before loading the source into the same scratch
            // register. Ordinary LDRs preserve the condition flags.
            compare_cc!($w),
            "ldr {tmp}, [{regs}, {s}, lsl #3]",
            "ldr {v}, [{regs}, {d}, lsl #3]",
            "tbnz {tok:w}, #7, 6f",
            concat!("csel {v:w}, {tmp:w}, {v:w}, ", $cc),
            "b 5f",
            "6:",
            concat!("b.", $cc, " 7f"),
            "b 8f",
            "7: mov {v}, {tmp}",
            record_write!(),
            "5:",
            put!(),
            "8:"
        )
    };
}
// Subtraction inverts the sense of carry compared with x86. Parity is
// excluded when encoding. The operand snapshots survive consecutive CMOVs.
macro_rules! conditions {
    ($w:ident) => {
        concat!(
            select_cc!($w, "vs"),
            select_cc!($w, "vc"),
            select_cc!($w, "lo"),
            select_cc!($w, "hs"),
            select_cc!($w, "eq"),
            select_cc!($w, "ne"),
            select_cc!($w, "ls"),
            select_cc!($w, "hi"),
            select_cc!($w, "mi"),
            select_cc!($w, "pl"),
            select_cc!($w, "lt"),
            select_cc!($w, "ge"),
            select_cc!($w, "le"),
            select_cc!($w, "gt")
        )
    };
}
macro_rules! read_lhs {
    ($rhs:expr $(, $store:expr)?) => {
        concat!(
            row!(guard!(), "ldarb {pa:w}, [{addr}]", $rhs, "mov {pending}, {op}"
                $(, concat!($store, "b {v:w}, [{addr}]"))?),
            row!(guard!(1), "ldarh {pa:w}, [{addr}]", $rhs, "mov {pending}, {op}"
                $(, concat!($store, "h {v:w}, [{addr}]"))?),
            row!(guard!(3), "ldar {pa:w}, [{addr}]", $rhs, "mov {pending}, {op}"
                $(, concat!($store, " {v:w}, [{addr}]"))?),
            row!(guard!(7), "ldar {pa}, [{addr}]", $rhs, "mov {pending}, {op}"
                $(, concat!($store, " {v}, [{addr}]"))?)
        )
    };
}
macro_rules! memory_rhs {
    () => {
        "ldr {pb}, [{regs}, {d}, lsl #3]"
    };
}

// The two memory guards retire distinct prefixes. The first observes
// the byte count. The second also observes the decremented cursor and
// its release store. Never repeat a read when the frame aliases the data.
macro_rules! refill {
    () => {
        concat!(
            "90: ldr {addr}, [{regs}, {s}, lsl #3]\nldr {tmp}, [{op}, #72]\n",
            "add {addr}, {addr}, {tmp}\nldr {v:w}, [{regs}, #8]\n",
            "lsr {pb:w}, {v:w}, #3\nstr {pb}, [{regs}, {d}, lsl #3]\n",
            "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 94f\n",
            "tst {addr}, #7\nb.ne 91f\nldar {pa}, [{addr}]\n",
            "sub {v}, {pa}, {pb}\nstlr {v}, [{addr}]\nb 92f\n",
            "91: ldr {pa}, [{addr}]\ndmb ishld\nsub {v}, {pa}, {pb}\n",
            "dmb ish\nstr {v}, [{addr}]\n",
            "92: ldrb {d:w}, [{op}, #91]\nand {d:w}, {d:w}, #15\n",
            put!(), "\n",
            "sub {tmp}, {v}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 93f\n",
            "tst {v}, #7\nb.ne 95f\nldar {v}, [{v}]\nb 96f\n",
            "95: ldr {v}, [{v}]\ndmb ishld\n",
            "96: orr {v}, {v}, #1\nldr {pa}, [{regs}, #8]\n",
            "and {tmp:w}, {pa:w}, #7\nstrb {tmp:w}, [{regs}, #8]\nbic {written}, {written}, #2\n",
            "ldrb {d:w}, [{op}, #187]\nand {d:w}, {d:w}, #15\n",
            "mov {pb}, #7\nadd {pending}, {op}, #224\ncbz {tmp:w}, 97f\n",
            "mov {pa}, {v}\nmov {pb}, {tmp}\nadd {pending}, {op}, #256\nlsl {v}, {v}, {tmp}\n",
            "97: ", put!(), "\n",
            "add {stream}, {stream}, #16\nadd {op}, {op}, #288\n",
            "subs {left}, {left}, #9\nb.eq 9f\n",
            select!(),
            "93: add {pending}, {op}, #96\nsub {left}, {left}, #5\nb 9f\n",
            "94: mov {pa}, {v}\nmov {pb}, #3\nadd {pending}, {op}, #32\nsub {left}, {left}, #2\nb 9f\n"
        )
    };
}

// Variable shifts use the low six bits, so negating the position in a
// full register gives exactly the count from NEG CL. The final AND owns
// all arithmetic flags. Its two inputs must survive a later side exit.
macro_rules! extract {
    () => {
        concat!(
            "120: ldr {tmp}, [{regs}, {d}, lsl #3]\nldr {v}, [{regs}, {s}, lsl #3]\n",
            "ldrb {d:w}, [{op}, #91]\nldrb {s:w}, [{op}, #188]\n",
            "neg {tmp}, {tmp}\nand {d:w}, {d:w}, #15\nand {s:w}, {s:w}, #15\n",
            "lsr {pb}, {v}, {tmp}\nldr {tmp}, [{regs}, {s}, lsl #3]\n",
            "str {pb}, [{regs}, {d}, lsl #3]\nldrb {d:w}, [{op}, #155]\n",
            "mov {tmp:w}, {tmp:w}\nmov {pa}, #1\nlsl {pa}, {pa}, {tmp}\n",
            "sub {pa}, {pa}, #1\nand {d:w}, {d:w}, #15\n",
            "str {tmp}, [{regs}, #8]\nand {v}, {pa}, {pb}\n",
            put!(),
            "\n",
            "add {pending}, {op}, #256\nadd {stream}, {stream}, #16\nadd {op}, {op}, #288\n",
            "subs {left}, {left}, #9\nb.eq 9f\n",
            select!()
        )
    };
}

// A 32-bit table read supplies both the 16-bit store and shift count.
// The two guards can retire two or three instructions. Preserve the
// index in tok until both checks succeed. A zero effective count leaves
// the second SHR's flags and the stream's original width intact.
macro_rules! table_emit {
    () => {
        concat!(
            "31: ldr {pa}, [{regs}, {d}, lsl #3]\nldr {pb}, [{op}, #48]\n",
            "lsr {tok}, {pa}, {pb}\nldr {addr}, [{regs}, {s}, lsl #3]\n",
            "add {addr}, {addr}, {tok}, lsl #2\nadd {pending}, {op}, #32\n",
            "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 38f\n",
            "tst {addr}, #3\nb.ne 32f\nldar {s:w}, [{addr}]\nb 33f\n",
            "32: ldr {s:w}, [{addr}]\ndmb ishld\n",
            "33: ldrb {target:w}, [{op}, #91]\nand {target:w}, {target:w}, #15\n",
            "ldrb {tmp:w}, [{op}, #125]\nand {tmp:w}, {tmp:w}, #15\n",
            "ldr {addr}, [{regs}, {tmp}, lsl #3]\nstr {s}, [{regs}, {target}, lsl #3]\n",
            "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 37f\n",
            "tbnz {addr}, #0, 34f\nstlrh {s:w}, [{addr}]\nb 35f\n",
            "34: dmb ish\nstrh {s:w}, [{addr}]\n",
            "35: lsr {v:w}, {s:w}, #16\nstr {v}, [{regs}, #8]\n",
            "ands {pb}, {v}, #63\nb.eq 36f\n",
            "add {pending}, {op}, #192\nlsl {v}, {pa}, {pb}\n",
            put!(),
            "\n",
            record_write!(),
            "\nb 39f\n",
            "36: mov {pa}, {s}\nmov {pb}, #16\nadd {pending}, {op}, #160\n",
            "39: add {stream}, {stream}, #12\nadd {op}, {op}, #224\n",
            "subs {left}, {left}, #7\nb.eq 9f\n",
            select!(),
            "37: sub {left}, {left}, #1\n",
            "38: str {tok}, [{regs}, #8]\nsub {left}, {left}, #2\nb 9f\n"
        )
    };
}

// MOV + SHR + indexed MOVZX + SHL. The guard precedes all four writes,
// including the saved flag operands. A zero count leaves SHR's flags and
// the stream register's original width live. The caller still charges all
// four instructions and owns the remaining (possibly aliased) store.
macro_rules! lookup_shift {
    () => {
        concat!(
            "30: ldr {v}, [{regs}, {d}, lsl #3]\n",
            "ldr {tmp}, [{op}, #48]\nlsr {tok}, {v}, {tmp}\n",
            "ldr {addr}, [{regs}, {s}, lsl #3]\n",
            "add {addr}, {addr}, {tok}, lsl #1\n",
            "ldr {s}, [{op}, #72]\nadd {addr}, {addr}, {s}\n",
            "sub {s}, {addr}, #16, lsl #12\ncmp {s}, {limit}\nb.hi 9f\n",
            "tbnz {addr}, #0, 9f\nldarh {s:w}, [{addr}]\n",
            "mov {pa}, {v}\nstr {s}, [{regs}, #8]\n",
            "ands {s}, {s}, #63\nadd {pending}, {op}, #32\n",
            "csel {pb}, {tmp}, {s}, eq\nb.eq 5f\n",
            "add {pending}, {op}, #96\nlsl {v}, {pa}, {s}\n",
            put!(),
            "\n",
            record_write!(),
            "\n",
            "5: add {stream}, {stream}, #6\nadd {op}, {op}, #128\n",
            "subs {left}, {left}, #4\nb.eq 9f\n",
            select!()
        )
    };
}

/// Returns the remaining rows in the final prefix. Conditional writes
/// matter only when tracking widths for a single prefix.
///
/// # Safety
/// The first block owns `n` encoded rows and a tail token. A non-null
/// graph and cursor must describe the same live, immutable decode arena
/// throughout this call, with a current stamp and width tracking off.
/// Every admitted successor owns its own encoded rows and following
/// token. Only scratch registers may change on a declined transfer.
#[inline(always)]
pub(super) unsafe fn run(
    regs: &mut [u64; 16],
    ops: *const FastOp,
    tokens: *const u16,
    n: usize,
    flags: &mut Pending,
    graph: *const links::Graph,
    cursor: &mut links::Cursor,
) -> (usize, u16) {
    debug_assert!((1..BLK_MAX_INSNS).contains(&n));
    let mut left = n;
    let mut written = u64::from(flags.partial) << 16;
    // SAFETY: every row fits within its 32-instruction alignment.
    // All accesses have a numeric guard for eight bytes. Acquire and
    // release instructions also require natural alignment.
    // A guard precedes every mutation of the pending producer for that op.
    unsafe {
        core::arch::asm!(
            "adr {table}, 3f",
            // Decline the entire prefix if a linker lost the table alignment.
            "tst {table}, #0x3fff", "b.ne 9f",
            select!(),
            // The initial dispatch jumps over these handlers. Reuse space
            // before the table's alignment boundary.
            extract!(),
            // The decoder resolved the address, never the contents. Use
            // the same guard and ordered load as a register-based MOV.
            "122: ldr {addr}, [{op}, #8]",
            guard!(range),
            "cbnz {s:w}, 123f",
            ordered_load!(checked, 3, "", "{v:w}"),
            "b 124f",
            "123:",
            ordered_load!(checked, 7, "", "{v}"),
            "124:", put!(),
            "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            // BT updates just CF. Keep any other overrides and the
            // previous full producer, including across a failed guard.
            "135: ldr {v}, [{regs}, {s}, lsl #3]", "b 137f",
            "136: ldr {v}, [{op}, #16]",
            "137: ldrb {tmp:w}, [{op}, #26]", "ldr {addr}, [{regs}, {d}, lsl #3]",
            "sub {tmp:w}, {tmp:w}, #1", "and {v:w}, {v:w}, {tmp:w}",
            "lsr {v}, {addr}, {v}", "and {v:w}, {v:w}, #1", "orr {v:w}, {v:w}, #2",
            partial!(), "bfi {written}, {v}, #16, #2",
            "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            ".p2align 14",
            "3:",
            alu!("w", rr!(), put_integer!()), unary!("w", put_integer!(), "", ""),
            alu!("x", rr!(), put!()), unary!("x", put!(), "tbnz {tok:w}, #7, 70f", "tbnz {tok:w}, #7, 71f"),
            alu!("w", ri!(), put_integer!()), row!("ldr {v:w}, [{op}, #16]", put_integer!()),
            alu!("x", ri!(), put!()),
            row!("tbnz {tok:w}, #7, 60f", "ldr {v}, [{op}, #16]", put!()),
            shifts!("w", "tbnz {tok:w}, #7, 31f"), shifts!("x", "tbnz {tok:w}, #7, 89f"),
            cl!("lsl"), cl!("lsr"), cl!("asr"),
            extend!("uxtb", "w"),
            row!("tbnz {tok:w}, #7, 50f", "ldr {v}, [{regs}, {s}, lsl #3]", "uxth {v:w}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 30f"),
            row!("tbnz {tok:w}, #7, 90f", address!(), "mov {v:w}, {addr:w}", put!()),
            row!("tbz {tok:w}, #7, 5f", "ldr {addr}, [{op}, #8]", "cbnz {s:w}, 83f", "b 8f",
                 "5:", address!(), "8: str {addr}, [{regs}, {d}, lsl #3]"),
            row!(guard!(), "ldarb {v:w}, [{addr}]", put!()),
            row!(ordered_load!(1, "h", "{v:w}"), put!()),
            row!(ordered_load!(3, "", "{v:w}"), put!()),
            row!(ordered_load!(7, "", "{v}"), put!()),
            row!("mov {target}, {tok}", guard!(), "ldr {v}, [{regs}, {d}, lsl #3]",
                 "tbz {target:w}, #7, 6f", "lsr {v}, {v}, #8", "6: stlrb {v:w}, [{addr}]"),
            ordered_store!(1, "h", "{v:w}", "ldr {v}, [{regs}, {d}, lsl #3]"),
            ordered_store!(3, "", "{v:w}", "ldr {v}, [{regs}, {d}, lsl #3]"),
            ordered_store!(7, "", "{v}", "ldr {v}, [{regs}, {d}, lsl #3]"),
            alu!("w", ordered_load!(3, "", "{pb:w}"), put!()),
            alu!("x", ordered_load!(7, "", "{pb}"), put!()),
            extend!("sxtb", "w"),
            row!("tbnz {tok:w}, #7, 80f", "ldr {v}, [{regs}, {s}, lsl #3]", "sxth {v:w}, {v:w}", put!()),
            extend!("sxtb", "x"),
            row!("tbnz {tok:w}, #7, 86f", "ldr {v}, [{regs}, {s}, lsl #3]", "sxth {v}, {v:w}", put!()),
            // 64..69. CMP and TEST, register first operand.
            compare!(rr!()), compare!(ri!()),
            compare!(concat!(guard!(), "ldarb {pb:w}, [{addr}]")),
            compare!(ordered_load!(1, "h", "{pb:w}")),
            compare!(ordered_load!(3, "", "{pb:w}")),
            compare!(ordered_load!(7, "", "{pb}")),
            // 70..89. Immediate stores and ordinary (unlocked) memory ALU.
            row!(guard!(), "ldr {v:w}, [{op}, #16]", "stlrb {v:w}, [{addr}]"),
            ordered_store!(1, "h", "{v:w}", "ldr {v:w}, [{op}, #16]"),
            ordered_store!(3, "", "{v:w}", "ldr {v:w}, [{op}, #16]"),
            ordered_store!(7, "", "{v}", "ldr {v}, [{op}, #16]"),
            read_lhs!(ri!(), "add {v}, {pa}, {pb}\ncbz {d:w}, 5f\norr {v}, {pa}, {pb}\n5: stlr"),
            read_lhs!(ri!(), "sub {v}, {pa}, {pb}\ncbz {d:w}, 5f\nand {v}, {pa}, {pb}\n5: stlr"),
            read_lhs!(ri!()),
            read_lhs!(memory_rhs!()),
            // 90..95. Sign extension through 64 bits.
            row!("tbnz {tok:w}, #7, 120b", guard!(), "ldarb {v:w}, [{addr}]", "sxtb {v:w}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 135b", ordered_load!(1, "h", "{v:w}"), "sxth {v:w}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 122b", guard!(), "ldarb {v:w}, [{addr}]", "sxtb {v}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 136b", ordered_load!(1, "h", "{v:w}"), "sxth {v}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 61f", "ldr {v}, [{regs}, {s}, lsl #3]", "sxtw {v}, {v:w}", put!()),
            row!(ordered_load!(3, "", "{v:w}"), "sxtw {v}, {v:w}", put!()),
            // 96..123. CMOV following a proved CMP, SUB or TEST.
            conditions!(word), conditions!(general),
            // 124..127. Unlocked ADD with a register source.
            read_lhs!(memory_rhs!(), "add {v}, {pa}, {pb}\nstlr"),
            lookup_shift!(),
            refill!(),
            table_emit!(),
            // Only the low byte or halfword is written. Retire any
            // conditional width attached to an older value of this GPR.
            "40: ldrb {tmp:w}, [{op}, #26]",
            "add {addr}, {regs}, {d}, lsl #3",
            "tbnz {tmp:w}, #4, 41f",
            "strb {v:w}, [{addr}]",
            "b 42f",
            "41: strh {v:w}, [{addr}]",
            "42: mov {s}, #1",
            "lsl {s}, {s}, {d}",
            "bic {written}, {written}, {s}",
            "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            // Scan and count. BSF/BSR with a zero input preserve both
            // the destination and its ABI width. BSF models CF the same
            // way as FastOp. BSR preserves the previous carry.
            "50: ldrb {tmp:w}, [{op}, #28]",
            "and {tmp:w}, {tmp:w}, #15",
            "ldr {v}, [{regs}, {tmp}, lsl #3]",
            "tbz {s:w}, #1, 51f",
            "rbit {v}, {v}",
            "tbnz {s:w}, #0, 51f",
            "lsr {v}, {v}, #32",
            "51: clz {tmp:w}, {v:w}",
            "clz {v}, {v}",
            "tst {s:w}, #1",
            "csel {v}, {v}, {tmp}, ne",
            partial!(),
            "mov {tmp}, #32",
            "and {addr}, {s}, #1",
            "lsl {tmp}, {tmp}, {addr}",
            "cmp {v}, {tmp}",
            "cset {addr:w}, eq", "orr {addr:w}, {addr:w}, #2",
            "tbnz {s:w}, #3, 52f",
            "bfi {written}, {addr}, #16, #2",
            "52: tbz {s:w}, #2, 55f",
            "bfi {written}, {addr}, #18, #2",
            "b.eq 54f",
            "tbz {s:w}, #3, 53f",
            "sub {tmp}, {tmp}, #1",
            "sub {v}, {tmp}, {v}", "b 53f",
            "55: cmp {v}, #0", "cset {addr:w}, eq", "orr {addr:w}, {addr:w}, #2",
            "bfi {written}, {addr}, #18, #2",
            "53:", put!(), record_write!(),
            "54: add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            // PUSH and POP use the actual stack slot. A single-op guard
            // precedes the endpoint check. On a failed endpoint check,
            // retire exactly one op and check the following row normally.
            // Commit RSP after every access so PUSH RSP reads its real value.
            "60: ldr {addr}, [{regs}, #32]",
            "sub {addr}, {addr}, #8",
            "sub {tmp}, {addr}, #16, lsl #12",
            "cmp {tmp}, {limit}", "b.hi 9f", "tst {addr}, #7", "b.ne 9f",
            "cbz {s:w}, 63f", "cmp {s}, {left}", "b.hs 63f",
            "sub {tmp}, {tmp}, {s}, lsl #3", "cmp {tmp}, {limit}", "b.hi 63f",
            "sub {left}, {left}, {s}", "add {op}, {op}, {s}, lsl #5",
            "64: ldr {v}, [{regs}, {d}, lsl #3]",
            "stlr {v}, [{addr}]", "str {addr}, [{regs}, #32]",
            "ldrh {d:w}, [{stream}], #2", "ubfx {d:w}, {d:w}, #8, #4",
            "sub {addr}, {addr}, #8", "subs {s:w}, {s:w}, #1", "b.ne 64b",
            "63: ldr {v}, [{regs}, {d}, lsl #3]",
            "stlr {v}, [{addr}]", "b 62f",
            "61: ldr {addr}, [{regs}, #32]",
            "sub {tmp}, {addr}, #16, lsl #12",
            "cmp {tmp}, {limit}", "b.hi 9f", "tst {addr}, #7", "b.ne 9f",
            "cbz {s:w}, 65f", "cmp {s}, {left}", "b.hs 65f",
            "add {tmp}, {tmp}, {s}, lsl #3", "cmp {tmp}, {limit}", "b.hi 65f",
            "sub {left}, {left}, {s}", "add {op}, {op}, {s}, lsl #5",
            "66: ldar {v}, [{addr}]", put!(),
            "add {addr}, {addr}, #8", "str {addr}, [{regs}, #32]",
            "ldrh {d:w}, [{stream}], #2", "ubfx {d:w}, {d:w}, #8, #4",
            "subs {s:w}, {s:w}, #1", "b.ne 66b",
            "65: ldar {v}, [{addr}]",
            "add {addr}, {addr}, #8", put!(),
            "62: str {addr}, [{regs}, #32]",
            "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            // IMUL reg,reg or reg,reg,imm. Keep the low result and
            // compare the full signed product with its sign extension.
            // Override CF/OF together, preserving any earlier ZF override.
            "70: ldr {addr}, [{regs}, {d}, lsl #3]",
            "ldr {tmp}, [{regs}, {s}, lsl #3]", "b 72f",
            "71: ldr {addr}, [{regs}, {s}, lsl #3]",
            "ldr {tmp}, [{op}, #16]",
            "72: ldrb {tok:w}, [{op}, #26]",
            "tbnz {tok:w}, #6, 73f",
            "smull {v}, {addr:w}, {tmp:w}",
            "cmp {v}, {v:w}, sxtw",
            "mov {v:w}, {v:w}", "b 74f",
            "73: mul {v}, {addr}, {tmp}",
            "smulh {tmp}, {addr}, {tmp}",
            "cmp {tmp}, {v}, asr #63",
            "74: cset {tmp:w}, ne", "orr {tmp:w}, {tmp:w}, #2",
            partial!(),
            "bfi {written}, {tmp}, #16, #2", "bfi {written}, {tmp}, #20, #2", put!(),
            "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            // ADC/SBB reg,0 after a proved compare. Decode the input
            // carry before either saved operand can be overwritten.
            "80:", compare_cc!(general),
            "cset {pb}, lo",
            "ldr {pa}, [{regs}, {d}, lsl #3]",
            "mov {pending}, {op}",
            "add {v}, {pa}, {pb}", "tbz {s:w}, #1, 81f",
            "sub {v}, {pa}, {pb}",
            "81: tbnz {s:w}, #0, 82f", "mov {v:w}, {v:w}",
            "82:", put!(),
            "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            // Publish the table base before computing the address. On a
            // guard failure exactly the LEA has retired. Both saved flag
            // operands stay untouched until the signed offset is available.
            "83: str {addr}, [{regs}, {d}, lsl #3]",
            "add {op}, {op}, #32", "sub {left}, {left}, #1",
            "ldrb {s:w}, [{op}, #30]", "and {s:w}, {s:w}, #15",
            "ldr {v}, [{regs}, {s}, lsl #3]",
            "add {target}, {addr}, {v}, lsl #2",
            "sub {tmp}, {target}, #16, lsl #12", "cmp {tmp}, {limit}", "b.hi 9f",
            "tst {target}, #3", "b.ne 84f",
            "ldar {pa:w}, [{target}]", "b 85f",
            "84: ldr {pa:w}, [{target}]", "dmb ishld",
            "85: sxtw {pa}, {pa:w}", "mov {pb}, {addr}",
            "ldrb {d:w}, [{op}, #27]", "and {d:w}, {d:w}, #15",
            "add {pending}, {op}, #32", "add {v}, {pa}, {pb}", put!(),
            "add {stream}, {stream}, #4", "add {op}, {op}, #64",
            "subs {left}, {left}, #2", "b.eq 9f",
            select!(),
            // DIV r32 uses the full EDX:EAX dividend. The quotient fits
            // iff EDX < divisor, which excludes zero too. DIV r64 needs
            // a zero high half for UDIV. On any miss leave both implicit
            // destinations untouched and resume at the actual divide.
            "86: ldr {tmp}, [{regs}, {d}, lsl #3]",
            "ldr {addr}, [{regs}, #16]", "ldr {v}, [{regs}]",
            "cbnz {s:w}, 87f", "cmp {addr:w}, {tmp:w}", "b.hs 9f",
            "mov {v:w}, {v:w}", "orr {addr}, {v}, {addr}, lsl #32",
            "mov {tmp:w}, {tmp:w}", "b 88f",
            "87: cbz {tmp}, 9f", "cbnz {addr}, 9f", "mov {addr}, {v}",
            "88: udiv {v}, {addr}, {tmp}", "msub {addr}, {v}, {tmp}, {addr}",
            "str {v}, [{regs}]", "str {addr}, [{regs}, #16]",
            "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            // SETcc uses the same condition table as a chain transfer.
            // The source nibble is cc - 1. Leave the saved operands intact
            // for a second consumer and use the ordinary partial-write path.
            "89:", compare_cc!(general), "mrs {tmp}, nzcv",
            "ldrh {v:w}, [{conditions}, {s}, lsl #1]", "lsr {tmp}, {tmp}, #28",
            "lsr {v:w}, {v:w}, {tmp:w}", "and {v:w}, {v:w}, #1", "b 40b",
            "9:",
            links::follow!(),
            graph = in(reg) graph,
            conditions = in(reg) links::SUB.as_ptr(),
            slot_shift = const BlockCache::SLOT_SHIFT,
            current = inout(reg) cursor.entry,
            budget = inout(reg) cursor.budget,
            links = inout(reg) cursor.links,
            regs = in(reg) regs.as_mut_ptr(),
            stream = inout(reg) tokens => _,
            op = inout(reg) ops => _,
            left = inout(reg) left,
            limit = in(reg) (1u64 << 47) - 0x10000 - 8,
            pending = inout(reg) flags.tagged, pa = inout(reg) flags.lhs, pb = inout(reg) flags.rhs,
            written = inout(reg) written,
            table = out(reg) _, target = out(reg) _, tok = out(reg) _,
            d = out(reg) _, s = out(reg) _, tmp = out(reg) _,
            v = out(reg) _, addr = out(reg) _,
            options(nostack),
        );
    }
    flags.partial = (written >> 16) as u16;
    (left, written as u16)
}
