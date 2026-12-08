//! Short conditional tails in the scalar table.
//!
//! Keep one native branch site per comparison and direction. The original
//! operands remain live for RFLAGS, a later CMOV or a declined transfer.
//! Only the first token of a fused suffix changes.

use super::*;

// These four variants share the four widths of memory-immediate ADD/OR.
// The two base-forwarding variants occur only in a validated direct link.
pub(super) const SIGNED_BYTE: u8 = 74 | VARIANT;
const UNSIGNED_BYTE: u8 = SIGNED_BYTE + 1;
const _: () = assert!(SIGNED_BYTE == 202 && UNSIGNED_BYTE + 2 == 205);

// Two full-width MOVZX writes followed by a subtraction or a low-byte
// XOR. The first read must not redefine the index reused by the second.
// The two base registers are fetched separately, after any prior write.
fn byte_pair(ops: &[FastOp], rows: &[u16], cc: u8) -> Option<u8> {
    let [.., first, second, last] = ops else {
        return None;
    };
    if first.r0 == second.r0 {
        return None;
    }
    let n = rows.len();
    match (rows[n - 3] as u8, rows[n - 2] as u8, rows[n - 1] as u8, cc) {
        (42, 42, 1, 6)
            if first.r0 == last.r0
                && second.r0 == last.r1
                && first.index == second.index
                && first.index < RNONE
                && first.x == second.x
                && first.r0 != second.index =>
        {
            Some(43 | VARIANT)
        }
        (98, 98, 132, 10) if last.w == 8 && first.r0 == last.r1 && second.r0 == last.r0 => {
            Some(47 | VARIANT)
        }
        _ => None,
    }
}

// Run on a complete Jcc prefix after the ordinary CMP and self-TEST
// selectors have been assigned. An unsigned load permits a sign test
// only on the low byte. A wider TEST observes the zero extension.
pub(in super::super) fn fuse(ops: &[FastOp], rows: &mut [u16], cc: u8) {
    let n = rows.len();
    let last = &ops[n - 1];
    let code = rows[n - 1] as u8;
    if let Some(id) = byte_pair(ops, rows, cc) {
        rows[n - 3] = (rows[n - 3] & 0xff00) | u16::from(id);
        return;
    }
    if code == 112 && n >= 2 {
        let load = &ops[n - 2];
        if load.r0 == last.r0 && load.index == RNONE {
            let id = match rows[n - 2] as u8 {
                92 => SIGNED_BYTE,
                98 if last.w == 8 => UNSIGNED_BYTE,
                _ => return,
            };
            rows[n - 2] = (rows[n - 2] & 0xff00) | u16::from(id);
        }
        return;
    }
    // MOV r64, [base + a] / CMP r64, [base + b] / JGE. Both are
    // base-only loads. Reusing the address register needs a non-aliasing
    // destination. A failed second guard will still retire the MOV.
    if code == 69 && cc == 14 && last.x & 63 == A_CMP && last.index == RNONE && n >= 2 {
        let load = &ops[n - 2];
        if rows[n - 2] as u8 == 101
            && load.base == last.base
            && load.r0 == last.r0
            && load.r0 != load.base
        {
            rows[n - 2] = (rows[n - 2] & 0xff00) | u16::from(31 | VARIANT);
            return;
        }
    }
    // The memory-first forms retain the ordinary alignment policy.
    // Only a comparison with zero can test the loaded sign bit directly.
    let id = match (code, last.x & 63, cc) {
        (68, A_CMP, 4) => 32,
        (88, A_CMP, 6) if last.index == RNONE => 48,
        (88, A_CMP, 4) if last.index == RNONE => 49,
        (89, A_CMP, 5) if last.index == RNONE => 69,
        (89, A_CMP, 13) if last.index == RNONE => 107,
        (68, A_CMP, 6) if last.index == RNONE => 109,
        (67, A_CMP, 4) if last.index == RNONE => 110,
        (83, A_CMP, 3) if last.index == RNONE => 111,
        (84, A_CMP, 10) if last.imm == 0 => 112,
        (69, A_CMP, 4) if last.index == RNONE => 113,
        (107, A_CMP, 5 | 6) => 78 + (cc - 5),
        (107, A_CMP, 9 | 10) if last.imm == 0 => 80 + (cc - 9),
        (65, A_TEST, 5 | 6) if last.kind == K_CMPJ_RI && last.w == 8 => 82 + (cc - 5),
        (82 | 107, A_TEST, 5 | 6) => 84 + (cc - 5),
        (64, A_TEST, 15 | 16) if last.kind == K_CMPJ_RR && last.r0 == last.r1 => {
            let width = (64 - last.w) / 8;
            rows[n - 1] = u16::from_le_bytes([(86 + (cc - 15)) | VARIANT, last.r0 | (width << 4)]);
            return;
        }
        (83, A_CMP, 5) if last.imm == 0 && last.index == RNONE => 88,
        (83, A_CMP, 9) if last.imm == 0 && last.index == RNONE => 89,
        (108, A_CMP, 5 | 6) if last.imm == 0 => 124 + (cc - 5),
        (109, A_CMP, 5 | 6) if last.imm == 0 => 126 + (cc - 5),
        _ => return,
    };
    rows[n - 1] = (rows[n - 1] & 0xff00) | u16::from(id | VARIANT);
}

