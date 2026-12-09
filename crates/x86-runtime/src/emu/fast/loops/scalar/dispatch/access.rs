//! Base-relative loads and stores in the scalar table.
//!
//! The aligned path fits in sixteen instructions. Check alignment and
//! range together, then handle the rest with the exact original bounds.
//! A miss here says nothing about whether the guest address is legal.

/// For a qword, require a multiple of eight below the largest power of
/// two that fits in the inclusive biased range. Rotating right one or
/// two bits relaxes alignment to four or two bytes. Each rotated-out
/// one moves to the top, so the admitted range can only get smaller.
/// The bias is 64 KiB, a multiple of all three alignments.
#[inline]
pub(super) fn mask(limit: u64) -> u64 {
    (u64::MAX << (limit + 1).ilog2()) | 7
}

// Emit each fast row and its matching slow path from the same list.
// Arguments give the direction, selector, mask rotation, alignment mask,
// instruction suffix and data register.
macro_rules! loads {
    ($emit:ident) => {
        concat!(
            self::access::$emit!(load, 99, 2, 1, "h", "{v:w}"),
            self::access::$emit!(load, 100, 1, 3, "", "{v:w}"),
            self::access::$emit!(load, 101, 0, 7, "", "{v}")
        )
    };
}

macro_rules! stores {
    ($emit:ident) => {
        concat!(
            self::access::$emit!(store, 103, 2, 1, "h", "{v:w}"),
            self::access::$emit!(store, 104, 1, 3, "", "{v:w}"),
            self::access::$emit!(store, 105, 0, 7, "", "{v}")
        )
    };
}

// A memory-immediate store has no GPR destination. A nonzero d
// selects the original scaled-index path. For a plain displacement,
// issue the FastOp displacement and immediate as one adjacent pair.
macro_rules! base_immediate {
    ($id:literal) => {
        concat!(
            "cbnz {d:w}, 30",
            $id,
            "f\n",
            "ldp {addr}, {v}, [{op}, #8]\n",
            "ldr {tmp}, [{regs}, {s}, lsl #3]\nadd {addr}, {addr}, {tmp}"
        )
    };
}

macro_rules! immediates {
    ($emit:ident) => {
        concat!(
            self::access::$emit!(imm, 71, 2, 1, "h", "{v:w}"),
            self::access::$emit!(imm, 72, 1, 3, "", "{v:w}"),
            self::access::$emit!(imm, 73, 0, 7, "", "{v}")
        )
    };
}

macro_rules! check {
    ($id:literal, $rotate:literal) => {
        concat!(
            "tst {tmp}, {fast}, ror #",
            $rotate,
            "\nb.ne 82",
            $id,
            "f\n83",
            $id,
            ": "
        )
    };
}

macro_rules! aligned {
    (load, $id:literal, $rotate:literal, $align:literal, $suffix:literal, $reg:literal) => {
        slot!(row!(
            base!(),
            "sub {tmp}, {addr}, #16, lsl #12",
            concat!(
                self::access::check!($id, $rotate),
                "ldar",
                $suffix,
                " ",
                $reg,
                ", [{addr}]"
            ),
            concat!("84", $id, ": ", put!())
        ))
    };
    (store, $id:literal, $rotate:literal, $align:literal, $suffix:literal, $reg:literal) => {
        slot!(row!(
            base!(),
            "sub {tmp}, {addr}, #16, lsl #12",
            "ldr {v}, [{regs}, {d}, lsl #3]",
            concat!(
                self::access::check!($id, $rotate),
                "stlr",
                $suffix,
                " ",
                $reg,
                ", [{addr}]"
            ),
            concat!("84", $id, ":")
        ))
    };
    (imm, $id:literal, $rotate:literal, $align:literal, $suffix:literal, $reg:literal) => {
        slot!(row!(
            self::access::base_immediate!($id),
            "sub {tmp}, {addr}, #16, lsl #12",
            concat!(
                self::access::check!($id, $rotate),
                "stlr",
                $suffix,
                " ",
                $reg,
                ", [{addr}]"
            ),
            concat!("84", $id, ":")
        ))
    };
}

macro_rules! unaligned {
    (imm, $suffix:literal, $reg:literal) => {
        self::access::unaligned!(store, $suffix, $reg)
    };
    (load, $suffix:literal, $reg:literal) => {
        concat!("ldr", $suffix, " ", $reg, ", [{addr}]\ndmb ishld\n")
    };
    (store, $suffix:literal, $reg:literal) => {
        concat!("dmb ish\nstr", $suffix, " ", $reg, ", [{addr}]\n")
    };
}

// Rejoin at the ordered access for high, aligned addresses. Only the
// unaligned case uses a width-matched transfer and a separate barrier.
macro_rules! slow {
    ($kind:ident, $id:literal, $rotate:literal, $align:literal, $suffix:literal, $reg:literal) => {
        concat!(
            "82",
            $id,
            ": cmp {tmp}, {limit}\nb.hi 9f\n",
            "tst {addr}, #",
            $align,
            "\nb.eq 83",
            $id,
            "b\n",
            self::access::unaligned!($kind, $suffix, $reg),
            "b 84",
            $id,
            "b\n"
        )
    };
}
pub(super) use {aligned, base_immediate, check, immediates, loads, slow, stores, unaligned};

#[test]
fn fast_mask_never_admits_a_misaligned_or_out_of_range_address() {
    // The complement is the greatest biased offset that can pass TST.
    // Exercise both sides of every power of two, including small test limits.
    for bit in 0..=47 {
        let boundary = 1_u64 << bit;
        for limit in [boundary - 1, boundary, boundary + 1] {
            for (rotate, alignment) in [(0, 8), (1, 4), (2, 2)] {
                let bits = mask(limit).rotate_right(rotate);
                let largest = !bits;
                assert!(largest <= limit);
                assert_eq!(bits & (alignment - 1), alignment - 1);
            }
        }
    }
}
