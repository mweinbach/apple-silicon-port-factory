//! The low byte of each prepared token is an index into this table.
//! Keep each group in selector order. jumps! emits one entry per label.
//! The upper half has independent entries for alternate encodings, even
//! when a rare operation shares the longer body of its lower counterpart.

// A missing or repeated slot must fail the build at the next group.
// The final check also fixes the span used by select!'s bit insertion.
macro_rules! at {
    ($id:literal) => {
        concat!(
            ".if (. - 3b) != (",
            $id,
            " * 64)\n",
            ".error \"misplaced scalar selector ",
            $id,
            "\"\n.endif\n"
        )
    };
}

macro_rules! emit {
    () => {
        concat!(
            // 0..15. Arithmetic and copies with a register operand.
            self::slots::at!(0),
            alu!("w", rr!(), full),
            unary!("w", full),
            alu!("x", rr!(), full),
            unary!("x", full),
            // 16..27. Immediate operands.
            self::slots::at!(16),
            alu!("w", ri!(), full),
            slot!(row!("ldr {v:w}, [{op}, #16]", put!())),
            alu!("x", ri!(), full),
            slot!(row!("ldr {v}, [{op}, #16]", put!())),
            // 28..39. Immediate and CL shifts, extensions and NOP.
            self::slots::at!(28),
            binary!("w", "lsl", ri!(), full),
            binary!("w", "lsr", ri!(), full),
            binary!("w", "asr", ri!(), full),
            binary!("x", "lsl", ri!(), full),
            binary!("x", "lsr", ri!(), full),
            binary!("x", "asr", ri!(), full),
            jumps!(3034, 3035, 3036),
            extend!("uxtb", "w"),
            extend!("uxth", "w"),
            slot!(row!()),
            // 40..59. Indexed LEA, MOV and memory arithmetic.
            self::slots::at!(40),
            jumps!(3040, 3041, 3042, 3043, 3044, 3045, 3046, 3047, 3048, 3049),
            jumps!(3050, 3051, 3052, 3053, 3054, 3055, 3056, 3057, 3058, 3059),
            // 60..73. Sign extensions, comparisons and immediate stores.
            self::slots::at!(60),
            extend!("sxtb", "w"),
            extend!("sxth", "w"),
            extend!("sxtb", "x"),
            extend!("sxth", "x"),
            slot!(compare!(rr!())),
            slot!(compare!(ri!())),
            jumps!(3066, 3067, 3068, 3069),
            slot!(row!(
                self::access::base_immediate!(70),
                guard!(range),
                "stlrb {v:w}, [{addr}]"
            )),
            self::access::immediates!(aligned),
            // 74..89. Memory-immediate arithmetic and memory comparisons.
            self::slots::at!(74),
            jumps!(600, 601, 602, 603, 604, 605, 606, 607),
            jumps!(608, 609, 610, 611, 612, 613, 614, 615),
            // 90..95. Sign extensions from memory and from r32.
            self::slots::at!(90),
            jumps!(3090, 3091, 3092, 3093),
            extend!("sxtw", "x"),
            jumps!(3095),
            // 96..109. Base + displacement without index or scale.
            self::slots::at!(96),
            slot!(row!(base!(), "mov {v:w}, {addr:w}", put!())),
            slot!(row!(base!(), "str {addr}, [{regs}, {d}, lsl #3]")),
            slot!(row!(guard!(base), "ldarb {v:w}, [{addr}]", put!())),
            self::access::loads!(aligned),
            slot!(row!(
                guard!(base),
                "ldr {v}, [{regs}, {d}, lsl #3]",
                "stlrb {v:w}, [{addr}]"
            )),
            self::access::stores!(aligned),
            jumps!(3106, 3107, 3108, 3109),
            // 110..127. Self tests, register comparisons and memory ADD.
            self::slots::at!(110),
            branch_table!(branch_row),
            jumps!(616, 617, 618, 619),
            // 128..149. Narrow arithmetic, flag consumers, single transfers,
            // absolute comparison, multiply and byte CMP/SUB.
            self::slots::at!(128),
            alu!("w", rr!(), narrow),
            unary!("w", narrow),
            jumps!(830, 831, 450, 451, 832),
            // Narrow comparisons shift both operands to bit 63. These
            // rows and the TEST rows below leave pa and pb unchanged.
            slot!("lsl {tmp}, {pa}, #56\ncmp {tmp}, {pb}, lsl #56\nb 8910f"),
            jumps!(70, 71),
            alu!("w", ri!(), narrow),
            slot!("ldr {v:w}, [{op}, #16]", "b 40f"),
            // 150..161. Range checks, stack, byte merges and comparisons.
            self::slots::at!(150),
            jumps!(470, 472, 370, 375, 371, 60, 632, 633, 31, 731, 732),
            slot!("lsl {tmp}, {pa}, #48\ncmp {tmp}, {pb}, lsl #48\nb 8910f"),
            // 162..169. Compare and move, high byte, bit scans and lookups.
            self::slots::at!(162),
            jumps!(8961, 8962, 8963),
            extend!("uxtb", "w", "lsr {v}, {v}, #8"),
            jumps!(50, 30, 90),
            slot!(row!(
                "ldr {addr}, [{op}, #8]",
                "cbnz {s:w}, 83f",
                "str {addr}, [{regs}, {d}, lsl #3]"
            )),
            // 170..187. Narrow loads, byte comparisons, stores and pairs.
            self::slots::at!(170),
            jumps!(390, 701, 624, 623, 3174, 704, 748, 749),
            jumps!(400, 401, 402, 403, 404, 405, 406, 407, 408, 409),
            // 188..201. Signed high bytes, carry, division and lookups.
            self::slots::at!(188),
            extend!("sxtb", "w", "lsr {v}, {v}, #8"),
            jumps!(80),
            extend!("sxtb", "x", "lsr {v}, {v}, #8"),
            jumps!(86),
            jumps!(380, 381, 142, 139, 145, 769, 140, 505, 506, 674),
            // 202..217. Byte-load branches and short predicates.
            self::slots::at!(202),
            predicates::sign_rows!(),
            predicates::low!(predicate_row),
            // 218..237. Bit operations, absolute loads, POP, vectors,
            // signed joins, field extraction and local conditions.
            self::slots::at!(218),
            jumps!(120, 135, 122, 136, 61, 494, 3224, 3225),
            self::slots::at!(226),
            slot!("cmp {pa:w}, {pb:w}\nb 8910f"),
            slot!("cmp {pa}, {pb}\nb 8910f"),
            // Compare TEST's masked result against zero so the shared
            // subtract truth table sees C=1 and V=0 at every width.
            slot!("and {tmp}, {pa}, {pb}\nlsl {tmp}, {tmp}, #56\ncmp {tmp}, #0\nb 8910f"),
            slot!("and {tmp}, {pa}, {pb}\nlsl {tmp}, {tmp}, #48\ncmp {tmp}, #0\nb 8910f"),
            jumps!(971, 974),
            slot!("and {tmp:w}, {pa:w}, {pb:w}\ncmp {tmp:w}, #0\nb 8910f"),
            slot!("and {tmp}, {pa}, {pb}\ncmp {tmp}, #0\nb 8910f"),
            jumps!(174, 7107, 490, 7109),
            // 238..255. Memory, immediate and wide zero comparisons.
            self::slots::at!(238),
            branch_table!(immediate_row),
            predicates::high!(predicate_row),
            self::slots::at!(256)
        )
    };
}

pub(super) use {at, emit};