// Publish the first destination before forming the second address. On a
// guard exit, left counts the second MOVZX and the final ALU operation.
// Incoming flag operands remain intact until both checks have passed.
macro_rules! second_byte {
    () => {
        concat!(
            "ldrh {tok:w}, [{stream}]\nadd {op}, {op}, #32\nsub {left}, {left}, #1\n",
            "ubfx {s:w}, {tok:w}, #12, #4\nubfx {d:w}, {tok:w}, #8, #4\n"
        )
    };
}

macro_rules! byte_pairs {
    () => {
        concat!(
            // SUB r32,r32 / JNE. Keep the first byte, its destination
            // number and the scaled index live across the second guard.
            "701: ",
            address!(),
            "mov {key}, {s}\n",
            guard!(range),
            "ldarb {target:w}, [{addr}]\nstr {target}, [{regs}, {d}, lsl #3]\n",
            "mov {memo}, {d}\n",
            predicates::second_byte!(),
            base!(),
            "add {addr}, {addr}, {key}\n",
            guard!(range),
            "ldarb {pb:w}, [{addr}]\nstr {pb}, [{regs}, {d}, lsl #3]\n",
            "mov {pa}, {target}\nsub {v:w}, {pa:w}, {pb:w}\nstr {v}, [{regs}, {memo}, lsl #3]\n",
            "add {pending}, {op}, #32\nadd {op}, {op}, #64\nadd {stream}, {stream}, #6\n",
            "mov {left}, xzr\ncbnz {v:w}, 703f\nb 702f\n",
            branch_exits!(703, 702),
            // XOR low bytes / JNS. The second MOVZX cleared all upper
            // bits, so a full store is safe. Retire its width override.
            "704: ",
            guard!(base),
            "ldarb {target:w}, [{addr}]\nstr {target}, [{regs}, {d}, lsl #3]\n",
            predicates::second_byte!(),
            guard!(base),
            "ldarb {pa:w}, [{addr}]\nmov {pb}, {target}\neor {v:w}, {pa:w}, {pb:w}\n",
            put!(),
            "\nmov {s}, #1\nlsl {s}, {s}, {d}\nbic {written}, {written}, {s}\n",
            "add {pending}, {op}, #32\nadd {op}, {op}, #64\nadd {stream}, {stream}, #6\n",
            "mov {left}, xzr\ntbz {v:w}, #7, 706f\nb 705f\n",
            branch_exits!(706, 705),
        )
    };
}
pub(super) use {byte_pairs, second_byte};

// Use the alternate selector in a fixed 128-byte slot. Its less frequent
// memory ALU operation remains a complete ordinary row out of line.
macro_rules! hot {
    ($cold:literal, $body:expr_2021) => {
        concat!(
            ".p2align 7\n2: tbz {tok:w}, #7, ",
            $cold,
            "f\n",
            $body,
            ".if (. - 2b) > 128\n.error \"scalar predicate row exceeds 128 bytes\"\n.endif\n"
        )
    };
}

