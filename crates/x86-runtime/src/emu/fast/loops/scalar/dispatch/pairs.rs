//! Common scalar pairs use one dispatch. Both operations must already be
//! encodable, and a second memory guard can retire just the first operation.

use super::*;

// These are the original selectors produced by encode(). Testing
// the entire low byte excludes competing fusions and narrow variants.
const COPY: u8 = 13;
const ADD: u8 = 22;
const LOAD32: u8 = 100;
const LOAD64: u8 = 101;
const STORE32: u8 = 104;
const STORE64: u8 = 105;
const SIGNED: u8 = 106;
const INDEXED_LEA: u8 = 41;
const MULTIPLY: u8 = 15 | VARIANT;

pub(in super::super) fn fuse(ops: &[FastOp], rows: &mut [u16]) {
    debug_assert_eq!(rows.len(), ops.len());
    let mut i = 0;
    while i + 1 < rows.len() {
        let (a, b) = (&ops[i], &ops[i + 1]);
        // The second selector proves the kind and width of its local
        // flag producer. SETcc shares those selectors but has no second
        // register, so check the consumer as well. Reserve 162..164 for
        // byte CMP + CMOVE, dword CMP + CMOVLE and dword TEST + CMOVG.
        let select = b.kind == K_CMOV_RR && b.w == 32;
        let id = match (rows[i] as u8, rows[i + 1] as u8) {
            (107, 141) if select && a.x & 63 == A_CMP && b.x & 63 == 5 => 34,
            (64, 226) if select && a.x & 63 == A_CMP && b.x & 63 == 15 => 35,
            (64, 232) if select && a.x & 63 == A_TEST && b.x & 63 == 16 => 36,
            (LOAD64, LOAD64) if a.r0 == b.base => 50,
            (LOAD64, LOAD64) => 51,
            (COPY, LOAD64) => 52,
            (LOAD64, SIGNED) => 53,
            (LOAD64, STORE64) if a.r0 == b.r1 => 54,
            (LOAD64, ADD) if a.r0 == b.r0 => 55,
            (COPY, COPY) => 56,
            (LOAD64, INDEXED_LEA) if a.r0 == b.base && b.index < RNONE => 57,
            (LOAD32, STORE32) if a.r0 == b.r1 => 58,
            // SHL r64,imm in place. Use the alternate byte-store row.
            (SIGNED, 31) if a.r0 == b.r0 => 102,
            (SIGNED, MULTIPLY)
                if a.r0 == b.r1 && b.w == 64 && i32::try_from(b.imm as i64).is_ok() =>
            {
                59
            }
            _ => {
                i += 1;
                continue;
            }
        };
        rows[i] = (rows[i] & 0xff00) | u16::from(id | VARIANT);
        i += 2;
    }
}

// The first access uses labels 410/411, the second uses 412/413.
// Keep the aligned path straight through to the write and dispatch.
// The same width selects both the ordered load and its unaligned arm.
macro_rules! read {
    (copy, $slow:literal, $done:literal) => {
        concat!("ldr {v}, [{regs}, {s}, lsl #3]\n", put!())
    };
    (quad, $slow:literal, $done:literal) => {
        concat!(
            "tst {addr}, #7\nb.ne ",
            $slow,
            "f\nldar {v}, [{addr}]\n",
            $done,
            ": ",
            put!()
        )
    };
    (word, $slow:literal, $done:literal) => {
        concat!(
            "tst {addr}, #3\nb.ne ",
            $slow,
            "f\nldar {v:w}, [{addr}]\n",
            $done,
            ": ",
            put!()
        )
    };
    (signed, $slow:literal, $done:literal) => {
        concat!(
            "tst {addr}, #3\nb.ne ",
            $slow,
            "f\nldar {v:w}, [{addr}]\n",
            $done,
            ": sxtw {v}, {v:w}\n",
            put!()
        )
    };
}

macro_rules! unaligned {
    (copy, $slow:literal, $done:literal) => {
        ""
    };
    (quad, $slow:literal, $done:literal) => {
        concat!($slow, ": ldr {v}, [{addr}]\ndmb ishld\nb ", $done, "b\n")
    };
    ($word:ident, $slow:literal, $done:literal) => {
        concat!($slow, ": ldr {v:w}, [{addr}]\ndmb ishld\nb ", $done, "b\n")
    };
}

