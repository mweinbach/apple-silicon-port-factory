//! Fixed handlers for the patterns admitted by scalar::lookups.

// The unsigned strict bound proves both byte addresses against the same
// eight-byte guard as an ordinary MOVZX. A decline leaves both loads for
// FastOp. On success read in guest order with separate acquire operations.
// The second ADD replaces the intermediate shifts and pointer increment.
macro_rules! read_pair {
    () => {
        concat!(
            "140: ldr {addr}, [{regs}, {d}, lsl #3]\n",
            "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hs 9f\n",
            "ldarb {pa:w}, [{addr}]\nldr {s}, [{regs}, {s}, lsl #3]\n",
            "ldrb {target:w}, [{op}, #155]\nand {target:w}, {target:w}, #15\n",
            "ldr {pb}, [{regs}, {target}, lsl #3]\nmov {s:w}, {s:w}\n",
            "lsl {pa:w}, {pa:w}, {s:w}\nstr {s}, [{regs}, #8]\n",
            "ldrb {tmp:w}, [{op}, #27]\nand {tmp:w}, {tmp:w}, #15\n",
            "add {v:w}, {pa:w}, {pb:w}\nstr {v}, [{regs}, {tmp}, lsl #3]\n",
            "add {addr}, {addr}, #1\n",
            "ldarb {pa:w}, [{addr}]\nadd {s:w}, {s:w}, #8\n",
            "str {s}, [{regs}, #8]\nadd {addr}, {addr}, #1\n",
            "str {addr}, [{regs}, {d}, lsl #3]\nlsl {pa:w}, {pa:w}, {s:w}\n",
            "mov {pb}, {v}\nadd {v:w}, {pa:w}, {pb:w}\n",
            "str {v}, [{regs}, {target}, lsl #3]\nadd {pending}, {op}, #256\n",
            "add {stream}, {stream}, #16\nadd {op}, {op}, #288\n",
            "subs {left}, {left}, #9\nb.eq 9f\n",
            select!(),
            "\n",
        )
    };
}

// Compute the masked table index before touching the architectural state.
// Both byte addresses must fit. Read the length at +1 before the tag at +0,
// zero-extend the shifted word even for count zero, then defer TEST CL,CL.
macro_rules! read_tag {
    () => {
        concat!(
            "142: ldr {v}, [{regs}, {d}, lsl #3]\nldr {s}, [{regs}, {s}, lsl #3]\n",
            "ldrb {tmp:w}, [{op}, #93]\nand {tmp:w}, {tmp:w}, #15\n",
            "ldr {target}, [{regs}, {tmp}, lsl #3]\n",
            "and {v:w}, {v:w}, {s:w}\nadd {target}, {target}, {v}, lsl #2\n",
            "sub {tmp}, {target}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hs 9f\n",
            "ldrb {s:w}, [{op}, #27]\nand {s:w}, {s:w}, #15\n",
            "str {v}, [{regs}, {s}, lsl #3]\nadd {addr}, {target}, #1\n",
            "ldr {pa}, [{regs}, {d}, lsl #3]\n",
            "ldarb {pb:w}, [{addr}]\nstr {pb}, [{regs}, #8]\nldrb {s:w}, [{op}, #155]\nand {s:w}, {s:w}, #15\n",
            "str {target}, [{regs}, {s}, lsl #3]\nlsr {v:w}, {pa:w}, {pb:w}\n", put!(), "\n",
            "ldrb {d:w}, [{op}, #187]\nand {d:w}, {d:w}, #15\n",
            "ldr {pa}, [{regs}, {d}, lsl #3]\nsub {v:w}, {pa:w}, {pb:w}\n", put!(), "\n",
            "ldarb {pa:w}, [{target}]\nmov {pb}, {pa}\nstr {pa}, [{regs}, #8]\n",
            "add {pending}, {op}, #224\nadd {stream}, {stream}, #14\nadd {op}, {op}, #256\n",
            "subs {left}, {left}, #8\nb.eq 9f\n", select!(), "\n",
        )
    };
}