// Both entries recheck the address and issue their own byte load. Keep
// target intact across the direct hit in case the next test shares a base.
macro_rules! sign {
    ($source:literal, $extend:literal, $no:literal, $yes:literal) => {
        concat!(
            $source,
            "\nldr {addr}, [{op}, #8]\nadd {addr}, {addr}, {target}\n",
            guard!(range),
            "ldarb {pa:w}, [{addr}]\n",
            $extend,
            "\nstr {pa}, [{regs}, {d}, lsl #3]\n",
            "mov {pb}, {pa}\nadd {pending}, {op}, #32\n",
            "add {op}, {op}, #64\nadd {stream}, {stream}, #4\nmov {left}, xzr\n",
            "tbnz {pa:w}, #7, ",
            $yes,
            "f\nb ",
            $no,
            "f\n"
        )
    };
}

macro_rules! sign_rows {
    () => {
        concat!(
            predicates::hot!(
                600,
                predicates::sign!(
                    "ldr {target}, [{regs}, {s}, lsl #3]",
                    "sxtb {pa}, {pa:w}",
                    515,
                    516
                )
            ),
            predicates::hot!(
                601,
                predicates::sign!("ldr {target}, [{regs}, {s}, lsl #3]", "", 517, 518)
            ),
            predicates::hot!(602, predicates::sign!("", "sxtb {pa}, {pa:w}", 515, 516)),
            predicates::hot!(603, predicates::sign!("", "", 517, 518)),
        )
    };
}

// List each instruction row and its pair of rule-specific exits together.
// Keep the order in sync with fuse(). 78..89 precede the extension rows,
// while 124..127 share the final four slots of the table.
macro_rules! low {
    ($emit:ident) => {
        concat!(
            $emit!(byte, "cmp {pa:w}, {pb:w}, uxtb\nb.eq", 541, 540, 604),
            $emit!(byte, "cmp {pa:w}, {pb:w}, uxtb\nb.ne", 543, 542, 605),
            $emit!(byte, "tbnz {pa:w}, #7,", 545, 544, 606),
            $emit!(byte, "tbz {pa:w}, #7,", 547, 546, 607),
            $emit!(
                reg,
                "and {tmp:w}, {pa:w}, {pb:w}\ntst {tmp:w}, #255\nb.eq",
                549,
                548,
                608
            ),
            $emit!(
                reg,
                "and {tmp:w}, {pa:w}, {pb:w}\ntst {tmp:w}, #255\nb.ne",
                551,
                550,
                609
            ),
            $emit!(indexed, "tst {pa:w}, {pb:w}\nb.eq", 553, 552, 610),
            $emit!(indexed, "tst {pa:w}, {pb:w}\nb.ne", 555, 554, 611),
            $emit!(signed, "b.le", 561, 560, 612),
            $emit!(signed, "b.gt", 563, 562, 613),
            $emit!(word, "cbz {pa:w},", 565, 564, 614),
            $emit!(word, "tbnz {pa:w}, #15,", 567, 566, 615),
        )
    };
}

macro_rules! high {
    ($emit:ident) => {
        concat!(
            $emit!(dword, "cbz {pa:w},", 569, 568, 616),
            $emit!(dword, "cbnz {pa:w},", 571, 570, 617),
            $emit!(qword, "cbz {pa},", 573, 572, 618),
            $emit!(qword, "cbnz {pa},", 575, 574, 619),
        )
    };
}

// Use the high selector bit of rows whose ordinary operation has no
// variant. The final column names the row, also used in label 7<row>.
// Every comparison has its own taken and fall-through dispatch sites.
macro_rules! memory {
    ($emit:ident) => {
        concat!(
            $emit!(pair64, "cmp {pa}, {pb}\nb.ge", 801, 800, 31),
            $emit!(indexed32, "cmp {pa:w}, {pb:w}\nb.hs", 803, 802, 32),
            $emit!(mem32, "cmp {pa:w}, {pb:w}\nb.ne", 805, 804, 48),
            $emit!(mem32, "cmp {pa:w}, {pb:w}\nb.hs", 807, 806, 49),
            $emit!(mem64, "cmp {pa}, {pb}\nb.eq", 809, 808, 69),
            $emit!(mem64, "cmp {pa}, {pb}\nb.lt", 811, 810, 107),
            $emit!(reg32, "cmp {pa:w}, {pb:w}\nb.ne", 813, 812, 109),
            $emit!(reg16, "cmp {pb:w}, {pa:w}, uxth\nb.ls", 815, 814, 110),
            $emit!(imm16, "cmp {pa:w}, {pb:w}, uxth\nb.lo", 817, 816, 111),
            $emit!(sign32, "tst {pa:w}, #0x80000000\nb.eq", 819, 818, 112),
            $emit!(reg64, "cmp {pa}, {pb}\nb.hs", 821, 820, 113),
        )
    };
}

