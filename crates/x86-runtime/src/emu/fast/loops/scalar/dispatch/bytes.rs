//! Forward byte-load operands and intermediate values within a block.
//! Keep each original access and its precise restart position.

use super::*;

const JOIN_BYTES: u8 = 108 | VARIANT;
const TABLE: u8 = 95 | VARIANT;

// LEA table,[RIP + disp] / MOVZX dst,byte [table + input].
// Require a unit scale and a separate input register.
// Only a plain RIP-relative LEA can supply the address. The other
// variants already belong to relative jump tables.
fn table(lea: &FastOp, load: &FastOp, tag: u16, next: u8) -> Option<u16> {
    if tag as u8 != (41 | VARIANT)
        || tag >> 12 != 0
        || next != 42
        || load.x != 8
        || load.disp != 0
        || load.base == load.index
    {
        return None;
    }
    let input = if load.index == lea.r0 {
        load.base
    } else if load.base == lea.r0 {
        load.index
    } else {
        return None;
    };
    (input < RNONE).then_some(u16::from_le_bytes([TABLE, lea.r0 | (input << 4)]))
}

pub(in super::super) fn fuse(ops: &[FastOp], rows: &mut [u16]) {
    for (i, window) in ops.windows(2).enumerate() {
        if let Some(token) = table(&window[0], &window[1], rows[i], rows[i + 1] as u8) {
            rows[i] = token;
        }
    }
    // MOVZX hi,byte [addr] / SHL hi,8 / MOVZX lo,byte [addr+1] / OR lo,hi.
    // The first write must not change the address of the second read.
    // The low result may itself overwrite a base or index register.
    for (i, window) in ops.windows(4).enumerate() {
        let [hi, shift, lo, merge] = window else {
            unreachable!()
        };
        let first = rows[i] as u8;
        if matches!(first, 42 | 98)
            && rows[i + 1] as u8 == 28
            && rows[i + 2] as u8 == first
            && rows[i + 3] as u8 == 3
            && hi.w == 32
            && lo.w == 32
            && (hi.base, hi.index, hi.x) == (lo.base, lo.index, lo.x)
            && hi.disp.wrapping_add(1) == lo.disp
            && ![hi.base, hi.index, lo.r0].contains(&hi.r0)
            && (shift.r0, shift.imm) == (hi.r0, 8)
            && (merge.r0, merge.r1) == (lo.r0, hi.r0)
        {
            rows[i] = (rows[i] & 0xff00) | u16::from(JOIN_BYTES);
        }
    }
}

// Keep two LDARBs in guest order. Equality at the upper edge of the
// eight-byte guard admits the first address alone. Retire MOVZX and
// SHL there, retaining the original byte and shift count for flags.
macro_rules! join {
    () => {
        concat!(
            "490: ", guard!(),
            "ldarb {v:w}, [{addr}]\nlsl {pb:w}, {v:w}, #8\nstr {pb}, [{regs}, {d}, lsl #3]\n",
            "b.eq 491f\nadd {addr}, {addr}, #1\n",
            "ldrb {d:w}, [{op}, #91]\nand {d}, {d}, #15\nldarb {pa:w}, [{addr}]\n",
            "add {pending}, {op}, #96\norr {v:w}, {pa:w}, {pb:w}\n", put!(), "\n",
            "add {op}, {op}, #128\nldrh {tok:w}, [{stream}, #6]\nadd {stream}, {stream}, #8\n",
            "subs {left}, {left}, #4\nb.eq 117f\n", select!(ready),
            "491: mov {pa}, {v}\nmov {pb}, #8\nadd {pending}, {op}, #32\nsub {left}, {left}, #2\nb 9f\n"
        )
    };
}

// The address is static but the table is mutable. Make LEA visible
// before the guard, and fetch the byte on every visit, even on a hit.
macro_rules! table_load {
    () => {
        concat!(
            "494: ldr {addr}, [{op}, #8]\nldr {v}, [{regs}, {s}, lsl #3]\n",
            "str {addr}, [{regs}, {d}, lsl #3]\nadd {addr}, {addr}, {v}\n",
            "sub {left}, {left}, #1\nadd {op}, {op}, #32\n",
            guard!(range),
            "ldrb {d:w}, [{op}, #27]\nand {d}, {d}, #15\nldarb {v:w}, [{addr}]\n",
            put!(),
            "\n",
            "ldrh {tok:w}, [{stream}, #2]\nadd {stream}, {stream}, #4\nadd {op}, {op}, #32\n",
            "subs {left}, {left}, #1\nb.eq 117f\n",
            select!(ready),
        )
    };
}

pub(super) use {join, table_load};
