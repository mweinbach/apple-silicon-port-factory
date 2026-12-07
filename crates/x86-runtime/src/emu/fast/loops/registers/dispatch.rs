//! Fixed ARM64 handlers for up to ten register operations, three mutable
//! guest registers, one invariant operand per operation. No guest-supplied
//! addresses or generated code. Rust owns the stack and callee saves.
//!
//! Each column has 256 rows, exactly two A64 instructions apiece. Build
//! the ten local dispatch addresses in x0..x9 once per burst using *bytes*
//! as selectors. A row applies a register operation and jumps to the next
//! column. The last column or an END row returns to the counted backedge.
//! Neither flags nor guest memory are consumed inside these handlers.
//!
//! Host registers x10..x12 hold values, x13..x17 and x20..x24 invariant
//! operands. x25 holds the remaining trips. x26..x28 carry the slices and
//! scratch address. The platform register x18 is never touched.

use core::arch::asm;
// Per width, 7 binary groups x 3 destinations x 4 sources (including
// the column's invariant), 3 shifts x 3 destinations, then 3 scales x 3 x 3.
// The assembler checks every table length in both debug and release builds.
macro_rules! rows {
    ($w:literal, $imm:literal, $next:literal) => {
        concat!(
            ".irp instr,add,sub,and,orr,eor\n",
            ".irp dst,10,11,12\n",
            ".irp src,10,11,12,",
            $imm,
            "\n",
            r"\instr ",
            $w,
            r"\dst, ",
            $w,
            r"\dst, ",
            $w,
            r"\src",
            "\n",
            $next,
            "\n.endr\n.endr\n.endr\n",
            ".irp dst,10,11,12\n",
            ".irp src,10,11,12,",
            $imm,
            "\n",
            "mov ",
            $w,
            r"\dst, ",
            $w,
            r"\src",
            "\n",
            $next,
            "\n.endr\n.endr\n",
            ".irp dst,10,11,12\n",
            ".irp src,10,11,12,",
            $imm,
            "\n",
            "mul ",
            $w,
            r"\dst, ",
            $w,
            r"\dst, ",
            $w,
            r"\src",
            "\n",
            $next,
            "\n.endr\n.endr\n",
            ".irp instr,lslv,lsrv,asrv\n",
            ".irp dst,10,11,12\n",
            r"\instr ",
            $w,
            r"\dst, ",
            $w,
            r"\dst, ",
            $w,
            $imm,
            "\n",
            $next,
            "\n.endr\n.endr\n",
            ".irp shift,1,2,3\n",
            ".irp dst,10,11,12\n",
            ".irp src,10,11,12\n",
            "add ",
            $w,
            r"\dst, ",
            $w,
            r"\dst, ",
            $w,
            r"\src, lsl #\shift",
            "\n",
            $next,
            "\n.endr\n.endr\n.endr\n",
        )
    };
}
macro_rules! stage {
    ($label:literal, $arg:literal, $next:literal) => {
        concat!(
            $label,
            ":\n",
            rows!("w", $arg, $next),
            rows!("x", $arg, $next),
            "b 40f\nnop\n",
            ".rept 30\nbrk #0\n.endr\n",
            ".if (. - ",
            $label,
            "b) != 2048\n.error \"wrong stage length\"\n.endif\n",
        )
    };
}
macro_rules! target {
    ($r:literal, $label:literal) => {
        concat!(
            "ldrb w",
            $r,
            ", [x27, #",
            $r,
            "]\n",
            "adr x28, ",
            $label,
            "f\n",
            "add x",
            $r,
            ", x28, x",
            $r,
            ", lsl #3\n",
        )
    };
}
#[inline(never)]
pub(super) fn run(v: &mut [u64; 3], k: &[u64; 10], t: &[u8; 10], n: u32) {
    debug_assert!(t.iter().all(|&token| token <= super::END));
    if n == 0 {
        return;
    }
    // SAFETY: each load is within the fixed-size input arrays, all stores
    // are inside v. The branch targets are bounded to this asm block by
    // LDRB, the row shift and the table-length assertions. Reserved rows
    // trap rather than falling through. Every clobber is listed below.
    unsafe {
        asm!(
            "ldp x10, x11, [x26]",
            "ldr x12, [x26, #16]",
            "ldp x13, x14, [x28]",
            "ldp x15, x16, [x28, #16]",
            "ldp x17, x20, [x28, #32]",
            "ldp x21, x22, [x28, #48]",
            "ldp x23, x24, [x28, #64]",
            target!("0","30"), target!("1","31"), target!("2","32"), target!("3","33"),
            target!("4","34"), target!("5","35"), target!("6","36"), target!("7","37"),
            target!("8","38"), target!("9","39"),
            "br x0",
            stage!("30","13","br x1"),
            stage!("31","14","br x2"),
            stage!("32","15","br x3"),
            stage!("33","16","br x4"),
            stage!("34","17","br x5"),
            stage!("35","20","br x6"),
            stage!("36","21","br x7"),
            stage!("37","22","br x8"),
            stage!("38","23","br x9"),
            stage!("39","24","b 40f"),
            "40:",
            "subs w25, w25, #1",
            "b.eq 41f",
            "br x0",
            "41:",
            "stp x10, x11, [x26]",
            "str x12, [x26, #16]",
            inout("x25") n => _,
            in("x26") v.as_mut_ptr(),
            in("x27") t.as_ptr(),
            inout("x28") k.as_ptr() => _,
            out("x0") _, out("x1") _, out("x2") _, out("x3") _, out("x4") _,
            out("x5") _, out("x6") _, out("x7") _, out("x8") _, out("x9") _,
            out("x10") _, out("x11") _, out("x12") _, out("x13") _, out("x14") _,
            out("x15") _, out("x16") _, out("x17") _, out("x20") _, out("x21") _,
            out("x22") _, out("x23") _, out("x24") _,
            options(nostack),
        );
    }
}
