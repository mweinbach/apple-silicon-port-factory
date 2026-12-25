// SPDX-License-Identifier: MIT OR Apache-2.0
// Included directly by `interp_arm64.S` (cold scalar handler bodies).

// ===========================================================================
// Handler bodies: Control & Links (0x02..0x0B)
// ===========================================================================
Lop_fall:
    mov  x12, #0
    b    Ltry_link_fall

Lop_jmp_rel:
    ldr  x12, [x22], #8
    add  x27, x27, #1
    subs x23, x23, #1
    b.eq Lexit_taken
    b    Ltry_link_taken

Lop_call_rel:
    ldr  x1, [x22], #8              // next_ip
    ldr  x12, [x22], #8             // target
    ldr  x0, [x19, #32]             // rsp
    sub  x10, x0, #8
    bl   Lst64
    str  x10, [x19, #32]
    strb w15, [x25, #4]
    add  x27, x27, #1
    subs x23, x23, #1
    b.eq Lexit_taken
    b    Ltry_link_taken

Lop_ret:
    ldr  x10, [x19, #32]
    bl   Lld64
    mov  x12, x1
    add  x10, x10, #8
    str  x10, [x19, #32]
    strb w15, [x25, #4]
    add  x27, x27, #1
    sub  x23, x23, #1
    b    Lexit_ret

Lop_ret_imm:
    ldr  x0, [x22], #8
    ldr  x10, [x19, #32]
    bl   Lld64
    mov  x12, x1
    add  x10, x10, #8
    add  x10, x10, x0
    str  x10, [x19, #32]
    strb w15, [x25, #4]
    add  x27, x27, #1
    sub  x23, x23, #1
    b    Lexit_ret

Lop_jmp_ind_r:
    ubfx w5, w4, #8, #4
    ldr  x12, [x19, x5, lsl #3]
    add  x27, x27, #1
    sub  x23, x23, #1
    b    Lexit_ind

Lop_call_ind_r:
    ubfx w5, w4, #8, #4
    ldr  x12, [x19, x5, lsl #3]     // read target before push
    ldr  x1, [x22], #8              // next_ip
    ldr  x0, [x19, #32]
    sub  x10, x0, #8
    bl   Lst64
    str  x10, [x19, #32]
    strb w15, [x25, #4]
    add  x27, x27, #1
    sub  x23, x23, #1
    b    Lexit_ind

Lop_leave:
    ldr  x10, [x19, #40]            // rbp
    bl   Lld64
    add  x0, x10, #8
    str  x0, [x19, #32]             // rsp = rbp + 8
    strb w15, [x25, #4]
    str  x1, [x19, #40]             // rbp = popped
    strb w15, [x25, #5]
    SDISPATCH_1

Lop_jmp_ind_m:
    lsr  w6, w4, #12
    ldr  x10, [x19, x6, lsl #3]
    ldr  x0, [x22], #8
    add  x10, x10, x0
    bl   Lld64
    mov  x12, x1
    add  x27, x27, #1
    sub  x23, x23, #1
    b    Lexit_ind

Lop_call_ind_m:
    lsr  w6, w4, #12
    ldr  x10, [x19, x6, lsl #3]
    ldr  x0, [x22], #8
    add  x10, x10, x0
    bl   Lld64
    mov  x12, x1                    // target
    ldr  x1, [x22], #8              // next_ip
    ldr  x0, [x19, #32]
    sub  x10, x0, #8
    bl   Lst64
    str  x10, [x19, #32]
    strb w15, [x25, #4]
    add  x27, x27, #1
    sub  x23, x23, #1
    b    Lexit_ind

.macro DEF_TRY_LINK name, off, miss_lbl
\name:
    tbz  x27, #17, \miss_lbl
    cbz  x24, \miss_lbl
    mov  w9, w26
    ldr  w10, [sp, #132]
    cmp  w9, w10
    b.hs \miss_lbl
    add  x10, x24, x9, lsl #5
    ldr  w11, [x10, #(\off + 0)]
    lsr  x9, x26, #32
    cbz  w9, \miss_lbl
    cmp  w11, w9
    b.ne \miss_lbl
    ldr  w9, [x10, #(\off + 4)]
    ldr  w11, [sp, #132]
    cmp  w9, w11
    b.hs \miss_lbl
    ldr  w11, [x10, #(\off + 8)]
    ldr  w13, [sp, #128]
    cmp  w11, w13
    b.hs \miss_lbl
    ldr  w13, [x10, #(\off + 12)]
    bfxil x26, x9, #0, #32
    and  x27, x27, #0x00FF0000
    ldr  x9, [sp, #104]
    add  x21, x9, x11, lsl #1
    ldr  x9, [sp, #112]
    add  x22, x9, x13, lsl #3
    ldr  w9, [sp, #136]
    add  w9, w9, #1
    str  w9, [sp, #136]
    SGO_NEXT
.endm

DEF_TRY_LINK Ltry_link_taken, 0, Lexit_taken
DEF_TRY_LINK Ltry_link_fall,  16, Lexit_fall

// ===========================================================================
// Handler bodies: ALU RR & RI (Groups 1 & 2)
// ===========================================================================
.macro DEF_ALU_W8 name, is_imm, ins, is_sub
\name:
    ubfx w5, w4, #8, #4
.if \is_imm
    ldr  w1, [x22], #8
.else
    lsr  w6, w4, #12
    ldr  x1, [x19, x6, lsl #3]
.endif
    ldr  x0, [x19, x5, lsl #3]
    eor  w2, w0, w1
    lsl  w0, w0, #24
    lsl  w1, w1, #24
    \ins w0, w0, w1
    mrs  x28, nzcv
.if \is_sub
    eor  x28, x28, #0x20000000
.endif
    lsr  w0, w0, #24
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w2, w0
    bl   Lst_r8
    SDISPATCH_1
.endm

.macro DEF_ALU_W16 name, is_imm, ins, is_sub
\name:
    ubfx w5, w4, #8, #4
.if \is_imm
    ldr  w1, [x22], #8
.else
    lsr  w6, w4, #12
    ldr  x1, [x19, x6, lsl #3]
.endif
    ldr  x0, [x19, x5, lsl #3]
    eor  w2, w0, w1
    lsl  w0, w0, #16
    lsl  w1, w1, #16
    \ins w0, w0, w1
    mrs  x28, nzcv
.if \is_sub
    eor  x28, x28, #0x20000000
.endif
    lsr  w0, w0, #16
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w2, w0
    bl   Lst_r16
    SDISPATCH_1
.endm

.macro DEF_LOG_NARROW name, is_imm, sh, stfn, ins
\name:
    ubfx w5, w4, #8, #4
.if \is_imm
    ldr  w1, [x22], #8
.else
    lsr  w6, w4, #12
    ldr  x1, [x19, x6, lsl #3]
.endif
    ldr  x0, [x19, x5, lsl #3]
    \ins w0, w0, w1
    lsl  w2, w0, #\sh
    tst  w2, w2
    mrs  x28, nzcv
    bfxil x28, x0, #0, #8
    bl   \stfn
    SDISPATCH_1
.endm

.macro DEF_ALU_FULL name, is_imm, r, ins, is_sub, is_log
\name:
    ubfx w5, w4, #8, #4
.if \is_imm
    ldr  \r\()1, [x22], #8
.else
    lsr  w6, w4, #12
    ldr  x1, [x19, x6, lsl #3]
.endif
    ldr  x0, [x19, x5, lsl #3]
.if !\is_log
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
.if !\is_log
    S_SET_AF w28, w2, w0
.endif
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
.endm

DEF_ALU_W8     Lop_add8_rr,  0, adds, 0
DEF_ALU_W8     Lop_sub8_rr,  0, subs, 1
DEF_LOG_NARROW Lop_and8_rr,  0, 24, Lst_r8,  and
DEF_LOG_NARROW Lop_or8_rr,   0, 24, Lst_r8,  orr
DEF_LOG_NARROW Lop_xor8_rr,  0, 24, Lst_r8,  eor
DEF_ALU_W16    Lop_add16_rr, 0, adds, 0
DEF_ALU_W16    Lop_sub16_rr, 0, subs, 1
DEF_LOG_NARROW Lop_and16_rr, 0, 16, Lst_r16, and
DEF_LOG_NARROW Lop_or16_rr,  0, 16, Lst_r16, orr
DEF_LOG_NARROW Lop_xor16_rr, 0, 16, Lst_r16, eor
DEF_ALU_FULL   Lop_add32_rr, 0, w, adds, 0, 0
DEF_ALU_FULL   Lop_sub32_rr, 0, w, subs, 1, 0
DEF_ALU_FULL   Lop_or32_rr,  0, w, orr,  0, 1
DEF_ALU_FULL   Lop_xor32_rr, 0, w, eor,  0, 1
DEF_ALU_FULL   Lop_add64_rr, 0, x, adds, 0, 0
DEF_ALU_FULL   Lop_sub64_rr, 0, x, subs, 1, 0
DEF_ALU_FULL   Lop_or64_rr,  0, x, orr,  0, 1
DEF_ALU_FULL   Lop_xor64_rr, 0, x, eor,  0, 1

DEF_ALU_W8     Lop_add8_ri,  1, adds, 0
DEF_ALU_W8     Lop_sub8_ri,  1, subs, 1
DEF_LOG_NARROW Lop_and8_ri,  1, 24, Lst_r8,  and
DEF_LOG_NARROW Lop_or8_ri,   1, 24, Lst_r8,  orr
DEF_LOG_NARROW Lop_xor8_ri,  1, 24, Lst_r8,  eor
DEF_ALU_W16    Lop_add16_ri, 1, adds, 0
DEF_ALU_W16    Lop_sub16_ri, 1, subs, 1
DEF_LOG_NARROW Lop_and16_ri, 1, 16, Lst_r16, and
DEF_LOG_NARROW Lop_or16_ri,  1, 16, Lst_r16, orr
DEF_LOG_NARROW Lop_xor16_ri, 1, 16, Lst_r16, eor
DEF_ALU_FULL   Lop_add32_ri, 1, w, adds, 0, 0
DEF_ALU_FULL   Lop_sub32_ri, 1, w, subs, 1, 0
DEF_ALU_FULL   Lop_or32_ri,  1, w, orr,  0, 1
DEF_ALU_FULL   Lop_xor32_ri, 1, w, eor,  0, 1
DEF_ALU_FULL   Lop_add64_ri, 1, x, adds, 0, 0
DEF_ALU_FULL   Lop_sub64_ri, 1, x, subs, 1, 0
DEF_ALU_FULL   Lop_or64_ri,  1, x, orr,  0, 1
DEF_ALU_FULL   Lop_xor64_ri, 1, x, eor,  0, 1

// ===========================================================================
// Handler bodies: ADC / SBB (Group 3)
// ===========================================================================
Ladc_narrow:
    // w0=a, w1=b, w5=dst, w12=mask, w13=bits (8/16), w14=shift (24/16)
    and  w0, w0, w12
    and  w1, w1, w12
    ubfx w2, w28, #29, #1
    add  w3, w0, w1
    add  w3, w3, w2
    lsr  w7, w3, w13
    and  w7, w7, #1
    and  w3, w3, w12
    eor  w8, w0, w3
    eor  w9, w1, w3
    and  w8, w8, w9
    sub  w2, w13, #1
    lsr  w8, w8, w2
    and  w8, w8, #1
    lsl  w9, w3, w14
    tst  w9, w9
    mrs  x28, nzcv
    bfi  w28, w7, #29, #1
    bfi  w28, w8, #28, #1
    bfxil x28, x3, #0, #8
    eor  w2, w0, w1
    S_SET_AF w28, w2, w3
    mov  w0, w3
    cmp  w13, #8
    b.eq 1f
    bl   Lst_r16
    SDISPATCH_1
1:  bl   Lst_r8
    SDISPATCH_1

Lsbb_narrow:
    and  w0, w0, w12
    and  w1, w1, w12
    ubfx w2, w28, #29, #1
    add  w7, w1, w2
    cmp  w0, w7
    cset w8, lo
    sub  w3, w0, w7
    and  w3, w3, w12
    eor  w9, w0, w1
    eor  w7, w0, w3
    and  w9, w9, w7
    sub  w2, w13, #1
    lsr  w9, w9, w2
    and  w9, w9, #1
    lsl  w7, w3, w14
    tst  w7, w7
    mrs  x28, nzcv
    bfi  w28, w8, #29, #1
    bfi  w28, w9, #28, #1
    bfxil x28, x3, #0, #8
    eor  w2, w0, w1
    S_SET_AF w28, w2, w3
    mov  w0, w3
    cmp  w13, #8
    b.eq 1f
    bl   Lst_r16
    SDISPATCH_1
1:  bl   Lst_r8
    SDISPATCH_1

.macro DEF_ADCSBB_N name, is_imm, mask, bits, sh, target
\name:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
.if \is_imm
    ldr  w1, [x22], #8
.else
    lsr  w6, w4, #12
    ldr  x1, [x19, x6, lsl #3]
.endif
    mov  w12, #\mask
    mov  w13, #\bits
    mov  w14, #\sh
    b    \target
.endm

.macro DEF_ADCSBB_F name, is_imm, r, is_sbb
\name:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
.if \is_imm
    ldr  \r\()1, [x22], #8
.else
    lsr  w6, w4, #12
    ldr  x1, [x19, x6, lsl #3]
.endif
    eor  w3, w0, w1
.if \is_sbb
    eor  x2, x28, #0x20000000
    msr  nzcv, x2
    sbcs \r\()0, \r\()0, \r\()1
    mrs  x28, nzcv
    eor  x28, x28, #0x20000000
.else
    msr  nzcv, x28
    adcs \r\()0, \r\()0, \r\()1
    mrs  x28, nzcv
.endif
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w3, w0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
.endm

DEF_ADCSBB_N Lop_adc8_rr,  0, 0xFF,   8,  24, Ladc_narrow
DEF_ADCSBB_N Lop_adc16_rr, 0, 0xFFFF, 16, 16, Ladc_narrow
DEF_ADCSBB_F Lop_adc32_rr, 0, w, 0
DEF_ADCSBB_F Lop_adc64_rr, 0, x, 0
DEF_ADCSBB_N Lop_sbb8_rr,  0, 0xFF,   8,  24, Lsbb_narrow
DEF_ADCSBB_N Lop_sbb16_rr, 0, 0xFFFF, 16, 16, Lsbb_narrow
DEF_ADCSBB_F Lop_sbb32_rr, 0, w, 1
DEF_ADCSBB_F Lop_sbb64_rr, 0, x, 1
DEF_ADCSBB_N Lop_adc8_ri,  1, 0xFF,   8,  24, Ladc_narrow
DEF_ADCSBB_N Lop_adc16_ri, 1, 0xFFFF, 16, 16, Ladc_narrow
DEF_ADCSBB_F Lop_adc32_ri, 1, w, 0
DEF_ADCSBB_F Lop_adc64_ri, 1, x, 0
DEF_ADCSBB_N Lop_sbb8_ri,  1, 0xFF,   8,  24, Lsbb_narrow
DEF_ADCSBB_N Lop_sbb16_ri, 1, 0xFFFF, 16, 16, Lsbb_narrow
DEF_ADCSBB_F Lop_sbb32_ri, 1, w, 1
DEF_ADCSBB_F Lop_sbb64_ri, 1, x, 1

// ===========================================================================
// Handler bodies: Unary INC / DEC / NEG / NOT (Group 4)
// ===========================================================================
.macro DEF_INCDEC_N name, sh, one, ins, stfn
\name:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    mov  w3, w0
    lsl  w0, w0, #\sh
    mov  w1, #\one
    ubfx w2, w28, #29, #1
    \ins w0, w0, w1
    mrs  x28, nzcv
    bfi  w28, w2, #29, #1
    lsr  w0, w0, #\sh
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w3, w0
    bl   \stfn
    SDISPATCH_1
.endm

.macro DEF_INCDEC_F name, r, ins
\name:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    mov  w3, w0
    ubfx w2, w28, #29, #1
    \ins \r\()0, \r\()0, #1
    mrs  x28, nzcv
    bfi  w28, w2, #29, #1
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w3, w0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
.endm

DEF_INCDEC_N Lop_inc8_r,  24, 0x01000000, adds, Lst_r8
DEF_INCDEC_N Lop_inc16_r, 16, 0x00010000, adds, Lst_r16
DEF_INCDEC_F Lop_inc32_r, w, adds
DEF_INCDEC_F Lop_inc64_r, x, adds
DEF_INCDEC_N Lop_dec8_r,  24, 0x01000000, subs, Lst_r8
DEF_INCDEC_N Lop_dec16_r, 16, 0x00010000, subs, Lst_r16
DEF_INCDEC_F Lop_dec32_r, w, subs
DEF_INCDEC_F Lop_dec64_r, x, subs

Lop_neg8_r:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    mov  w3, w0
    lsl  w0, w0, #24
    subs w0, wzr, w0
    mrs  x28, nzcv
    eor  x28, x28, #0x20000000
    lsr  w0, w0, #24
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w3, w0
    bl   Lst_r8
    SDISPATCH_1

Lop_neg16_r:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    mov  w3, w0
    lsl  w0, w0, #16
    subs w0, wzr, w0
    mrs  x28, nzcv
    eor  x28, x28, #0x20000000
    lsr  w0, w0, #16
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w3, w0
    bl   Lst_r16
    SDISPATCH_1

Lop_neg32_r:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    mov  w3, w0
    subs w0, wzr, w0
    mrs  x28, nzcv
    eor  x28, x28, #0x20000000
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w3, w0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1

Lop_neg64_r:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    mov  w3, w0
    subs x0, xzr, x0
    mrs  x28, nzcv
    eor  x28, x28, #0x20000000
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w3, w0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1

Lop_not8_r:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    mvn  w0, w0
    bl   Lst_r8
    SDISPATCH_1

Lop_not16_r:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    mvn  w0, w0
    bl   Lst_r16
    SDISPATCH_1

// ===========================================================================
// Handler bodies: CMP & TEST (Group 5)
// ===========================================================================
.macro DEF_CMPTEST_N name, mode, sh, is_test, ldfn
\name:
    ubfx w5, w4, #8, #4
.if \mode == 0
    lsr  w6, w4, #12
    ldr  x1, [x19, x6, lsl #3]
.elseif \mode == 1
    ldr  w1, [x22], #8
.else
    lsr  w6, w4, #12
    ldr  x10, [x19, x6, lsl #3]
    ldr  x0, [x22], #8
    add  x10, x10, x0
    bl   \ldfn
.endif
    ldr  x0, [x19, x5, lsl #3]
.if !\is_test
    eor  w2, w0, w1
.endif
    lsl  w0, w0, #\sh
    lsl  w1, w1, #\sh
.if \is_test
    ands w0, w0, w1
    mrs  x28, nzcv
.else
    subs w0, w0, w1
    mrs  x28, nzcv
    eor  x28, x28, #0x20000000
.endif
    lsr  w0, w0, #\sh
    bfxil x28, x0, #0, #8
.if !\is_test
    S_SET_AF w28, w2, w0
.endif
    SDISPATCH_1
.endm

.macro DEF_CMPTEST_RM_F name, r, ldfn, is_test
\name:
    ubfx w5, w4, #8, #4
    lsr  w6, w4, #12
    ldr  x10, [x19, x6, lsl #3]
    ldr  x0, [x22], #8
    add  x10, x10, x0
    bl   \ldfn
    ldr  x0, [x19, x5, lsl #3]
.if !\is_test
    eor  w2, w0, w1
.endif
.if \is_test
    ands \r\()0, \r\()0, \r\()1
    mrs  x28, nzcv
.else
    subs \r\()0, \r\()0, \r\()1
    mrs  x28, nzcv
    eor  x28, x28, #0x20000000
.endif
    bfxil x28, x0, #0, #8
.if !\is_test
    S_SET_AF w28, w2, w0
.endif
    SDISPATCH_1
.endm

.macro DEF_CMP_F name, is_imm, r
\name:
    ubfx w5, w4, #8, #4
.if \is_imm
    ldr  \r\()1, [x22], #8
.else
    lsr  w6, w4, #12
    ldr  x1, [x19, x6, lsl #3]
.endif
    ldr  x0, [x19, x5, lsl #3]
    eor  w2, w0, w1
    subs \r\()0, \r\()0, \r\()1
    mrs  x28, nzcv
    eor  x28, x28, #0x20000000
    bfxil x28, x0, #0, #8
    S_SET_AF w28, w2, w0
    SDISPATCH_1
.endm

DEF_CMP_F        Lop_cmp32_rr,  0, w
DEF_CMP_F        Lop_cmp64_rr,  0, x
DEF_CMP_F        Lop_cmp32_ri,  1, w
DEF_CMP_F        Lop_cmp64_ri,  1, x

DEF_CMPTEST_N    Lop_cmp8_rr,   0, 24, 0, Lld8
DEF_CMPTEST_N    Lop_cmp16_rr,  0, 16, 0, Lld16
DEF_CMPTEST_N    Lop_cmp8_ri,   1, 24, 0, Lld8
DEF_CMPTEST_N    Lop_cmp16_ri,  1, 16, 0, Lld16
DEF_CMPTEST_N    Lop_test8_rr,  0, 24, 1, Lld8
DEF_CMPTEST_N    Lop_test16_rr, 0, 16, 1, Lld16
DEF_CMPTEST_N    Lop_test8_ri,  1, 24, 1, Lld8
DEF_CMPTEST_N    Lop_test16_ri, 1, 16, 1, Lld16
DEF_CMPTEST_N    Lop_cmp8_rm,   2, 24, 0, Lld8
DEF_CMPTEST_N    Lop_cmp16_rm,  2, 16, 0, Lld16
DEF_CMPTEST_RM_F Lop_cmp32_rm,  w, Lld32, 0
DEF_CMPTEST_RM_F Lop_cmp64_rm,  x, Lld64, 0
DEF_CMPTEST_N    Lop_test8_rm,  2, 24, 1, Lld8
DEF_CMPTEST_N    Lop_test16_rm, 2, 16, 1, Lld16
DEF_CMPTEST_RM_F Lop_test32_rm, w, Lld32, 1
DEF_CMPTEST_RM_F Lop_test64_rm, x, Lld64, 1

// ===========================================================================
// Handler bodies: MOV / PUSH / POP / LEA / MOVZX / MOVSX (Groups 6 & 7)
// ===========================================================================
Lop_mov8_rr:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x0, [x19, x6, lsl #3]
    bl Lst_r8
    SDISPATCH_1
Lop_mov16_rr:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x0, [x19, x6, lsl #3]
    bl Lst_r16
    SDISPATCH_1
Lop_mov8_ri:
    ubfx w5, w4, #8, #4
    ldr w0, [x22], #8
    bl Lst_r8
    SDISPATCH_1
Lop_mov16_ri:
    ubfx w5, w4, #8, #4
    ldr w0, [x22], #8
    bl Lst_r16
    SDISPATCH_1
Lop_mov8_rm:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl Lld8
    mov w0, w1
    bl Lst_r8
    SDISPATCH_1
Lop_mov16_rm:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl Lld16
    mov w0, w1
    bl Lst_r16
    SDISPATCH_1

.macro DEF_MOV_MR name, stfn
\name:
    ubfx w5, w4, #8, #4
    lsr  w6, w4, #12
    ldr  x10, [x19, x6, lsl #3]
    ldr  x0, [x22], #8
    add  x10, x10, x0
    ldr  x1, [x19, x5, lsl #3]
    bl   \stfn
    SDISPATCH_1
.endm
DEF_MOV_MR Lop_mov8_mr,  Lst8
DEF_MOV_MR Lop_mov16_mr, Lst16
DEF_MOV_MR Lop_mov32_mr, Lst32
DEF_MOV_MR Lop_mov64_mr, Lst64

.macro DEF_MOV_MI name, stfn
\name:
    lsr  w6, w4, #12
    ldr  x10, [x19, x6, lsl #3]
    ldr  x0, [x22], #8
    add  x10, x10, x0
    ldr  x1, [x22], #8
    bl   \stfn
    SDISPATCH_1
.endm
DEF_MOV_MI Lop_mov8_mi,  Lst8
DEF_MOV_MI Lop_mov16_mi, Lst16
DEF_MOV_MI Lop_mov32_mi, Lst32
DEF_MOV_MI Lop_mov64_mi, Lst64

Lop_mov8_rm_abs:
    ubfx w5, w4, #8, #4
    ldr x10, [x22], #8
    bl Lld8
    mov w0, w1
    bl Lst_r8
    SDISPATCH_1
Lop_mov16_rm_abs:
    ubfx w5, w4, #8, #4
    ldr x10, [x22], #8
    bl Lld16
    mov w0, w1
    bl Lst_r16
    SDISPATCH_1
Lop_mov32_rm_abs:
    ubfx w5, w4, #8, #4
    ldr x10, [x22], #8
    bl Lld32
    str x1, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
Lop_mov64_rm_abs:
    ubfx w5, w4, #8, #4
    ldr x10, [x22], #8
    bl Lld64
    str x1, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
Lop_mov32_mr_abs:
    ubfx w5, w4, #8, #4
    ldr x10, [x22], #8
    ldr x1, [x19, x5, lsl #3]
    bl Lst32
    SDISPATCH_1
Lop_mov64_mr_abs:
    ubfx w5, w4, #8, #4
    ldr x10, [x22], #8
    ldr x1, [x19, x5, lsl #3]
    bl Lst64
    SDISPATCH_1

Lop_push64_r:
    ubfx w5, w4, #8, #4
    ldr  x1, [x19, x5, lsl #3]      // read old rsp if push rsp
    ldr  x10, [x19, #32]
    sub  x10, x10, #8
    bl   Lst64
    str  x10, [x19, #32]
    strb w15, [x25, #4]
    SDISPATCH_1

Lop_push64_i:
    ldr  x1, [x22], #8
    ldr  x10, [x19, #32]
    sub  x10, x10, #8
    bl   Lst64
    str  x10, [x19, #32]
    strb w15, [x25, #4]
    SDISPATCH_1

Lop_pop64_r:
    ubfx w5, w4, #8, #4
    ldr  x10, [x19, #32]
    bl   Lld64
    add  x10, x10, #8
    str  x10, [x19, #32]            // increment rsp before dst write (pop rsp)
    strb w15, [x25, #4]
    str  x1, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1

Lop_lea32_sib:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    bl Lsib_ea
    mov w10, w10
    str x10, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
Lop_lea64_sib:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    bl Lsib_ea
    str x10, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
Lop_lea16_sib:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldrh w7, [x21], #2
    bl Lsib_ea
    mov w0, w10
    bl Lst_r16
    SDISPATCH_1

Lop_movzx16_r8:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x0, [x19, x6, lsl #3]
    uxtb w0, w0
    bl Lst_r16
    SDISPATCH_1
Lop_movsx16_r8:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x0, [x19, x6, lsl #3]
    sxtb w0, w0
    bl Lst_r16
    SDISPATCH_1
Lop_movzx16_m8:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl Lld8
    mov w0, w1
    bl Lst_r16
    SDISPATCH_1
Lop_movsx16_m8:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl Lld8
    sxtb w0, w1
    bl Lst_r16
    SDISPATCH_1
Lop_movsx32_m8:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl Lld8
    sxtb w0, w1
    str x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
Lop_movsx64_m8:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl Lld8
    sxtb x0, w1
    str x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
Lop_movsx32_m16:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl Lld16
    sxth w0, w1
    str x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
Lop_movsx64_m16:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl Lld16
    sxth x0, w1
    str x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
Lop_movsxd64_m32:
    ubfx w5, w4, #8, #4
    lsr w6, w4, #12
    ldr x10, [x19, x6, lsl #3]
    ldr x0, [x22], #8
    add x10, x10, x0
    bl Lld32
    sxtw x0, w1
    str x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1