// The two memory guards retire distinct prefixes. The first observes
// the byte count. The second also observes the decremented cursor and
// its release store. Never repeat a read when the frame aliases the data.
macro_rules! refill {
    () => {
        concat!(
            // A copy between SHR and the cursor load is independent
            // of the byte count. Advance once and share every guard.
            "145: ldrb {tmp:w}, [{op}, #92]\nand {tmp:w}, {tmp:w}, #15\n",
            "ldrb {v:w}, [{op}, #91]\nand {v:w}, {v:w}, #15\n",
            "ldr {tmp}, [{regs}, {tmp}, lsl #3]\nstr {tmp}, [{regs}, {v}, lsl #3]\n",
            "add {stream}, {stream}, #2\nadd {op}, {op}, #32\nsub {left}, {left}, #1\n",
            "90: ldr {addr}, [{regs}, {s}, lsl #3]\nldr {tmp}, [{op}, #72]\n",
            "add {addr}, {addr}, {tmp}\nldr {v:w}, [{regs}, #8]\n",
            "lsr {pb:w}, {v:w}, #3\nstr {pb}, [{regs}, {d}, lsl #3]\n",
            "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 94f\n",
            "tst {addr}, #7\nb.ne 91f\nldar {pa}, [{addr}]\n",
            "sub {v}, {pa}, {pb}\nstlr {v}, [{addr}]\nb 92f\n",
            "91: ldr {pa}, [{addr}]\ndmb ishld\nsub {v}, {pa}, {pb}\n",
            "dmb ish\nstr {v}, [{addr}]\n",
            "92: ldrb {d:w}, [{op}, #91]\nand {d:w}, {d:w}, #15\n",
            put!(),
            "\n",
            "sub {tmp}, {v}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 93f\n",
            "tst {v}, #7\nb.ne 95f\nldar {v}, [{v}]\nb 96f\n",
            "95: ldr {v}, [{v}]\ndmb ishld\n",
            "96: orr {v}, {v}, #1\nldr {pa}, [{regs}, #8]\n",
            "and {tmp:w}, {pa:w}, #7\nstrb {tmp:w}, [{regs}, #8]\nbic {written}, {written}, #2\n",
            "ldrb {d:w}, [{op}, #187]\nand {d:w}, {d:w}, #15\n",
            "mov {pb}, #7\nadd {pending}, {op}, #224\ncbz {tmp:w}, 97f\n",
            "mov {pa}, {v}\nmov {pb}, {tmp}\nadd {pending}, {op}, #256\nlsl {v}, {v}, {tmp}\n",
            "97: ",
            put!(),
            "\n",
            "add {stream}, {stream}, #16\nadd {op}, {op}, #288\n",
            "subs {left}, {left}, #9\nb.eq 9f\n",
            select!(),
            "93: add {pending}, {op}, #96\nsub {left}, {left}, #5\nb 9f\n",
            "94: mov {pa}, {v}\nmov {pb}, #3\nadd {pending}, {op}, #32\n",
            "and {tmp:w}, {tok:w}, #127\ncmp {tmp:w}, #68\ncsel {pending}, {op}, {pending}, eq\n",
            "sub {left}, {left}, #2\nb 9f\n"
        )
    };
}

// The prefix already proved all the register dependencies. The table
// entries are unaligned. Do not combine the halfword and byte into a
// wider speculative read, or commit either until both ranges fit.
macro_rules! field_lookup {
    () => {
        concat!(
            "174:",
            address!(),
            "sub {tmp}, {addr}, #16, lsl #12\nsub {s}, {limit}, #3\ncmp {tmp}, {s}\nb.hi 9f\n",
            ordered_load!(checked, 1, "h", "{pb:w}"),
            "add {addr}, {addr}, #3\nldarb {tmp:w}, [{addr}]\n",
            // Publish both zero-extended loads and the updated 32-bit
            // position. Only the low six bits of its negation feed LSR.
            "ldrb {target:w}, [{op}, #59]\nldrb {s:w}, [{op}, #91]\n",
            "and {target:w}, {target:w}, #15\nand {s:w}, {s:w}, #15\n",
            "str {pb}, [{regs}, {d}, lsl #3]\nstr {tmp}, [{regs}, {target}, lsl #3]\n",
            "ldr {v}, [{regs}, {s}, lsl #3]\nadd {v:w}, {v:w}, {tmp:w}\n",
            "str {v}, [{regs}, {s}, lsl #3]\nneg {v}, {v}\n",
            "ldrb {d:w}, [{op}, #187]\nldrb {s:w}, [{op}, #188]\n",
            "and {d:w}, {d:w}, #15\nand {s:w}, {s:w}, #15\n",
            "ldr {addr}, [{regs}, {s}, lsl #3]\nlsr {addr}, {addr}, {v}\n",
            "str {addr}, [{regs}, {d}, lsl #3]\nstr {tmp}, [{regs}, #8]\n",
            // Like x86 SHL, LSL masks the count. A width divisible
            // by 64 yields a zero mask. The final ADD owns all flags.
            "mov {pa}, #1\nlsl {pa}, {pa}, {tmp}\nsub {pa}, {pa}, #1\n",
            "and {pa}, {pa}, {addr}\nldrb {d:w}, [{op}, #251]\nand {d:w}, {d:w}, #15\n",
            "add {v}, {pa}, {pb}\n",
            put!(),
            "\n",
            "add {pending}, {op}, #384\nadd {op}, {op}, #416\nadd {stream}, {stream}, #24\n",
            "subs {left}, {left}, #13\nb.eq 9f\n",
            select!()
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

pub(super) use {extract, field_lookup, lookup_shift, read_pair, read_tag, refill, table_emit};