macro_rules! first {
    (copy) => {
        pairs::read!(copy, 410, 411)
    };
    ($kind:ident) => {
        concat!(guard!(base), pairs::read!($kind, 410, 411))
    };
}

// The second selector and the following token (possibly the tail) are
// always present. They are immutable even when the second op is a store.
macro_rules! pair {
    ($label:literal, $prepare:expr_2021, $first:ident, $next:expr_2021 $(, $load:ident)? $(,)?) => {
        concat!(
            $label, ": ldr {memo:w}, [{stream}], #4\n",
            $prepare, "\n", pairs::first!($first), "\n", $next, "\n",
            $(pairs::next!(guard), pairs::read!($load, 412, 413), "\n",)?
            "lsr {tok:w}, {memo:w}, #16\nadd {op}, {op}, #64\n",
            "subs {left}, {left}, #2\nb.eq 117f\n",
            select!(ready),
            pairs::unaligned!($first, 410, 411),
            $(pairs::unaligned!($load, 412, 413),)?
        )
    };
}

macro_rules! next {
    (registers) => {
        "ubfx {d:w}, {memo:w}, #8, #4\nubfx {s:w}, {memo:w}, #12, #4\n"
    };
    (address) => {
        concat!(
            pairs::next!(registers),
            "ldr {tmp}, [{regs}, {s}, lsl #3]\nadd {addr}, {key}, {tmp}\n"
        )
    };
    (guard) => {
        "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 449f\n"
    };
    (store, $mask:literal, $value:literal) => {
        concat!(
            pairs::next!(address),
            pairs::next!(guard),
            "tst {addr}, #",
            $mask,
            "\nb.ne 6f\nstlr ",
            $value,
            ", [{addr}]\nb 8f\n",
            "6: dmb ish\nstr ",
            $value,
            ", [{addr}]\n8:\n"
        )
    };
}

// MOVSXD / SHL r64,imm. Both operations write the same register.
// Keep the sign-extended input and the count for flags. As in read!,
// take the unaligned acquire path out of line and read only one dword.
macro_rules! shifted {
    () => {
        concat!(
            "971: ",
            guard!(base),
            "ldr {pb}, [{op}, #48]\ntst {addr}, #3\nb.ne 978f\n",
            "ldar {pa:w}, [{addr}]\n979: sxtw {pa}, {pa:w}\n",
            "ldrh {tok:w}, [{stream}, #2]\nadd {stream}, {stream}, #4\n",
            "add {pending}, {op}, #32\nlsl {v}, {pa}, {pb}\n",
            put!(),
            "\n",
            "add {op}, {op}, #64\nsubs {left}, {left}, #2\nb.eq 117f\n",
            select!(ready),
            "978: ldr {pa:w}, [{addr}]\ndmb ishld\nb 979b\n"
        )
    };
}

// The two bytes at 32 + 27 are the CMOV destination and source in
// the next FastOp. Its token uses the source nibble for the condition.
// Read both registers before CSEL. Its W result zero-extends either
// arm. Leave the original operands in pa and pb even on an alias.
macro_rules! choose {
    ($id:literal, $args:expr_2021, $test:literal, $cc:literal) => {
        concat!(
            $id,
            ": ldrh {memo:w}, [{op}, #59]\n",
            $args,
            "\n",
            "mov {pending}, {op}\nand {d:w}, {memo:w}, #15\nlsr {s:w}, {memo:w}, #8\n",
            "ldr {v}, [{regs}, {d}, lsl #3]\nldr {tmp}, [{regs}, {s}, lsl #3]\n",
            $test,
            "\ncsel {v:w}, {tmp:w}, {v:w}, ",
            $cc,
            "\n",
            put!(),
            "\n",
            "ldrh {tok:w}, [{stream}, #2]\nadd {stream}, {stream}, #4\nadd {op}, {op}, #64\n",
            "subs {left}, {left}, #2\nb.eq 117f\n",
            select!(ready)
        )
    };
}
pub(super) use choose;

