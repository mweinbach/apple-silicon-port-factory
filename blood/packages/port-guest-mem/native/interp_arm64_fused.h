// SPDX-License-Identifier: MIT OR Apache-2.0
// Included directly by `interp_arm64.S` (shifts, imul, cmov, alu-rm, fused tails).

// ===========================================================================
// Handler bodies: Shifts SHL / SHR / SAR (Group 8)
// Matches `x86_interp/int_ops.blood::exec_shift` for all counts (0..31 / 0..63).
// ===========================================================================
Lsh_common:
    // w5=dst, w6=mode (0=SHL,1=SHR,2=SAR), w7=wc (0=8,1=16,2=32,3=64), w1=raw_cnt
    cmp  w7, #3
    b.eq Lsh_64
    and  w1, w1, #31
    cbnz w1, 1f
    cmp  w7, #2
    b.ne Lsh_done
    ldr  x0, [x19, x5, lsl #3]      // 32-bit zero-ext even when cnt == 0
    mov  w0, w0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
Lsh_done:
    SDISPATCH_1
1:  ldr  x0, [x19, x5, lsl #3]
    cmp  w7, #2
    b.eq Lsh_32
    cmp  w7, #1
    b.eq Lsh_16
    // --- W8 ---
    cbnz w6, 2f
    and  w0, w0, #0xFF              // SHL8
    lsl  w2, w0, w1
    ubfx w8, w2, #8, #1             // cf
    and  w2, w2, #0xFF
    eor  w9, w8, w2, lsr #7         // of
    b    Lsh_fin8
2:  cmp  w6, #1
    b.ne 3f
    and  w0, w0, #0xFF              // SHR8
    lsr  w9, w0, #7                 // of
    sub  w3, w1, #1
    lsr  w8, w0, w3
    lsr  w2, w8, #1
    and  w8, w8, #1                 // cf
    b    Lsh_fin8
3:  sxtb w0, w0                     // SAR8
    sub  w3, w1, #1
    asr  w8, w0, w3
    asr  w2, w8, #1
    and  w8, w8, #1                 // cf
    and  w2, w2, #0xFF
    mov  w9, #0                     // of
Lsh_fin8:
    lsl  w3, w2, #24
    tst  w3, w3
    mrs  x28, nzcv
    bfi  w28, w8, #29, #1
    bfi  w28, w9, #28, #1
    bfxil x28, x2, #0, #8
    mov  w0, w2
    bl   Lst_r8
    SDISPATCH_1
Lsh_16:
    cbnz w6, 2f
    and  x0, x0, #0xFFFF            // SHL16 (in 64-bit reg for cnt=16..31)
    lsl  x2, x0, x1
    ubfx w8, w2, #16, #1            // cf
    and  w2, w2, #0xFFFF
    eor  w9, w8, w2, lsr #15        // of
    b    Lsh_fin16
2:  cmp  w6, #1
    b.ne 3f
    and  w0, w0, #0xFFFF            // SHR16
    lsr  w9, w0, #15
    sub  w3, w1, #1
    lsr  w8, w0, w3
    lsr  w2, w8, #1
    and  w8, w8, #1
    b    Lsh_fin16
3:  sxth w0, w0                     // SAR16
    sub  w3, w1, #1
    asr  w8, w0, w3
    asr  w2, w8, #1
    and  w8, w8, #1
    and  w2, w2, #0xFFFF
    mov  w9, #0
Lsh_fin16:
    lsl  w3, w2, #16
    tst  w3, w3
    mrs  x28, nzcv
    bfi  w28, w8, #29, #1
    bfi  w28, w9, #28, #1
    bfxil x28, x2, #0, #8
    mov  w0, w2
    bl   Lst_r16
    SDISPATCH_1
Lsh_32:
    cbnz w6, 2f
    lsl  w2, w0, w1                 // SHL32 (cnt 1..31)
    mov  w3, #32
    sub  w3, w3, w1
    lsr  w8, w0, w3
    and  w8, w8, #1
    eor  w9, w8, w2, lsr #31
    b    Lsh_fin32
2:  cmp  w6, #1
    b.ne 3f
    lsr  w2, w0, w1                 // SHR32
    sub  w3, w1, #1
    lsr  w8, w0, w3
    and  w8, w8, #1
    lsr  w9, w0, #31
    b    Lsh_fin32
3:  asr  w2, w0, w1                 // SAR32
    sub  w3, w1, #1
    asr  w8, w0, w3
    and  w8, w8, #1
    mov  w9, #0
Lsh_fin32:
    tst  w2, w2
    mrs  x28, nzcv
    bfi  w28, w8, #29, #1
    bfi  w28, w9, #28, #1
    bfxil x28, x2, #0, #8
    str  x2, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
Lsh_64:
    and  x1, x1, #63
    cbz  x1, Lsh_done
    ldr  x0, [x19, x5, lsl #3]
    cbnz w6, 2f
    lsl  x2, x0, x1                 // SHL64 (cnt 1..63)
    mov  x3, #64
    sub  x3, x3, x1
    lsr  x8, x0, x3
    and  w8, w8, #1
    lsr  x9, x2, #63
    eor  w9, w8, w9
    b    Lsh_fin64
2:  cmp  w6, #1
    b.ne 3f
    lsr  x2, x0, x1                 // SHR64
    sub  x3, x1, #1
    lsr  x8, x0, x3
    and  w8, w8, #1
    lsr  x9, x0, #63
    b    Lsh_fin64
3:  asr  x2, x0, x1                 // SAR64
    sub  x3, x1, #1
    asr  x8, x0, x3
    and  w8, w8, #1
    mov  w9, #0
Lsh_fin64:
    tst  x2, x2
    mrs  x28, nzcv
    bfi  w28, w8, #29, #1
    bfi  w28, w9, #28, #1
    bfxil x28, x2, #0, #8
    str  x2, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1

.macro DEF_SH name, mode, wc, is_cl
\name:
    ubfx w5, w4, #8, #4
    mov  w6, #\mode
    mov  w7, #\wc
.if \is_cl
    ldr  w1, [x19, #8]              // rcx (CL)
.else
    ldr  w1, [x22], #8
.endif
    b    Lsh_common
.endm

DEF_SH Lop_shl8_ri,  0, 0, 0
DEF_SH Lop_shl16_ri, 0, 1, 0
DEF_SH Lop_shl32_ri, 0, 2, 0
DEF_SH Lop_shl64_ri, 0, 3, 0
DEF_SH Lop_shr8_ri,  1, 0, 0
DEF_SH Lop_shr16_ri, 1, 1, 0
DEF_SH Lop_shr32_ri, 1, 2, 0
DEF_SH Lop_shr64_ri, 1, 3, 0
DEF_SH Lop_sar8_ri,  2, 0, 0
DEF_SH Lop_sar16_ri, 2, 1, 0
DEF_SH Lop_sar32_ri, 2, 2, 0
DEF_SH Lop_sar64_ri, 2, 3, 0
DEF_SH Lop_shl8_rc,  0, 0, 1
DEF_SH Lop_shl16_rc, 0, 1, 1
DEF_SH Lop_shl32_rc, 0, 2, 1
DEF_SH Lop_shl64_rc, 0, 3, 1
DEF_SH Lop_shr8_rc,  1, 0, 1
DEF_SH Lop_shr16_rc, 1, 1, 1
DEF_SH Lop_shr32_rc, 1, 2, 1
DEF_SH Lop_shr64_rc, 1, 3, 1
DEF_SH Lop_sar8_rc,  2, 0, 1
DEF_SH Lop_sar16_rc, 2, 1, 1
DEF_SH Lop_sar32_rc, 2, 2, 1
DEF_SH Lop_sar64_rc, 2, 3, 1

// ===========================================================================
// Handler bodies: IMUL / XCHG (Group 9)
// ===========================================================================
.macro DEF_IMUL16 name, is_imm
\name:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
.if \is_imm
    ldr  x0, [x19, x6, lsl #3]
    ldr w1, [x22], #8
.else
    ldr  x0, [x19, x5, lsl #3]
    ldr x1, [x19, x6, lsl #3]
.endif
    sxth w0, w0
    sxth w1, w1
    mul w0, w0, w1
    sxth w2, w0
    cmp  w0, w2
    cset w3, ne
    bfi  w28, w3, #29, #1
    bfi w28, w3, #28, #1
    bl   Lst_r16
    SDISPATCH_1
.endm

.macro DEF_IMUL32 name, is_imm
\name:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
.if \is_imm
    ldr  x0, [x19, x6, lsl #3]
    ldr w1, [x22], #8
.else
    ldr  x0, [x19, x5, lsl #3]
    ldr x1, [x19, x6, lsl #3]
.endif
    smull x0, w0, w1
    cmp x0, w0, sxtw
    cset w3, ne
    bfi  w28, w3, #29, #1
    bfi w28, w3, #28, #1
    mov  w0, w0
    str x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
.endm

.macro DEF_IMUL64 name, is_imm
\name:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
.if \is_imm
    ldr  x0, [x19, x6, lsl #3]
    ldr x1, [x22], #8
.else
    ldr  x0, [x19, x5, lsl #3]
    ldr x1, [x19, x6, lsl #3]
.endif
    mul  x2, x0, x1
    smulh x3, x0, x1
    cmp x3, x2, asr #63
    cset w7, ne
    bfi  w28, w7, #29, #1
    bfi w28, w7, #28, #1
    str  x2, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
.endm

DEF_IMUL16 Lop_imul16_rr,  0
DEF_IMUL32 Lop_imul32_rr,  0
DEF_IMUL64 Lop_imul64_rr,  0
DEF_IMUL16 Lop_imul16_rri, 1
DEF_IMUL32 Lop_imul32_rri, 1
DEF_IMUL64 Lop_imul64_rri, 1

Lop_xchg8_rr:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr  x7, [x19, x5, lsl #3]
    ldr x0, [x19, x6, lsl #3]
    bl   Lst_r8
    mov w5, w6
    mov w0, w7
    bl Lst_r8
    SDISPATCH_1
Lop_xchg16_rr:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr  x7, [x19, x5, lsl #3]
    ldr x0, [x19, x6, lsl #3]
    bl   Lst_r16
    mov w5, w6
    mov w0, w7
    bl Lst_r16
    SDISPATCH_1
Lop_xchg32_rr:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr  x0, [x19, x5, lsl #3]
    ldr x1, [x19, x6, lsl #3]
    mov  w0, w0
    mov w1, w1
    str  x1, [x19, x5, lsl #3]
    str x0, [x19, x6, lsl #3]
    strb w15, [x25, x5]
    strb w15, [x25, x6]
    SDISPATCH_1
Lop_xchg64_rr:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr  x0, [x19, x5, lsl #3]
    ldr x1, [x19, x6, lsl #3]
    str  x1, [x19, x5, lsl #3]
    str x0, [x19, x6, lsl #3]
    strb w15, [x25, x5]
    strb w15, [x25, x6]
    SDISPATCH_1

// ===========================================================================
// Handler bodies: CMOVcc / SETcc / Jcc / ALU RM & MR / SEXT_ACC (Group 10)
// ===========================================================================
Lop_cmov16_rr:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w0, [x21], #2
    bl   Leval_cc
    cbz w0, 1f
    ldr  x0, [x19, x6, lsl #3]
    bl Lst_r16
1:  SDISPATCH_1

Lop_cmov32_rr:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w0, [x21], #2
    bl   Leval_cc
    ldr  x7, [x19, x5, lsl #3]
    ldr x8, [x19, x6, lsl #3]
    cmp  w0, #0
    csel w0, w8, w7, ne // always zero-extends to 64
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1

Lop_cmov64_rr:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w0, [x21], #2
    bl   Leval_cc
    cbz w0, 1f
    ldr  x0, [x19, x6, lsl #3]
    str x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
1:  SDISPATCH_1

Lop_setcc_r:
    ubfx w5, w4, #8, #4
    lsr w0, w4, #12
    bl   Leval_cc
    bl Lst_r8
    SDISPATCH_1

Lop_jcc_cc:
    ubfx w0, w4, #8, #4
    ldr x12, [x22], #8
    bl   Leval_cc
    add  x27, x27, #1
    cbnz w0, 1f
    mov  x12, #0
    subs x23, x23, #1
    b.eq Lexit_fall
    b    Ltry_link_fall
1:  subs x23, x23, #1
    b.eq Lexit_taken
    b    Ltry_link_taken

.macro DEF_ALU_RM_F name, r, ldfn, ins, is_sub, is_log, is_arith
\name:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr  x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl   \ldfn
    ldr  x0, [x19, x5, lsl #3]
.if \is_arith
    eor  w2, w0, w1
.endif
    \ins \r\()0, \r\()0, \r\()1
.if \is_log
    tst  \r\()0, \r\()0
.endif
    mrs  x28, nzcv
.if \is_sub
    eor  x28, x28, #0x20000000
.endif
    bfxil x28, x0, #0, #8
.if \is_arith
    S_SET_AF w28, w2, w0
.endif
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
.endm

DEF_ALU_RM_F Lop_add32_rm, w, Lld32, adds, 0, 0, 1
DEF_ALU_RM_F Lop_add64_rm, x, Lld64, adds, 0, 0, 1
DEF_ALU_RM_F Lop_sub32_rm, w, Lld32, subs, 1, 0, 1
DEF_ALU_RM_F Lop_sub64_rm, x, Lld64, subs, 1, 0, 1
DEF_ALU_RM_F Lop_and32_rm, w, Lld32, ands, 0, 0, 0
DEF_ALU_RM_F Lop_and64_rm, x, Lld64, ands, 0, 0, 0
DEF_ALU_RM_F Lop_or32_rm,  w, Lld32, orr,  0, 1, 0
DEF_ALU_RM_F Lop_or64_rm,  x, Lld64, orr,  0, 1, 0
DEF_ALU_RM_F Lop_xor32_rm, w, Lld32, eor,  0, 1, 0
DEF_ALU_RM_F Lop_xor64_rm, x, Lld64, eor,  0, 1, 0

.macro DEF_ALU_MR_F name, r, ldfn, stfn, ins, is_sub
\name:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr  x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl   \ldfn
    ldr  x0, [x19, x5, lsl #3]
    eor  w2, w1, w0
    \ins \r\()1, \r\()1, \r\()0
    mrs  x13, nzcv
.if \is_sub
    eor  x13, x13, #0x20000000
.endif
    bfxil x13, x1, #0, #8
    S_SET_AF w13, w2, w1
    bl   \stfn                      // write before committing flags
    mov  x28, x13
    SDISPATCH_1
.endm

DEF_ALU_MR_F Lop_add32_mr, w, Lld32, Lst32, adds, 0
DEF_ALU_MR_F Lop_add64_mr, x, Lld64, Lst64, adds, 0
DEF_ALU_MR_F Lop_sub32_mr, w, Lld32, Lst32, subs, 1
DEF_ALU_MR_F Lop_sub64_mr, x, Lld64, Lst64, subs, 1

.macro DEF_ALU_RM_N name, ldfn, sh, ins, is_sub, stfn
\name:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr  x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl   \ldfn
    ldr  x0, [x19, x5, lsl #3]
    eor  w2, w0, w1
    lsl  w0, w0, #\sh
    lsl w1, w1, #\sh
    \ins w0, w0, w1
    mrs  x28, nzcv
.if \is_sub
    eor  x28, x28, #0x20000000
.endif
    lsr  w0, w0, #\sh
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w2, w0
    bl   \stfn
    SDISPATCH_1
.endm

DEF_ALU_RM_N Lop_add8_rm,  Lld8,  24, adds, 0, Lst_r8
DEF_ALU_RM_N Lop_add16_rm, Lld16, 16, adds, 0, Lst_r16
DEF_ALU_RM_N Lop_sub8_rm,  Lld8,  24, subs, 1, Lst_r8
DEF_ALU_RM_N Lop_sub16_rm, Lld16, 16, subs, 1, Lst_r16

Lop_sext_acc:
    lsr  w6, w4, #12
    ldr  x0, [x19, #0]
    cbz  w6, 1f
    cmp  w6, #1
    b.eq 2f
    cmp  w6, #2
    b.eq 3f
    cmp  w6, #3
    b.eq 4f
    cmp  w6, #4
    b.eq 5f
    cmp  w6, #5
    b.ne Lbail
    asr  x0, x0, #63
    str x0, [x19, #16]
    strb w15, [x25, #2]
    SDISPATCH_1 // CQO
1:
    sxtb w0, w0
    mov w5, #0
    bl Lst_r16
    SDISPATCH_1 // CBW
2:
    sxth w0, w0
    mov w0, w0
    str x0, [x19, #0]
    strb w15, [x25, #0]
    SDISPATCH_1 // CWDE
3:
    sxtw x0, w0
    str x0, [x19, #0]
    strb w15, [x25, #0]
    SDISPATCH_1 // CDQE
4:
    sxth w0, w0
    asr w0, w0, #15
    mov w5, #2
    bl Lst_r16
    SDISPATCH_1 // CWD
5:
    asr  w0, w0, #31
    str x0, [x19, #16]
    strb w15, [x25, #2]
    SDISPATCH_1 // CDQ

// ===========================================================================
// Handler bodies: Fused CMP/TEST+Jcc, Byte-Load Tails, SIB MOV (Group 11)
// ===========================================================================
// Shared tail for 2-insn fused CMP/TEST+Jcc: w7=cc, x12=target, flags already in x28.
// Respects mid-pair budget == 1 (stops at jcc with flags committed).
Lfused2_jcc:
    add  x27, x27, #1               // advance past cmp/test
    subs x23, x23, #1
    b.eq Lexit_budget
    mov  w0, w7
    bl   Leval_cc
    add  x27, x27, #1               // advance past jcc
    cbnz w0, 1f
    mov  x12, #0
    subs x23, x23, #1
    b.eq Lexit_fall
    b    Ltry_link_fall
1:  subs x23, x23, #1
    b.eq Lexit_taken
    b    Ltry_link_taken

.macro DEF_FUSED_RR_N name, sh, is_test
\name:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    ldr x12, [x22], #8
    ldr  x0, [x19, x5, lsl #3]
    ldr x1, [x19, x6, lsl #3]
.if !\is_test
    eor  w2, w0, w1
.endif
    lsl  w0, w0, #\sh
    lsl w1, w1, #\sh
.if \is_test
    ands w0, w0, w1
    mrs x28, nzcv
.else
    subs w0, w0, w1
    mrs x28, nzcv
    eor x28, x28, #0x20000000
.endif
    lsr  w0, w0, #\sh
    bfxil x28, x0, #0, #8
.if !\is_test
    S_SET_AF w28, w2, w0
.endif
    b    Lfused2_jcc
.endm

.macro DEF_FUSED_RR_F name, r, is_test
\name:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    ldr x12, [x22], #8
    ldr  x0, [x19, x5, lsl #3]
    ldr x1, [x19, x6, lsl #3]
.if !\is_test
    eor  w2, w0, w1
.endif
.if \is_test
    ands \r\()0, \r\()0, \r\()1
    mrs x28, nzcv
.else
    subs \r\()0, \r\()0, \r\()1
    mrs x28, nzcv
    eor x28, x28, #0x20000000
.endif
    bfxil x28, x0, #0, #8
.if !\is_test
    S_SET_AF w28, w2, w0
.endif
    b    Lfused2_jcc
.endm

.macro DEF_FUSED_RI_N name, sh, is_test
\name:
    ubfx w5, w4, #8, #4
    lsr w7, w4, #12 // src field holds cc!
    ldr  w1, [x22], #8
    ldr x12, [x22], #8
    ldr  x0, [x19, x5, lsl #3]
.if !\is_test
    eor  w2, w0, w1
.endif
    lsl  w0, w0, #\sh
    lsl w1, w1, #\sh
.if \is_test
    ands w0, w0, w1
    mrs x28, nzcv
.else
    subs w0, w0, w1
    mrs x28, nzcv
    eor x28, x28, #0x20000000
.endif
    lsr  w0, w0, #\sh
    bfxil x28, x0, #0, #8
.if !\is_test
    S_SET_AF w28, w2, w0
.endif
    b    Lfused2_jcc
.endm

.macro DEF_FUSED_RI_F name, r, is_test
\name:
    ubfx w5, w4, #8, #4
    lsr w7, w4, #12 // src field holds cc!
    ldr  \r\()1, [x22], #8
    ldr x12, [x22], #8
    ldr  x0, [x19, x5, lsl #3]
.if !\is_test
    eor  w2, w0, w1
.endif
.if \is_test
    ands \r\()0, \r\()0, \r\()1
    mrs x28, nzcv
.else
    subs \r\()0, \r\()0, \r\()1
    mrs x28, nzcv
    eor x28, x28, #0x20000000
.endif
    bfxil x28, x0, #0, #8
.if !\is_test
    S_SET_AF w28, w2, w0
.endif
    b    Lfused2_jcc
.endm

.macro DEF_FUSED_CMPRM_N name, ldfn, sh
\name:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    ldr x0, [x22], #8
    ldr x12, [x22], #8
    ldr  x10, [x19, x6, lsl #3]
    add x10, x10, x0
    bl   \ldfn
    ldr  x0, [x19, x5, lsl #3]
    eor  w2, w0, w1
    lsl  w0, w0, #\sh
    lsl w1, w1, #\sh
    subs w0, w0, w1
    mrs x28, nzcv
    eor x28, x28, #0x20000000
    lsr  w0, w0, #\sh
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w2, w0
    b    Lfused2_jcc
.endm

.macro DEF_FUSED_CMPRM_F name, r, ldfn
\name:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    ldr x0, [x22], #8
    ldr x12, [x22], #8
    ldr  x10, [x19, x6, lsl #3]
    add x10, x10, x0
    bl   \ldfn
    ldr  x0, [x19, x5, lsl #3]
    eor  w2, w0, w1
    subs \r\()0, \r\()0, \r\()1
    mrs x28, nzcv
    eor x28, x28, #0x20000000
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w2, w0
    b    Lfused2_jcc
.endm

DEF_FUSED_RR_N    Lop_cmp8_rr_jcc,   24, 0
DEF_FUSED_RR_N    Lop_cmp16_rr_jcc,  16, 0
DEF_FUSED_RR_F    Lop_cmp32_rr_jcc,  w,  0
DEF_FUSED_RR_F    Lop_cmp64_rr_jcc,  x,  0
DEF_FUSED_RI_N    Lop_cmp8_ri_jcc,   24, 0
DEF_FUSED_RI_N    Lop_cmp16_ri_jcc,  16, 0
DEF_FUSED_RI_F    Lop_cmp32_ri_jcc,  w,  0
DEF_FUSED_RI_F    Lop_cmp64_ri_jcc,  x,  0
DEF_FUSED_RR_N    Lop_test8_rr_jcc,  24, 1
DEF_FUSED_RR_N    Lop_test16_rr_jcc, 16, 1
DEF_FUSED_RR_F    Lop_test32_rr_jcc, w,  1
DEF_FUSED_RR_F    Lop_test64_rr_jcc, x,  1
DEF_FUSED_RI_N    Lop_test8_ri_jcc,  24, 1
DEF_FUSED_RI_N    Lop_test16_ri_jcc, 16, 1
DEF_FUSED_RI_F    Lop_test32_ri_jcc, w,  1
DEF_FUSED_RI_F    Lop_test64_ri_jcc, x,  1
DEF_FUSED_CMPRM_N Lop_cmp8_rm_jcc,   Lld8,  24
DEF_FUSED_CMPRM_N Lop_cmp16_rm_jcc,  Lld16, 16
DEF_FUSED_CMPRM_F Lop_cmp32_rm_jcc,  w, Lld32
DEF_FUSED_CMPRM_F Lop_cmp64_rm_jcc,  x, Lld64

// Shared tail for 3-insn fused byte-load + test/cmp + jcc (budget >= 3 verified on entry).
Lfused3_jcc:
    mov  w0, w7
    bl   Leval_cc
    add  x27, x27, #3
    cbnz w0, 1f
    mov  x12, #0
    subs x23, x23, #3
    b.eq Lexit_fall
    b    Ltry_link_fall
1:  subs x23, x23, #3
    b.eq Lexit_taken
    b    Ltry_link_taken

Lop_ld_m8_sx64_test_jcc:
    cmp  x23, #3
    b.lo Lbail
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    ldr x0, [x22], #8
    ldr x12, [x22], #8
    ldr  x10, [x19, x6, lsl #3]
    add x10, x10, x0
    bl Lld8
    sxtb x0, w1
    str x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    tst  x0, x0
    mrs x28, nzcv
    bfxil x28, x0, #0, #8
    b    Lfused3_jcc

Lop_ld_m8_sx32_test_jcc:
    cmp  x23, #3
    b.lo Lbail
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    ldr x0, [x22], #8
    ldr x12, [x22], #8
    ldr  x10, [x19, x6, lsl #3]
    add x10, x10, x0
    bl Lld8
    sxtb w0, w1
    str x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    tst  w0, w0
    mrs x28, nzcv
    bfxil x28, x0, #0, #8
    b    Lfused3_jcc

Lop_ld_m8_zx_test8_jcc:
    cmp  x23, #3
    b.lo Lbail
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    ldr x0, [x22], #8
    ldr x12, [x22], #8
    ldr  x10, [x19, x6, lsl #3]
    add x10, x10, x0
    bl Lld8
    str  x1, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    lsl  w0, w1, #24
    tst w0, w0
    mrs x28, nzcv
    bfxil x28, x1, #0, #8
    b    Lfused3_jcc

Lop_ld_m8_zx_test32_jcc:
    cmp  x23, #3
    b.lo Lbail
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    ldr x0, [x22], #8
    ldr x12, [x22], #8
    ldr  x10, [x19, x6, lsl #3]
    add x10, x10, x0
    bl Lld8
    str  x1, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    tst  w1, w1
    mrs x28, nzcv
    bfxil x28, x1, #0, #8
    b    Lfused3_jcc

Lop_ld_m8_test8_jcc:
    cmp  x23, #3
    b.lo Lbail
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    ldr x0, [x22], #8
    ldr x12, [x22], #8
    ldr  x10, [x19, x6, lsl #3]
    add x10, x10, x0
    bl Lld8
    mov  w0, w1
    bl Lst_r8
    lsl  w0, w1, #24
    tst w0, w0
    mrs x28, nzcv
    bfxil x28, x1, #0, #8
    b    Lfused3_jcc

Lop_ld_m8_cmp_ri_jcc:
    cmp  x23, #3
    b.lo Lbail
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2              // cc[3:0] | is64[7]
    ldr  x0, [x22], #8              // disp
    ldr  x8, [x22], #8              // imm
    ldr  x12, [x22], #8             // target
    ldr  x10, [x19, x6, lsl #3]
    add x10, x10, x0
    bl Lld8
    str  x1, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    tbnz w7, #7, 1f
    subs w0, w1, w8
    mrs x28, nzcv
    eor x28, x28, #0x20000000
    bfxil x28, x0, #0, #8
    b    2f
1:
    subs x0, x1, x8
    mrs x28, nzcv
    eor x28, x28, #0x20000000
    bfxil x28, x0, #0, #8
2:  eor  w2, w1, w8
    S_SET_AF w28, w2, w0
    and  w7, w7, #15
    b    Lfused3_jcc

Lop_mov_rm_sib:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    bl   Lsib_ea
    ubfx w8, w7, #10, #2
    cbz  w8, 1f
    cmp w8, #1
    b.eq 2f
    cmp w8, #2
    b.eq 3f
    bl   Lld64
    str x1, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
1:
    bl   Lld8
    mov w0, w1
    bl Lst_r8
    SDISPATCH_1
2:
    bl   Lld16
    mov w0, w1
    bl Lst_r16
    SDISPATCH_1
3:
    bl   Lld32
    str x1, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1

Lop_mov_mr_sib:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    bl   Lsib_ea
    ldr  x1, [x19, x5, lsl #3]
    ubfx w8, w7, #10, #2
    cbz  w8, 1f
    cmp w8, #1
    b.eq 2f
    cmp w8, #2
    b.eq 3f
    bl   Lst64
    SDISPATCH_1
1:
    bl   Lst8
    SDISPATCH_1
2:
    bl   Lst16
    SDISPATCH_1
3:
    bl   Lst32
    SDISPATCH_1