macro_rules! operands {
    (pair64) => {
        concat!(
            "ldr {target}, [{regs}, {s}, lsl #3]\nldr {addr}, [{op}, #8]\n",
            "ldr {memo}, [{op}, #40]\nadd {addr}, {addr}, {target}\n",
            guard!(range),
            ordered_load!(checked, 7, "", "{v}"),
            put!(),
            "\nadd {addr}, {target}, {memo}\nadd {op}, {op}, #32\nsub {left}, {left}, #1\n",
            guard!(range),
            ordered_load!(checked, 7, "", "{pb}"),
            "mov {pa}, {v}\nadd {stream}, {stream}, #2"
        )
    };
    (indexed32) => { concat!(ordered_load!(3, "", "{pb:w}"), "ldr {pa}, [{regs}, {d}, lsl #3]") };
    (mem32) => { concat!(guard!(base), "tst {addr}, #3\nb.ne 9f\nldar {pa:w}, [{addr}]\n", memory_rhs!()) };
    (mem64) => { concat!(guard!(base), "tst {addr}, #7\nb.ne 9f\nldar {pa}, [{addr}]\n", memory_rhs!()) };
    (reg16) => { concat!(guard!(base), ordered_load!(checked, 1, "h", "{pb:w}"), "ldr {pa}, [{regs}, {d}, lsl #3]") };
    (reg32) => { concat!(guard!(base), ordered_load!(checked, 3, "", "{pb:w}"), "ldr {pa}, [{regs}, {d}, lsl #3]") };
    (reg64) => { concat!(guard!(base), ordered_load!(checked, 7, "", "{pb}"), "ldr {pa}, [{regs}, {d}, lsl #3]") };
    (imm16) => { concat!(guard!(base), "tst {addr}, #1\nb.ne 9f\nldarh {pa:w}, [{addr}]\n", ri!()) };
    (sign32) => { concat!(guard!(3), "ldar {pa:w}, [{addr}]\nmov {pb}, xzr") };
    (reg) => { concat!("ldr {pa}, [{regs}, {d}, lsl #3]\n", ri!()) };
    (signed) => { "ldr {pa}, [{regs}, {d}, lsl #3]\nmov {pb}, {pa}\nlsl {s}, {s}, #3\nlsl {tmp}, {pa}, {s}\ncmp {tmp}, #0" };
    (byte) => { concat!(guard!(base), "ldarb {pa:w}, [{addr}]\n", ri!()) };
    (indexed) => { concat!(guard!(), "ldarb {pa:w}, [{addr}]\n", ri!()) };
    (word) => { concat!(guard!(base), "tst {addr}, #1\nb.ne 9f\nldarh {pa:w}, [{addr}]\nmov {pb}, xzr") };
    (dword) => { concat!(guard!(base), "tst {addr}, #3\nb.ne 9f\nldar {pa:w}, [{addr}]\nmov {pb}, xzr") };
    (qword) => { concat!(guard!(base), "tst {addr}, #7\nb.ne 9f\nldar {pa}, [{addr}]\nmov {pb}, xzr") };
}

macro_rules! decision {
    ($kind:ident, $test:literal, $yes:literal, $no:literal) => {
        concat!(
            predicates::operands!($kind),
            "\nmov {pending}, {op}\n",
            "add {op}, {op}, #32\nadd {stream}, {stream}, #2\nmov {left}, xzr\n",
            $test,
            " ",
            $yes,
            "f\nb ",
            $no,
            "f\n"
        )
    };
}

macro_rules! predicate_row {
    ($kind:ident, $test:literal, $yes:literal, $no:literal, $cold:literal) => {
        predicates::hot!($cold, predicates::decision!($kind, $test, $yes, $no))
    };
}

macro_rules! memory_row {
    ($kind:ident, $test:literal, $yes:literal, $no:literal, $row:literal) => {
        concat!(
            "7",
            $row,
            ": ",
            predicates::decision!($kind, $test, $yes, $no)
        )
    };
}

pub(super) use {
    decision, high, hot, low, memory, memory_row, operands, predicate_row, sign, sign_rows,
};