macro_rules! dispatch {
    () => {
        concat!(
            // Forward the pointer, or fetch an independent second base
            // while the first load is in flight.
            pairs::pair!(
                400,
                "ldr {key}, [{op}, #40]",
                quad,
                "ubfx {d:w}, {memo:w}, #8, #4\nadd {addr}, {key}, {v}",
                quad
            ),
            pairs::pair!(
                401,
                concat!(
                    "ldr {key}, [{op}, #40]\n",
                    "ubfx {target:w}, {memo:w}, #12, #4\nldr {target}, [{regs}, {target}, lsl #3]"
                ),
                quad,
                "ubfx {d:w}, {memo:w}, #8, #4\nadd {addr}, {key}, {target}",
                quad
            ),
            pairs::pair!(
                402,
                "ldr {key}, [{op}, #40]",
                copy,
                pairs::next!(address),
                quad
            ),
            pairs::pair!(
                403,
                "ldr {key}, [{op}, #40]",
                quad,
                pairs::next!(address),
                signed
            ),
            pairs::pair!(
                404,
                "ldr {key}, [{op}, #40]",
                quad,
                pairs::next!(store, 7, "{v}")
            ),
            pairs::pair!(
                405,
                "ldr {key}, [{op}, #48]",
                quad,
                concat!(
                    "mov {pa}, {v}\nmov {pb}, {key}\nadd {pending}, {op}, #32\n",
                    "add {v}, {pa}, {pb}\n",
                    put!()
                )
            ),
            pairs::pair!(
                406,
                "",
                copy,
                concat!(pairs::next!(registers), pairs::first!(copy))
            ),
            // Read the LEA index after publishing the base. They can alias.
            pairs::pair!(
                407,
                "ldr {key}, [{op}, #40]",
                quad,
                concat!(
                    "ldrh {tmp:w}, [{op}, #62]\nubfx {d:w}, {memo:w}, #8, #4\n",
                    "and {s:w}, {tmp:w}, #15\nldr {s}, [{regs}, {s}, lsl #3]\n",
                    "lsr {tmp:w}, {tmp:w}, #14\nlsl {s}, {s}, {tmp}\n",
                    "add {v}, {v}, {key}\nadd {v}, {v}, {s}\n",
                    put!()
                )
            ),
            pairs::pair!(
                408,
                "ldr {key}, [{op}, #40]",
                word,
                pairs::next!(store, 3, "{v:w}")
            ),
            // Both factors fit i32, so the full signed product fits i64
            // even for MIN * MIN. Publish the MOVSXD result first. IMUL
            // clears CF and OF and leaves any previous ZF override alone.
            pairs::pair!(
                409,
                "ldr {key:w}, [{op}, #48]",
                signed,
                concat!(
                    "ubfx {d:w}, {memo:w}, #8, #4\nsmull {v}, {v:w}, {key:w}\n",
                    "mov {tmp:w}, #2\n",
                    partial!(),
                    "\n",
                    "bfi {written}, {tmp}, #16, #2\nbfi {written}, {tmp}, #20, #2\n",
                    put!()
                )
            ),
            // LDARB zero-extends the left byte. Restrict the immediate
            // to a byte for EQ, preserving all its bits in pb. TST sets
            // V to zero, so GT means the masked result is positive.
            pairs::choose!(
                8961,
                concat!(guard!(base), "ldarb {pa:w}, [{addr}]\n", ri!()),
                "cmp {pa:w}, {pb:w}, uxtb",
                "eq"
            ),
            pairs::choose!(
                8962,
                concat!("ldr {pa}, [{regs}, {d}, lsl #3]\n", rr!()),
                "cmp {pa:w}, {pb:w}",
                "le"
            ),
            pairs::choose!(
                8963,
                concat!("ldr {pa}, [{regs}, {d}, lsl #3]\n", rr!()),
                "tst {pa:w}, {pb:w}",
                "gt"
            ),
            // Only the second access failed. Leave its IP as the resume point.
            "449: sub {left}, {left}, #1\nb 9f\n"
        )
    };
}
pub(super) use {dispatch, first, next, pair, read, shifted, unaligned};
