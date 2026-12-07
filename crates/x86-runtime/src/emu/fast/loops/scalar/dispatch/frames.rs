//! Frame setup and restore sequences inside the signed scalar table.
//! Only the first selector changes. A declined span can still execute
//! the ordinary stack rows and stop at the first inaccessible slot.

use super::*;

// Variants of the three consecutive 64-bit logical-immediate rows.
// A proved direct call can enter the same setup with RSP live in memo.
pub(super) const SETUP: u8 = 24 | VARIANT;
const RESTORE: u8 = 25 | VARIANT;
const _: () = assert!(SETUP | 2 == (26 | VARIANT));

pub(in super::super) fn fuse(ops: &[FastOp], rows: &mut [u16]) {
    for i in 0..rows.len().saturating_sub(1) {
        let id = rows[i] as u8;
        if id == (27 | VARIANT) && ops[i].r0 == 5 {
            // PUSH RBP, then either MOV RBP,RSP or a span of saves
            // followed by SUB RSP,imm and LEA RBP,[RSP+disp].
            let last = i + usize::from(rows[i] >> 12);
            let Some(&next) = rows.get(last + 1) else {
                continue;
            };
            let setup = if last == i {
                next as u8 == 13 && (ops[i + 1].r0, ops[i + 1].r1) == (5, 4)
            } else {
                next as u8 == 23 && ops[last + 1].r0 == 4
                    && rows.get(last + 2).is_some_and(|&row| row as u8 == 97)
                    && (ops[last + 2].r0, ops[last + 2].base) == (5, 4)
                    // RSP stays live until the frame is built. A PUSH
                    // of RSP itself must observe each preceding update.
                    && ops[i + 1..=last].iter().all(|op| op.r0 != 4)
            };
            if setup {
                rows[i] = (rows[i] & 0xff00) | u16::from(SETUP);
            }
        } else if id == 22 && ops[i].r0 == 4 && rows[i + 1] as u8 == (94 | VARIANT) {
            rows[i] = (rows[i] & 0xff00) | u16::from(RESTORE);
        }
    }
}

macro_rules! enter_leave {
    () => {
        concat!(
            // On a warm call, push_return! just guarded and published
            // the new stack pointer. The callee must check its own slot.
            "370: ldr {memo}, [{regs}, #32]\n",
            "371: sub {addr}, {memo}, #8\n",
            "sub {tmp}, {addr}, #16, lsl #12\ncmp {tmp}, {limit}\nb.hi 9f\n",
            "tst {addr}, #7\nb.ne 9f\ncbnz {s:w}, 372f\n",
            "ldr {v}, [{regs}, #40]\nstlr {v}, [{addr}]\nstp {addr}, {addr}, [{regs}, #32]\n",
            "ldrh {tok:w}, [{stream}, #2]\nadd {stream}, {stream}, #4\n",
            "add {op}, {op}, #64\nsubs {left}, {left}, #2\nb.eq 117f\n",
            select!(ready),
            // Validate both endpoints before the first save. Fall back
            // to ordinary PUSH on a short span, with no write yet made.
            "372: sub {tmp}, {tmp}, {s}, lsl #3\ncmp {tmp}, {limit}\nb.hi 60f\n",
            "sub {left}, {left}, {s}\nadd {op}, {op}, {s}, lsl #5\n",
            "373: ldr {v}, [{regs}, {d}, lsl #3]\nstlr {v}, [{addr}]\n",
            "ldrh {d:w}, [{stream}], #2\nubfx {d:w}, {d:w}, #8, #4\n",
            "sub {addr}, {addr}, #8\nsubs {s:w}, {s:w}, #1\nb.ne 373b\n",
            "ldr {v}, [{regs}, {d}, lsl #3]\nstlr {v}, [{addr}]\n",
            // op points to the final PUSH. The SUB owns the flags.
            "mov {pa}, {addr}\nldr {pb}, [{op}, #48]\nldr {tmp}, [{op}, #72]\n",
            "add {pending}, {op}, #32\nsub {addr}, {pa}, {pb}\nadd {tmp}, {addr}, {tmp}\n",
            "stp {addr}, {tmp}, [{regs}, #32]\n",
            "ldrh {tok:w}, [{stream}, #4]\nadd {stream}, {stream}, #6\n",
            "add {op}, {op}, #96\nsubs {left}, {left}, #3\nb.eq 117f\n",
            select!(ready),
            // Retire ADD before the first POP guard. The normal POP
            // handler receives the updated RSP in addr on this path.
            "375: ldr {pa}, [{regs}, #32]\nldr {pb}, [{op}, #16]\n",
            "add {addr}, {pa}, {pb}\nmov {pending}, {op}\n",
            "ldrh {tok:w}, [{stream}], #2\nadd {op}, {op}, #32\nsub {left}, {left}, #1\n",
            "str {addr}, [{regs}, #32]\nubfx {d:w}, {tok:w}, #8, #4\n",
            "ubfx {s:w}, {tok:w}, #12, #4\nb 376f\n"
        )
    };
}
pub(super) use enter_leave;
