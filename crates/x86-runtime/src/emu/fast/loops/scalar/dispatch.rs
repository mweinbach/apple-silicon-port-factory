//! The table shares no writable state. Its 128 rows start 128 bytes apart.
//! On a 16 KiB boundary the seven-bit selector replaces exactly bits 7–13
//! of the previous row address. It cannot branch outside this function. Address
//! formation masks register indices and tests the absent-index marker.

use super::*;

pub(super) mod links;

const _: () = {
    assert!(core::mem::offset_of!(Cpu, gpr) == 0);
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
        concat!("ldrh {tok:w}, [{stream}], #2\n", select!(ready))
    };
    (ready) => {
        concat!(
            "bfi {table}, {tok}, #7, #7\n",
            "ubfx {d:w}, {tok:w}, #8, #4\n",
            "ubfx {s:w}, {tok:w}, #12, #4\n",
            "br {table}\n"
        )
    };
}
// The prefix owns n rows plus a tail token. Read that word while
// advancing the current operation. The last row passes it directly to
// follow! at 117, even if the word is zero and chaining must stop.
macro_rules! row {
    ($($work:expr),* $(,)?) => {
        concat!(
            ".p2align 7\n2:\n",
            $($work, "\n",)*
            "ldrh {tok:w}, [{stream}], #2\nadd {op}, {op}, #32\n",
            "subs {left}, {left}, #1\nb.eq 117f\n",
            select!(ready),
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
// Bits 0..15 track conditional GPR writes. Bits 16..21 track updates
// to individual flags and bit 22 marks an INC/DEC snapshot. Clear all
// flag metadata at the first partial update after a full producer, even
// when the two writes are in different linked blocks.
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
macro_rules! base {
    () => {
        concat!(
            "ldr {addr}, [{op}, #8]\n",
            "ldr {tmp}, [{regs}, {s}, lsl #3]\nadd {addr}, {addr}, {tmp}\n"
        )
    };
}
macro_rules! address {
    () => {
        concat!(
            "ldrh {tok:w}, [{op}, #30]\n",
            base!(),
            "tbnz {tok:w}, #4, 7f\nand {s:w}, {tok:w}, #15\n",
            "lsr {tmp:w}, {tok:w}, #14\nldr {s}, [{regs}, {s}, lsl #3]\n",
            "lsl {s}, {s}, {tmp}\nadd {addr}, {addr}, {s}\n7:\n"
        )
    };
}
macro_rules! guard {
    (base) => {
        concat!(base!(), guard!(range))
    };
    () => {
        concat!(address!(), guard!(range))
    };
    (vector) => {
        "sub {tmp}, {addr}, #16, lsl #12\nsub {v}, {limit}, #8\ncmp {tmp}, {v}\nb.hi 9f\n"
    };
    (transfer) => {
        "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 119f\n"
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

// The common aligned load falls through to the write and dispatch.
// Keep the exact-width unaligned load and acquire fence off that path.
macro_rules! load_row {
    ($mask:literal, $size:literal, $dst:literal) => {
        load_row!($mask, $size, $dst, guard!())
    };
    ($mask:literal, $size:literal, $dst:literal, $guard:expr_2021) => {
        concat!(
            row!(
                $guard,
                concat!("tst {addr}, #", $mask),
                "b.ne 6f",
                concat!("ldar", $size, " ", $dst, ", [{addr}]"),
                "8:",
                put!()
            ),
            "6: ldr",
            $size,
            " ",
            $dst,
            ", [{addr}]\ndmb ishld\nb 8b\n",
            ".if (. - 2b) > 128\n.error \"scalar load exceeds 128 bytes\"\n.endif\n"
        )
    };
}

// A misaligned guest MOV is still one store at the original width. As
// in mem::store_rel_misaligned, use a release fence before that access.
// Aligned stores retain the atomic STLR path.
macro_rules! ordered_store {
    ($mask:literal, $size:literal, $src:literal, $load:literal) => {
        ordered_store!($mask, $size, $src, $load, guard!())
    };
    ($mask:literal, $size:literal, $src:literal, $load:literal, $guard:expr_2021) => {
        concat!(
            row!(
                $guard,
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
    () => {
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
// The row and its two exits share one list of numeric labels. Each row
// saves the original operands before testing. A stopped link must still
// materialize the guest flags and leave the Jcc itself for the caller.
// Advance stream over the branch token for the relative link convention.
macro_rules! branch_table {
    ($emit:ident) => {
        concat!(
            $emit!(test, "cbz {tmp},", 201, 200, 110),
            $emit!(test, "cbnz {tmp},", 203, 202, 111),
            $emit!(test, "tbnz {tmp}, #63,", 205, 204, 112),
            $emit!(test, "tbz {tmp}, #63,", 207, 206, 113),
            $emit!(cmp, "lo", 209, 208),
            $emit!(cmp, "hs", 211, 210),
            $emit!(cmp, "eq", 213, 212),
            $emit!(cmp, "ne", 215, 214),
            $emit!(cmp, "ls", 217, 216),
            $emit!(cmp, "hi", 219, 218),
            $emit!(cmp, "lt", 221, 220),
            $emit!(cmp, "ge", 223, 222),
            $emit!(cmp, "le", 225, 224),
            $emit!(cmp, "gt", 227, 226)
        )
    };
}

macro_rules! branch_row {
    (test, $branch:literal, $yes:literal, $no:literal, $row:literal) => {
        concat!(
            ".p2align 7\n2:\n",
            "tbnz {tok:w}, #7, 7",
            $row,
            "f\n",
            "ldr {pa}, [{regs}, {d}, lsl #3]\nmov {pending}, {op}\nmov {pb}, {pa}\n",
            "add {op}, {op}, #32\nadd {stream}, {stream}, #2\nmov {left}, xzr\n",
            "lsl {s}, {s}, #3\nlsl {tmp}, {pa}, {s}\n",
            $branch,
            " ",
            $yes,
            "f\nb ",
            $no,
            "f\n",
            ".if (. - 2b) > 128\n.error \"test branch row overflow\"\n.endif\n"
        )
    };
    (cmp, $cc:literal, $yes:literal, $no:literal) => {
        concat!(
            ".p2align 7\n2:\n",
            "ldrb {tmp:w}, [{op}, #26]\nldr {pa}, [{regs}, {d}, lsl #3]\n",
            "tbz {tok:w}, #7, 6f\nldr {pb}, [{op}, #16]\nb 7f\n",
            "6: ldr {pb}, [{regs}, {s}, lsl #3]\n7: mov {pending}, {op}\n",
            "add {op}, {op}, #32\nadd {stream}, {stream}, #2\nmov {left}, xzr\n",
            "neg {tmp}, {tmp}\nlsl {d}, {pa}, {tmp}\nlsl {s}, {pb}, {tmp}\n",
            "cmp {d}, {s}\nb.",
            $cc,
            " ",
            $yes,
            "f\nb ",
            $no,
            "f\n",
            ".if (. - 2b) > 128\n.error \"compare branch row overflow\"\n.endif\n"
        )
    };
}

macro_rules! branch_exits {
    ($kind:ident, $cc:literal, $yes:literal, $no:literal $(, $cold:literal)?) => {
        branch_exits!($yes, $no)
    };
    ($yes:literal, $no:literal) => {
        concat!(
            $no,
            ": ",
            links::cached!(fall),
            $yes,
            ": ",
            links::cached!(taken)
        )
    };
}

macro_rules! read_lhs {
    ($rhs:expr_2021 $(, $store:expr_2021)?; $b:literal, $h:literal, $w:literal, $q:literal) => {
        concat!(
            row!(concat!($b, ":"), guard!(), "ldarb {pa:w}, [{addr}]", $rhs, "mov {pending}, {op}"
                $(, concat!($store, "b {v:w}, [{addr}]"))?),
            row!(concat!($h, ":"), guard!(1), "ldarh {pa:w}, [{addr}]", $rhs, "mov {pending}, {op}"
                $(, concat!($store, "h {v:w}, [{addr}]"))?),
            row!(concat!($w, ":"), guard!(3), "ldar {pa:w}, [{addr}]", $rhs, "mov {pending}, {op}"
                $(, concat!($store, " {v:w}, [{addr}]"))?),
            row!(concat!($q, ":"), guard!(7), "ldar {pa}, [{addr}]", $rhs, "mov {pending}, {op}"
                $(, concat!($store, " {v}, [{addr}]"))?)
        )
    };
}
macro_rules! memory_rhs {
    () => {
        "ldr {pb}, [{regs}, {d}, lsl #3]"
    };
}

pub(super) mod branches;
pub(super) mod bytes;
pub(super) mod frames;
pub(super) mod indexed;
mod indirect;
pub(super) mod pairs;
pub(super) mod predicates;
use predicates::{memory_row, predicate_row};
mod streams;
mod updates;

/// Returns the remaining rows in the final prefix. Conditional writes
/// matter only when tracking widths for a single prefix.
///
/// # Safety
/// The first block owns `n` encoded rows and a tail token. A non-null
/// graph and cursor must describe the same live, immutable decode arena
/// throughout this call, with a current stamp and width tracking off.
/// Every admitted successor owns its own encoded rows and following
/// token. Only scratch registers may change on a declined transfer.
// Keep the aligned table in its own function. Inlining it into the
// chain loop can put a compiler-generated test-bit branch more than
// 32 KiB from its target, depending on the Rust control flow around it.
#[inline(never)]
pub(super) unsafe fn run(
    cpu: &mut Cpu,
    ops: *const FastOp,
    tokens: *const u16,
    n: usize,
    flags: &mut Pending,
    graph: *const links::Graph,
    cursor: &mut links::Cursor,
) -> (usize, u16) {
    debug_assert!((1..BLK_MAX_INSNS).contains(&n));
    let mut left = n;
    let limit = (1u64 << 47) - 0x10000 - 8;
    #[cfg(test)]
    let limit = cursor
        .last_scalar_address
        .map_or(limit, |last| last.checked_sub(0x10000).unwrap().min(limit));
    let target: u64;
    let mut written = u64::from(flags.partial) << 16;
    // SAFETY: every row fits within its 32-instruction alignment.
    // Scalar accesses guard eight bytes, XMM transfers guard sixteen.
    // Acquire and release instructions also require natural alignment.
    // A guard precedes every mutation of the pending producer for that op.
    unsafe {
        core::arch::asm!(
            // Keep the direct-map base and generation live for the chain.
            // No graph means no chained transfers, including fused tails.
            "mov {bank}, xzr", "cbz {graph}, 690f",
            "ldp {bank}, {generation}, [{graph}, #48]",
            "690: adr {table}, 3f",
            // Decline the entire prefix if a linker lost the table alignment.
            "tst {table}, #0x3fff", "b.ne 9f",
            select!(),
            ".p2align 14",
            "3:",
            alu!("w", rr!(), put_integer!()), unary!("w", put_integer!(), "", ""),
            binary!("x", "add", concat!("tbnz {tok:w}, #7, 830f\n", rr!()), put!()),
            binary!("x", "sub", concat!("tbnz {tok:w}, #7, 831f\n", rr!()), put!()),
            binary!("x", "and", concat!("tbnz {tok:w}, #7, 450f\n", rr!()), put!()),
            binary!("x", "orr", concat!("tbnz {tok:w}, #7, 451f\n", rr!()), put!()),
            binary!("x", "eor", concat!("tbnz {tok:w}, #7, 832f\n", rr!()), put!()),
            unary!("x", put!(), "tbnz {tok:w}, #7, 70f", "tbnz {tok:w}, #7, 71f"),
            alu!("w", ri!(), put_integer!()), row!("ldr {v:w}, [{op}, #16]", put_integer!()),
            binary!("x", "add", concat!("tbnz {tok:w}, #7, 470f\n", ri!()), put!()),
            binary!("x", "sub", concat!("tbnz {tok:w}, #7, 472f\n", ri!()), put!()),
            binary!("x", "and", concat!("tbnz {tok:w}, #7, 370f\n", ri!()), put!()),
            binary!("x", "orr", concat!("tbnz {tok:w}, #7, 375f\n", ri!()), put!()),
            binary!("x", "eor", concat!("tbnz {tok:w}, #7, 371f\n", ri!()), put!()),
            row!("tbnz {tok:w}, #7, 60f", "ldr {v}, [{op}, #16]", put!()),
            // 28..33. Immediate shifts. The alternate left and right
            // rows handle masked merges (32) and memory comparisons (64).
            binary!("w", "lsl", concat!("tbnz {tok:w}, #7, 632f\n", ri!()), put!()),
            binary!("w", "lsr", concat!("tbnz {tok:w}, #7, 633f\n", ri!()), put!()),
            binary!("w", "asr", concat!("tbnz {tok:w}, #7, 31f\n", ri!()), put!()),
            binary!("x", "lsl", concat!("tbnz {tok:w}, #7, 731f\n", ri!()), put!()),
            binary!("x", "lsr", concat!("tbnz {tok:w}, #7, 732f\n", ri!()), put!()),
            binary!("x", "asr", concat!("tbnz {tok:w}, #7, 89f\n", ri!()), put!()),
            cl!("lsl"), cl!("lsr"), cl!("asr"),
            extend!("uxtb", "w"),
            row!("tbnz {tok:w}, #7, 50f", "ldr {v}, [{regs}, {s}, lsl #3]", "uxth {v:w}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 30f"),
            row!("tbnz {tok:w}, #7, 90f", address!(), "mov {v:w}, {addr:w}", put!()),
            row!("tbz {tok:w}, #7, 5f", "ldr {addr}, [{op}, #8]", "cbnz {s:w}, 83f", "b 8f",
                 "5:", address!(), "8: str {addr}, [{regs}, {d}, lsl #3]"),
            row!("tbnz {tok:w}, #7, 390f", guard!(), "ldarb {v:w}, [{addr}]", put!()),
            load_row!(1, "h", "{v:w}", concat!("tbnz {tok:w}, #7, 701f\n", guard!())),
            load_row!(3, "", "{v:w}", concat!("tbnz {tok:w}, #7, 624f\n", guard!())),
            load_row!(7, "", "{v}", concat!("tbnz {tok:w}, #7, 623f\n", guard!())),
            row!("mov {target}, {tok}", guard!(), "ldr {v}, [{regs}, {d}, lsl #3]",
                 "tbz {target:w}, #7, 6f", "lsr {v}, {v}, #8", "6: stlrb {v:w}, [{addr}]"),
            ordered_store!(1, "h", "{v:w}", "ldr {v}, [{regs}, {d}, lsl #3]", concat!("tbnz {tok:w}, #7, 704f\n", guard!())),
            ordered_store!(3, "", "{v:w}", "ldr {v}, [{regs}, {d}, lsl #3]", concat!("tbnz {tok:w}, #7, 748f\n", guard!())),
            ordered_store!(7, "", "{v}", "ldr {v}, [{regs}, {d}, lsl #3]", concat!("tbnz {tok:w}, #7, 749f\n", guard!())),
            pairs::slot!("w", "add", 3, "{pb:w}", 400),
            pairs::slot!("w", "sub", 3, "{pb:w}", 401),
            pairs::slot!("w", "and", 3, "{pb:w}", 402),
            pairs::slot!("w", "orr", 3, "{pb:w}", 403),
            pairs::slot!("w", "eor", 3, "{pb:w}", 404),
            pairs::slot!("x", "add", 7, "{pb}", 405),
            pairs::slot!("x", "sub", 7, "{pb}", 406),
            pairs::slot!("x", "and", 7, "{pb}", 407),
            pairs::slot!("x", "orr", 7, "{pb}", 408),
            pairs::slot!("x", "eor", 7, "{pb}", 409),
            extend!("sxtb", "w"),
            row!("tbnz {tok:w}, #7, 80f", "ldr {v}, [{regs}, {s}, lsl #3]", "sxth {v:w}, {v:w}", put!()),
            extend!("sxtb", "x"),
            row!("tbnz {tok:w}, #7, 86f", "ldr {v}, [{regs}, {s}, lsl #3]", "sxth {v}, {v:w}", put!()),
            // 64..69. CMP and TEST, register first operand.
            compare!(concat!("tbnz {tok:w}, #7, 380f\n", rr!())),
            compare!(concat!("tbnz {tok:w}, #7, 381f\n", ri!())),
            compare!(concat!("tbnz {tok:w}, #7, 142f\n", guard!(), "ldarb {pb:w}, [{addr}]")),
            compare!(concat!("tbnz {tok:w}, #7, 139f\n", ordered_load!(1, "h", "{pb:w}"))),
            compare!(concat!("tbnz {tok:w}, #7, 145f\n", ordered_load!(3, "", "{pb:w}"))),
            compare!(concat!("tbnz {tok:w}, #7, 769f\n", ordered_load!(7, "", "{pb}"))),
            // 70..89. Immediate stores and ordinary (unlocked) memory ALU.
            row!("tbnz {tok:w}, #7, 140f", guard!(), "ldr {v:w}, [{op}, #16]", "stlrb {v:w}, [{addr}]"),
            ordered_store!(1, "h", "{v:w}", "ldr {v:w}, [{op}, #16]", concat!("tbnz {tok:w}, #7, 505f\n", guard!())),
            ordered_store!(3, "", "{v:w}", "ldr {v:w}, [{op}, #16]", concat!("tbnz {tok:w}, #7, 506f\n", guard!())),
            ordered_store!(7, "", "{v}", "ldr {v}, [{op}, #16]", concat!("tbnz {tok:w}, #7, 674f\n", guard!())),
            // 74..89. Keep short sign, comparison and test tails in
            // the table. Each plain selector still names its memory row.
            predicates::sign_rows!(),
            predicates::low!(predicate_row),
            // 90..95. Sign extension through 64 bits.
            row!("tbnz {tok:w}, #7, 120f", guard!(), "ldarb {v:w}, [{addr}]", "sxtb {v:w}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 135f", ordered_load!(1, "h", "{v:w}"), "sxth {v:w}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 122f", guard!(), "ldarb {v:w}, [{addr}]", "sxtb {v}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 136f", ordered_load!(1, "h", "{v:w}"), "sxth {v}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 61f", "ldr {v}, [{regs}, {s}, lsl #3]", "sxtw {v}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 494f", ordered_load!(3, "", "{v:w}"), "sxtw {v}, {v:w}", put!()),
            // 96..109. Base + displacement, with no index or scale to decode.
            // Share the LEA rows with full-register moves. Read or write
            // exactly one Q register, with the same barriers as vector::narrow.
            row!("tbz {tok:w}, #7, 150f", address!(), guard!(vector),
                 "ldr q0, [{addr}]", "dmb ishld", "add {tmp}, {regs}, #{xmm_off}", "str q0, [{tmp}, {d}, lsl #4]", "b 151f",
                 "150: ldr {addr}, [{op}, #8]", "ldr {tmp}, [{regs}, {s}, lsl #3]", "add {v:w}, {addr:w}, {tmp:w}", put!(), "151:"),
            row!("tbz {tok:w}, #7, 150f", address!(), guard!(vector),
                 "add {tmp}, {regs}, #{xmm_off}", "ldr q0, [{tmp}, {d}, lsl #4]", "dmb ishst", "str q0, [{addr}]", "b 151f",
                 "150:", base!(), "str {addr}, [{regs}, {d}, lsl #3]", "151:"),
            row!(guard!(base), "ldarb {v:w}, [{addr}]", put!()),
            load_row!(1, "h", "{v:w}", guard!(base)),
            load_row!(3, "", "{v:w}", guard!(base)),
            load_row!(7, "", "{v}", guard!(base)),
            // The alternate entries of the byte and halfword stores
            // keep a signed load live through its shift or byte joins.
            row!("tbnz {tok:w}, #7, 971f", guard!(base), "ldr {v}, [{regs}, {d}, lsl #3]", "stlrb {v:w}, [{addr}]"),
            ordered_store!(1, "h", "{v:w}", "ldr {v}, [{regs}, {d}, lsl #3]", concat!("tbnz {tok:w}, #7, 974f\n", guard!(base))),
            ordered_store!(3, "", "{v:w}", "ldr {v}, [{regs}, {d}, lsl #3]", guard!(base)),
            ordered_store!(7, "", "{v}", "ldr {v}, [{regs}, {d}, lsl #3]", guard!(base)),
            row!("tbnz {tok:w}, #7, 174f", guard!(base), ordered_load!(checked, 3, "", "{v:w}"), "sxtw {v}, {v:w}", put!()),
            row!("tbnz {tok:w}, #7, 7107f", guard!(base), "ldarb {pa:w}, [{addr}]", ri!(), "mov {pending}, {op}"),
            row!("tbnz {tok:w}, #7, 490f", guard!(base), "tst {addr}, #3", "b.ne 9f", "ldar {pa:w}, [{addr}]", ri!(), "mov {pending}, {op}"),
            row!("tbnz {tok:w}, #7, 7109f", guard!(base), "tst {addr}, #7", "b.ne 9f", "ldar {pa}, [{addr}]", ri!(), "mov {pending}, {op}"),
            // 110..123. TEST and CMP immediately followed by Jcc.
            // TEST rows share their alternate selectors with memory comparisons.
            branch_table!(branch_row),
            // 124..127. Wider memory comparisons against zero.
            predicates::high!(predicate_row),
            predicates::memory!(memory_row),
            // Keep every short test-bit branch on the same side of the
            // 16 KiB alignment padding as its row. Growth of a helper or
            // another inlined copy must not put its label out of reach.
            read_lhs!(ri!(), "add {v}, {pa}, {pb}\ncbz {d:w}, 5f\norr {v}, {pa}, {pb}\n5: stlr"; 600, 601, 602, 603),
            read_lhs!(ri!(), "sub {v}, {pa}, {pb}\ncbz {d:w}, 5f\nand {v}, {pa}, {pb}\n5: stlr"; 604, 605, 606, 607),
            read_lhs!(ri!(); 608, 609, 610, 611),
            read_lhs!(memory_rhs!(); 612, 613, 614, 615),
            read_lhs!(memory_rhs!(), "add {v}, {pa}, {pb}\nstlr"; 616, 617, 618, 619),
            streams::extract!(),
            streams::field_lookup!(),
            // The decoder resolved the address, never the contents. Use
            // the same guard and ordered load as a register-based MOV.
            "122: ldr {addr}, [{op}, #8]",
            guard!(range),
            "tbnz {s:w}, #0, 123f",
            ordered_load!(checked, 3, "", "{v:w}"),
            "cbz {s:w}, 124f",
            "sxtw {v}, {v:w}",
            "b 124f",
            "123:",
            ordered_load!(checked, 7, "", "{v}"),
            "124:", put!(),
            "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            // Read the live dword before replacing a previous comparison.
            // Source zero is [disp],imm. Source one is reg,[disp].
            "832: ldr {addr}, [{op}, #8]", guard!(range), ordered_load!(checked, 3, "", "{v:w}"),
            "cbnz {s:w}, 833f", ri!(), "mov {pa}, {v}", "b 834f",
            "833: ldr {pa}, [{regs}, {d}, lsl #3]", "mov {pb}, {v}",
            "834: mov {pending}, {op}", "ldrh {tok:w}, [{stream}], #2",
            "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 117f", select!(ready),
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
            streams::read_pair!(),
            streams::read_tag!(),
            pairs::shifted!(),
            self::bytes::signed!(),
            pairs::dispatch!(),
            self::bytes::join!(),
            self::bytes::table_load!(),
            self::indexed::count_and_compare!(),
            self::indexed::load_advance!(),
            bytes::merge!(),
            predicates::byte_pairs!(),
            updates::increment!(),
            // SHR r64,imm / TZCNT r32,src32 / OR r32,imm. Preserve both
            // destinations in program order, including when they alias.
            "139: ldr {v}, [{regs}, {s}, lsl #3]", "ldr {tmp}, [{op}, #16]",
            "lsr {v}, {v}, {tmp}", "str {v}, [{regs}, {s}, lsl #3]",
            "rbit {pa:w}, {v:w}", "clz {pa:w}, {pa:w}",
            "add {pending}, {op}, #64", "ldr {pb}, [{op}, #80]",
            "orr {v:w}, {pa:w}, {pb:w}", put!(),
            "add {stream}, {stream}, #4", "add {op}, {op}, #96",
            "subs {left}, {left}, #3", "b.eq 9f",
            select!(),
            streams::lookup_shift!(),
            streams::refill!(),
            streams::table_emit!(),
            // Narrow logical operations preserve the high GPR bits. Save
            // both original inputs for flags before the shared low write.
            "831:", guard!(), "ldrb {tmp:w}, [{op}, #26]", "tbnz {tmp:w}, #4, 835f",
            "ldarb {pb:w}, [{addr}]", "b 836f",
            "835:", ordered_load!(checked, 1, "h", "{pb:w}"),
            "836: ldr {pa}, [{regs}, {d}, lsl #3]", "mov {pending}, {op}",
            "ldrb {tmp:w}, [{op}, #31]", "and {tmp:w}, {tmp:w}, #63", "cmp {tmp:w}, #3",
            "orr {v}, {pa}, {pb}", "b.eq 40f", "eor {v}, {pa}, {pb}", "b.hi 40f",
            "and {v}, {pa}, {pb}", "b 40f",
            // Load the addressed width before changing any part of the GPR.
            "390:", guard!(), "ldrb {tmp:w}, [{op}, #26]", "tbnz {tmp:w}, #4, 391f",
            "ldarb {v:w}, [{addr}]", "b 40f",
            "391:", ordered_load!(checked, 1, "h", "{v:w}"),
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
            frames::enter_leave!(),
            // PUSH and POP use the actual stack slot. A single-op guard
            // precedes the endpoint check. On a failed endpoint check,
            // retire exactly one op and check the following row normally.
            // Each ordinary PUSH commits RSP so PUSH RSP reads its real value.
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
            "376:",
            "sub {tmp}, {addr}, #16, lsl #12",
            "cmp {tmp}, {limit}", "b.hi 9f", "tst {addr}, #7", "b.ne 9f",
            "cbz {s:w}, 65f", "cmp {s}, {left}", "b.hs 65f",
            "add {tmp}, {tmp}, {s}, lsl #3", "cmp {tmp}, {limit}", "b.hi 65f",
            "sub {left}, {left}, {s}", "add {op}, {op}, {s}, lsl #5",
            "66: ldar {v}, [{addr}]", put!(),
            // POP RSP cannot be encoded. Publish RSP once at the end
            // of a validated span, or after a single ordinary POP.
            "add {addr}, {addr}, #8",
            "ldrh {d:w}, [{stream}], #2", "ubfx {d:w}, {d:w}, #8, #4",
            "subs {s:w}, {s:w}, #1", "b.ne 66b",
            "65: ldar {v}, [{addr}]",
            "add {addr}, {addr}, #8", put!(),
            // A following RET can use this RSP without a register-file
            // reload. Any other tail keeps the normal validation path.
            "62: str {addr}, [{regs}, #32]",
            "ldrh {tok:w}, [{stream}], #2", "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.ne 379f",
            "cmp {tok:w}, #15, lsl #12", "b.ne 117f", "cbz {graph}, 119f", "b 316f",
            "379:",
            select!(ready),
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
            "80:", compare_cc!(),
            "cset {pb}, lo",
            "ldr {pa}, [{regs}, {d}, lsl #3]",
            "mov {pending}, {op}",
            "add {v}, {pa}, {pb}", "tbz {s:w}, #1, 81f",
            "sub {v}, {pa}, {pb}",
            "81: tbnz {s:w}, #0, 82f", "mov {v:w}, {v:w}",
            "82:", put!(),
            "add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            self::indexed::before_table!(),
            // Retire the LEA before the range check. When a direct link
            // proved the predecessor compared this exact index register,
            // its full value is still live in pa. The table stays mutable.
            // Only forward_index! supplies a live pointer for a later
            // spill. A regular dispatch may reuse the index alone.
            "83: and {s:w}, {s:w}, #7", "str {addr}, [{regs}, {d}, lsl #3]",
            "add {op}, {op}, #32", "sub {left}, {left}, #1",
            "add {target}, {addr}, {pa}, lsl #2", "tbnz {s:w}, #2, 360f",
            "ldrb {v:w}, [{op}, #30]", "and {v:w}, {v:w}, #15",
            "ldr {v}, [{regs}, {v}, lsl #3]",
            "add {target}, {addr}, {v}, lsl #2",
            "360: sub {tmp}, {target}, #16, lsl #12", "cmp {tmp}, {limit}", "b.hi 9f",
            self::indirect::probe_slot!(),
            "tst {target}, #3", "b.ne 84f",
            "ldar {pa:w}, [{target}]", "b 85f",
            "84: ldr {pa:w}, [{target}]", "dmb ishld",
            "85: sxtw {pa}, {pa:w}", "mov {pb}, {addr}",
            "ldrb {d:w}, [{op}, #27]", "and {d:w}, {d:w}, #15",
            "add {pending}, {op}, #32", "add {target}, {pa}, {pb}", "str {target}, [{regs}, {d}, lsl #3]",
            "add {stream}, {stream}, #4", "add {op}, {op}, #64",
            "subs {left}, {left}, #2", "tbnz {s:w}, #1, 361f", "b.eq 9f",
            select!(),
            // The ADD has retired. A failed spill must leave that result
            // and its flags visible and resume at the unexecuted MOV.
            // A proved store source is still in v. Always form the
            // address from the register file after publishing the ADD.
            "361: tbz {s:w}, #0, 362f", "tbnz {s:w}, #3, 367f",
            "ldrh {tmp:w}, [{stream}]", "ubfx {s:w}, {tmp:w}, #12, #4",
            "ubfx {d:w}, {tmp:w}, #8, #4", "ldr {v}, [{regs}, {d}, lsl #3]", "b 368f",
            "367: ldrb {s:w}, [{op}, #29]", "and {s:w}, {s:w}, #15",
            "368:", guard!(base), "tst {addr}, #7", "b.ne 363f",
            "stlr {v}, [{addr}]", "b 364f",
            "363: dmb ish", "str {v}, [{addr}]",
            "364: add {op}, {op}, #32", "mov {left}, xzr",
            // The relative table already resolved the destination. This
            // jump has no return-slot access or stack update.
            "362: cbz {graph}, 119f", self::indirect::lookup!(relative),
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
            // SETcc and CMOV use the same truth table. The source nibble
            // is cc - 1. A false 32-bit CMOV still zero-extends its
            // destination. A false 64-bit CMOV leaves the width untouched.
            "830:", branches::require_compare!(9),
            "89:", compare_cc!(), "mrs {tmp}, nzcv",
            "ldrh {v:w}, [{conditions}, {s}, lsl #1]", "lsr {tmp}, {tmp}, #28",
            "lsr {v:w}, {v:w}, {tmp:w}", "and {v:w}, {v:w}, #1",
            "ldrb {s:w}, [{op}, #26]", "tbnz {s:w}, #3, 40b",
            "ldrb {tmp:w}, [{op}, #28]", "and {tmp:w}, {tmp:w}, #15",
            "ldr {tmp}, [{regs}, {tmp}, lsl #3]",
            "tbnz {s:w}, #6, 151f",
            "cmp {v:w}, #0", "ldr {v}, [{regs}, {d}, lsl #3]",
            "csel {v:w}, {tmp:w}, {v:w}, ne", "b 152f",
            "151: cbz {v:w}, 153f", "mov {v}, {tmp}",
            record_write!(),
            "152:", put!(),
            "153: add {op}, {op}, #32", "subs {left}, {left}, #1", "b.eq 9f",
            select!(),
            // A single branch has no prefix to retire. The op pointer
            // and the live flag operands still name the original state.
            "450: mov {left}, xzr", "cbz {d:w}, 107f", "cbz {graph}, 119f",
            "cmp {d:w}, #1", "b.eq 303f", "b 305f",
            "451: mov {left}, xzr", "mov {s}, {d}", "b 455f",
            "9:",
            links::follow!(),
            step = in(reg) core::ptr::addr_of_mut!(flags.increment),
            graph = in(reg) graph,
            conditions = in(reg) links::SUB.as_ptr(),
            slot_shift = const BlockCache::SLOT_SHIFT,
            frame_setup = const frames::SETUP,
            relative_lea = const 41 | VARIANT,
            sign_byte = const predicates::SIGNED_BYTE,
            masked_merge = const self::bytes::MASKED_MERGE,
            count_byte = const self::indexed::COUNT_BYTE,
            from_copy = const self::indexed::FROM_COPY,
            after_store = const self::indexed::AFTER_STORE,
            cmp_imm = const K_CMPJ_RI,
            cond_branch = const K_JCC,
            jump_op = const K_JMP,
            ret_op = const K_RET,
            only_jump = const branches::JUMP,
            only_call = const branches::CALL,
            only_ret = const branches::RETURN,
            region_call = const REGION_CALL,
            only_cond = const branches::CONDITIONAL,
            single_stamp = const (FIRST as u16) << 8 | 1,
            call_op = const K_CALL,
            call_reg = const K_CALL_R,
            call_mem = const K_CALL_M,
            edge_mask = const ((1usize << edges::BITS) - 1) << 5,
            bank = out(reg) _,
            generation = out(reg) _,
            edge_width = const edges::BITS + 1,
            current = inout(reg) cursor.entry,
            budget = inout(reg) cursor.budget,
            links = inout(reg) cursor.links,
            // Use one CPU base for the GPR file and the two XMM rows,
            // leaving a host register free for the edge generation.
            regs = in(reg) core::ptr::from_mut(cpu),
            xmm_off = const core::mem::offset_of!(Cpu, xmm),
            out("v0") _,
            stream = inout(reg) tokens => _,
            op = inout(reg) ops => _,
            left = inout(reg) left,
            limit = in(reg) limit,
            pending = inout(reg) flags.tagged, pa = inout(reg) flags.lhs, pb = inout(reg) flags.rhs,
            written = inout(reg) written,
            table = out(reg) _, target = out(reg) target, tok = out(reg) _,
            d = out(reg) _, s = out(reg) _, tmp = out(reg) _,
            v = out(reg) _, addr = out(reg) _,
            memo = out(reg) _, key = out(reg) _,
            options(nostack),
        );
    }
    if left >= BLK_MAX_INSNS {
        // left carries the consumed-transfer marker or the guarded RSP.
        cursor.loaded_target = Some(target);
        left = 0;
    }
    flags.partial = (written >> 16) as u16;
    (left, written as u16)
}
