// SPDX-License-Identifier: MIT OR Apache-2.0
#if defined(__aarch64__) && defined(__APPLE__)

.text

// ---------------------------------------------------------------------------
// 1. Legacy 24-row static ARM64 threaded interpreter (`aspf_interp_arm64_run`)
//
// Preserved verbatim for backward compatibility with existing `aspf_interp_*`
// callers and `INTERP_ARM64_HANDLER_COUNT == 24`.
//
// Zero executable allocation, zero `MAP_JIT`, zero writable code pages:
// lives entirely in `__TEXT,__text`.
// ---------------------------------------------------------------------------

.macro INTERP_ROW_32_RR op
    ldr x10, [x0, x6, lsl #3]
    \op w10, w9, w10
    str x10, [x0, x5, lsl #3]
    b 4f
.endm

.macro INTERP_ROW_64_RR op
    ldr x10, [x0, x6, lsl #3]
    \op x10, x9, x10
    str x10, [x0, x5, lsl #3]
    b 4f
.endm

.macro INTERP_ROW_32_RI op
    ldr w10, [x2]
    \op w10, w9, w10
    str x10, [x0, x5, lsl #3]
    b 4f
.endm

.macro INTERP_ROW_64_RI op
    ldr x10, [x2]
    \op x10, x9, x10
    str x10, [x0, x5, lsl #3]
    b 4f
.endm

.globl _aspf_interp_arm64_run
.p2align 4
_aspf_interp_arm64_run:
    cbz x3, 5f
    adr x11, 3f
2:
    ldrh w4, [x1], #2
    and w5, w4, #15
    ubfx w6, w4, #4, #4
    ubfx x7, x4, #8, #5
    add x7, x11, x7, lsl #4
    ldr x9, [x0, x5, lsl #3]
    br x7
.p2align 4
3:
    INTERP_ROW_32_RR add
    INTERP_ROW_32_RR sub
    INTERP_ROW_32_RR and
    INTERP_ROW_32_RR orr
    INTERP_ROW_32_RR eor
    ldr x10, [x0, x6, lsl #3]
    mov w10, w10
    str x10, [x0, x5, lsl #3]
    b 4f

    INTERP_ROW_64_RR add
    INTERP_ROW_64_RR sub
    INTERP_ROW_64_RR and
    INTERP_ROW_64_RR orr
    INTERP_ROW_64_RR eor
    ldr x10, [x0, x6, lsl #3]
    mov x10, x10
    str x10, [x0, x5, lsl #3]
    b 4f

    INTERP_ROW_32_RI add
    INTERP_ROW_32_RI sub
    INTERP_ROW_32_RI and
    INTERP_ROW_32_RI orr
    INTERP_ROW_32_RI eor
    ldr w10, [x2]
    mov w10, w10
    str x10, [x0, x5, lsl #3]
    b 4f

    INTERP_ROW_64_RI add
    INTERP_ROW_64_RI sub
    INTERP_ROW_64_RI and
    INTERP_ROW_64_RI orr
    INTERP_ROW_64_RI eor
    ldr x10, [x2]
    mov x10, x10
    str x10, [x0, x5, lsl #3]
    b 4f

    .rept 32
    brk #0
    .endr

4:
    add x2, x2, #8
    subs x3, x3, #1
    b.ne 2b
5:
    ret

.purgem INTERP_ROW_32_RR
.purgem INTERP_ROW_64_RR
.purgem INTERP_ROW_32_RI
.purgem INTERP_ROW_64_RI

// ---------------------------------------------------------------------------
// 2. Expanded 256-entry 16 KiB scalar dispatch table (`aspf_interp_arm64_scalar_run`)
//
// Strict W^X, 100% PIC (`adrp`/`add`, no relocatable jump-table pointers, no
// writable code pages, no `MAP_JIT`), staticlib-safe on macosx and iphoneos.
// No `.subsections_via_symbols` so the 16 KiB table and cold bodies remain contiguous.
//
// Each of the 256 slots is exactly 64 bytes (256 * 64 = 16,384 bytes).
// 248 active scalar handlers + 8 explicit `b Lbail` guard slots (0x0C..0x0F, 0xFC..0xFF).
// Note: AArch64 `ADD (extended register)` limits `UXTW` shift to `0..=4`, so we
// zero-extend the opcode byte via `and w9, w4, #0xFF` and dispatch via
// `add x9, x20, x9, lsl #6; br x9`.
//
// Register convention (x18 Darwin platform reg is NEVER touched; x29 FP intact):
//   x19 = regs (uint64_t[16])
//   x20 = Lscalar_tbl base
//   x21 = tok_ptr (const uint16_t *)
//   x22 = aux_ptr (const uint64_t *)
//   x23 = budget remaining (>= 1 on entry to any op)
//   x24 = links (const aspf_interp_scalar_link_t *, 32 B/entry, may be NULL)
//   x25 = last_bits (uint8_t[16])
//   x26 = cur_slot (bits 31:0) | link_gen (bits 63:32)
//   x27 = cur_op_idx (bits 15:0) | cfg_flags (bits 23:16: bit 16=tso, bit 17=links)
//   x28 = packed x86 flags: pfv[7:0], AF[8], OF[28], CF[29], ZF[30], SF[31]
//   x15 = constant 64 (for 1-insn `strb w15, [x25, x5]`)
//
// Stack frame (160 bytes = 0xA0, 16-byte aligned):
//   [sp, #0..#95]  : saved x29, x30, x19..x28
//   [sp, #96]      : state ptr
//   [sp, #104]     : tokens_base
//   [sp, #112]     : aux_base
//   [sp, #120]     : init_budget
//   [sp, #128]     : tok_len (u32)
//   [sp, #132]     : link_count (u32)
//   [sp, #136]     : links_taken (u32)
//   [sp, #144]     : gs_base (u64)
// ---------------------------------------------------------------------------

.arch_extension rcpc

.set S_EXIT_END,      0
.set S_EXIT_BUDGET,   1
.set S_EXIT_TAKEN,    2
.set S_EXIT_FALL,     3
.set S_EXIT_IND,      4
.set S_EXIT_RET,      5
.set S_EXIT_NULL_MEM, 6
.set S_EXIT_BAIL,     7

.macro SDISPATCH_1
    add  x27, x27, #1
    subs x23, x23, #1
    b.eq Lexit_budget
    ldrh w4, [x21], #2
    and  w9, w4, #0xFF
    add  x9, x20, x9, lsl #6
    br   x9
.endm

.macro SGO_NEXT
    ldrh w4, [x21], #2
    and  w9, w4, #0xFF
    add  x9, x20, x9, lsl #6
    br   x9
.endm

.macro SSLOT_PAD
    .if (. - 99b) > 64
        .error "scalar dispatch slot exceeds 64 bytes"
    .endif
    .if (. - 99b) < 64
        .rept (64 - (. - 99b)) / 4
            nop
        .endr
    .endif
.endm

.macro SSLOT_J lbl
    b \lbl
    .rept 15
        nop
    .endr
.endm

.macro SSLOT_BAIL
    b Lbail
    .rept 15
        nop
    .endr
.endm

// Insert `AF = ((a ^ b ^ res) >> 4) & 1` into bit 8 of `dst_w` (`xor_w` holds `a ^ b`).
.macro S_SET_AF dst_w, xor_w, res_w
    eor  \xor_w, \xor_w, \res_w
    lsr  \xor_w, \xor_w, #4
    bfi  \dst_w, \xor_w, #8, #1
.endm

.macro S_ADD_RR_SLOT r, wr_str
99:
    ubfx w5, w4, #8, #4
    lsr  w6, w4, #12
    ldr  x0, [x19, x5, lsl #3]
    ldr  x1, [x19, x6, lsl #3]
    adds \r\()0, \r\()0, \r\()1
    \wr_str
    strb w15, [x25, x5]
    mrs  x28, nzcv
    bfxil x28, x0, #0, #8
    SDISPATCH_1
    SSLOT_PAD
.endm

.macro S_ADD_RI_SLOT r, wr_str
99:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    ldr  \r\()1, [x22], #8
    adds \r\()0, \r\()0, \r\()1
    \wr_str
    strb w15, [x25, x5]
    mrs  x28, nzcv
    bfxil x28, x0, #0, #8
    SDISPATCH_1
    SSLOT_PAD
.endm

.macro S_AND_RR_SLOT r
99:
    ubfx w5, w4, #8, #4
    lsr  w6, w4, #12
    ldr  x0, [x19, x5, lsl #3]
    ldr  x1, [x19, x6, lsl #3]
    ands \r\()0, \r\()0, \r\()1
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    mrs  x28, nzcv
    bfxil x28, x0, #0, #8
    SDISPATCH_1
    SSLOT_PAD
.endm

.macro S_AND_RI_SLOT r
99:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    ldr  \r\()1, [x22], #8
    ands \r\()0, \r\()0, \r\()1
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    mrs  x28, nzcv
    bfxil x28, x0, #0, #8
    SDISPATCH_1
    SSLOT_PAD
.endm

.macro S_CMP_RR_SLOT r
99:
    ubfx w5, w4, #8, #4
    lsr  w6, w4, #12
    ldr  x0, [x19, x5, lsl #3]
    ldr  x1, [x19, x6, lsl #3]
    subs \r\()0, \r\()0, \r\()1
    mrs  x28, nzcv
    eor  x28, x28, #0x20000000
    bfxil x28, x0, #0, #8
    SDISPATCH_1
    SSLOT_PAD
.endm

.macro S_CMP_RI_SLOT r
99:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    ldr  \r\()1, [x22], #8
    subs \r\()0, \r\()0, \r\()1
    mrs  x28, nzcv
    eor  x28, x28, #0x20000000
    bfxil x28, x0, #0, #8
    SDISPATCH_1
    SSLOT_PAD
.endm

.macro S_TEST_RR_SLOT r
99:
    ubfx w5, w4, #8, #4
    lsr  w6, w4, #12
    ldr  x0, [x19, x5, lsl #3]
    ldr  x1, [x19, x6, lsl #3]
    ands \r\()0, \r\()0, \r\()1
    mrs  x28, nzcv
    bfxil x28, x0, #0, #8
    SDISPATCH_1
    SSLOT_PAD
.endm

.macro S_TEST_RI_SLOT r
99:
    ubfx w5, w4, #8, #4
    ldr  x0, [x19, x5, lsl #3]
    ldr  \r\()1, [x22], #8
    ands \r\()0, \r\()0, \r\()1
    mrs  x28, nzcv
    bfxil x28, x0, #0, #8
    SDISPATCH_1
    SSLOT_PAD
.endm

.macro S_MOV_RM_BD_SLOT ldfn
99:
    ubfx w5, w4, #8, #4
    lsr  w6, w4, #12
    ldr  x10, [x19, x6, lsl #3]
    ldr  x0, [x22], #8
    add  x10, x10, x0
    bl   \ldfn
    str  x1, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
.endm

.macro S_EXT_RR_SLOT ins, r
99:
    ubfx w5, w4, #8, #4
    lsr  w6, w4, #12
    ldr  x0, [x19, x6, lsl #3]
    \ins \r\()0, w0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
.endm

.globl _aspf_interp_arm64_scalar_run
.p2align 4
_aspf_interp_arm64_scalar_run:
    cbz  x0, Lscalar_null_state
    cbz  x1, Lscalar_early_bail
    cbz  x2, Lscalar_early_bail
    cbz  x3, Lscalar_early_bail
    ldr  x9, [x0, #0x00]            // budget
    cbz  x9, Lscalar_zero_budget
    ldr  w10, [x0, #0x20]           // tok_index
    cmp  w10, w6                    // tok_index >= tok_len?
    b.hs Lscalar_early_bail

    sub  sp, sp, #160
    stp  x29, x30, [sp, #0]
    mov  x29, sp
    stp  x19, x20, [sp, #16]
    stp  x21, x22, [sp, #32]
    stp  x23, x24, [sp, #48]
    stp  x25, x26, [sp, #64]
    stp  x27, x28, [sp, #80]

    str  x0, [sp, #96]              // state
    str  x3, [sp, #104]             // tokens_base
    str  x4, [sp, #112]             // aux_base
    str  x9, [sp, #120]             // init_budget
    str  w6, [sp, #128]             // tok_len
    str  w7, [sp, #132]             // link_count
    str  wzr, [sp, #136]            // links_taken = 0
    ldr  x11, [x0, #0x10]           // gs_base
    str  x11, [sp, #144]

    mov  x19, x1                    // regs
    adrp x20, Lscalar_tbl@PAGE
    add  x20, x20, Lscalar_tbl@PAGEOFF
    add  x21, x3, x10, lsl #1       // tok_ptr = tokens + tok_index * 2
    ldr  w11, [x0, #0x24]           // aux_index
    add  x22, x4, x11, lsl #3       // aux_ptr = aux + aux_index * 8
    mov  x23, x9                    // budget
    mov  x24, x5                    // links
    mov  x25, x2                    // last_bits
    ldr  w26, [x0, #0x28]           // cur_slot
    ldr  w11, [x0, #0x30]           // link_gen
    bfi  x26, x11, #32, #32
    ldr  w27, [x0, #0x2C]           // cur_op_idx
    and  x27, x27, #0xFFFF
    ldrb w11, [x0, #0x39]           // cfg_flags
    bfi  x27, x11, #16, #8

    // Pack (pfv, af, of, cf, zf, sf) into x28 (`w11` still holds `cfg_flags`, bit 7 = AF).
    ldrb w28, [x0, #0x3E]
    lsr  w11, w11, #7
    bfi  w28, w11, #8, #1
    ldrb w11, [x0, #0x3D]
    bfi  w28, w11, #28, #1
    ldrb w11, [x0, #0x3A]
    bfi  w28, w11, #29, #1
    ldrb w11, [x0, #0x3B]
    bfi  w28, w11, #30, #1
    ldrb w11, [x0, #0x3C]
    bfi  w28, w11, #31, #1

    mov  w15, #64
    SGO_NEXT

Lscalar_zero_budget:
    str  xzr, [x0, #0x08]
    str  xzr, [x0, #0x18]
    str  wzr, [x0, #0x34]
    mov  w9, #S_EXIT_BUDGET
    strb w9, [x0, #0x38]
    strb wzr, [x0, #0x3F]
    ret

Lscalar_early_bail:
    str  xzr, [x0, #0x08]
    str  xzr, [x0, #0x18]
    str  wzr, [x0, #0x34]
    mov  w9, #S_EXIT_BAIL
    strb w9, [x0, #0x38]
    mov  w9, #0xFF
    strb w9, [x0, #0x3F]
Lscalar_null_state:
    ret

// ===========================================================================
// 256-entry x 64-byte = 16,384-byte (16 KiB) scalar dispatch table
// ===========================================================================
.p2align 6
Lscalar_tbl:
    // --- Group 0: Control / Sentinel / Misc (0x00..0x0F) ---
    SSLOT_J Lexit_end               // 0x00 OP_END
99: SDISPATCH_1                     // 0x01 OP_NOP
    SSLOT_PAD
    SSLOT_J Lop_fall                // 0x02 OP_FALL
    SSLOT_J Lop_jmp_rel             // 0x03 OP_JMP_REL
    SSLOT_J Lop_call_rel            // 0x04 OP_CALL_REL
    SSLOT_J Lop_ret                 // 0x05 OP_RET
    SSLOT_J Lop_ret_imm             // 0x06 OP_RET_IMM
    SSLOT_J Lop_jmp_ind_r           // 0x07 OP_JMP_IND_R
    SSLOT_J Lop_call_ind_r          // 0x08 OP_CALL_IND_R
    SSLOT_J Lop_leave               // 0x09 OP_LEAVE
    SSLOT_J Lop_jmp_ind_m           // 0x0A OP_JMP_IND_M
    SSLOT_J Lop_call_ind_m          // 0x0B OP_CALL_IND_M
    SSLOT_BAIL                      // 0x0C reserved guard
    SSLOT_BAIL                      // 0x0D reserved guard
    SSLOT_BAIL                      // 0x0E reserved guard
    SSLOT_BAIL                      // 0x0F reserved guard

    // --- Group 1: ALU RR 8/16/32/64 (0x10..0x23) ---
    SSLOT_J Lop_add8_rr             // 0x10
    SSLOT_J Lop_sub8_rr             // 0x11
    SSLOT_J Lop_and8_rr             // 0x12
    SSLOT_J Lop_or8_rr              // 0x13
    SSLOT_J Lop_xor8_rr             // 0x14
    SSLOT_J Lop_add16_rr            // 0x15
    SSLOT_J Lop_sub16_rr            // 0x16
    SSLOT_J Lop_and16_rr            // 0x17
    SSLOT_J Lop_or16_rr             // 0x18
    SSLOT_J Lop_xor16_rr            // 0x19
    SSLOT_J Lop_add32_rr            // 0x1A ADD32_RR
    SSLOT_J Lop_sub32_rr            // 0x1B
    S_AND_RR_SLOT w                 // 0x1C AND32_RR (inline)
    SSLOT_J Lop_or32_rr             // 0x1D
    SSLOT_J Lop_xor32_rr            // 0x1E
    SSLOT_J Lop_add64_rr            // 0x1F ADD64_RR
    SSLOT_J Lop_sub64_rr            // 0x20
    S_AND_RR_SLOT x                 // 0x21 AND64_RR (inline)
    SSLOT_J Lop_or64_rr             // 0x22
    SSLOT_J Lop_xor64_rr            // 0x23

    // --- Group 2: ALU RI 8/16/32/64 (0x24..0x37) ---
    SSLOT_J Lop_add8_ri             // 0x24
    SSLOT_J Lop_sub8_ri             // 0x25
    SSLOT_J Lop_and8_ri             // 0x26
    SSLOT_J Lop_or8_ri              // 0x27
    SSLOT_J Lop_xor8_ri             // 0x28
    SSLOT_J Lop_add16_ri            // 0x29
    SSLOT_J Lop_sub16_ri            // 0x2A
    SSLOT_J Lop_and16_ri            // 0x2B
    SSLOT_J Lop_or16_ri             // 0x2C
    SSLOT_J Lop_xor16_ri            // 0x2D
    SSLOT_J Lop_add32_ri            // 0x2E ADD32_RI
    SSLOT_J Lop_sub32_ri            // 0x2F
    S_AND_RI_SLOT w                 // 0x30 AND32_RI (inline)
    SSLOT_J Lop_or32_ri             // 0x31
    SSLOT_J Lop_xor32_ri            // 0x32
    SSLOT_J Lop_add64_ri            // 0x33 ADD64_RI
    SSLOT_J Lop_sub64_ri            // 0x34
    S_AND_RI_SLOT x                 // 0x35 AND64_RI (inline)
    SSLOT_J Lop_or64_ri             // 0x36
    SSLOT_J Lop_xor64_ri            // 0x37

    // --- Group 3: ADC / SBB RR & RI 8/16/32/64 (0x38..0x47) ---
    SSLOT_J Lop_adc8_rr             // 0x38
    SSLOT_J Lop_adc16_rr            // 0x39
    SSLOT_J Lop_adc32_rr            // 0x3A
    SSLOT_J Lop_adc64_rr            // 0x3B
    SSLOT_J Lop_sbb8_rr             // 0x3C
    SSLOT_J Lop_sbb16_rr            // 0x3D
    SSLOT_J Lop_sbb32_rr            // 0x3E
    SSLOT_J Lop_sbb64_rr            // 0x3F
    SSLOT_J Lop_adc8_ri             // 0x40
    SSLOT_J Lop_adc16_ri            // 0x41
    SSLOT_J Lop_adc32_ri            // 0x42
    SSLOT_J Lop_adc64_ri            // 0x43
    SSLOT_J Lop_sbb8_ri             // 0x44
    SSLOT_J Lop_sbb16_ri            // 0x45
    SSLOT_J Lop_sbb32_ri            // 0x46
    SSLOT_J Lop_sbb64_ri            // 0x47

    // --- Group 4: Unary INC / DEC / NEG / NOT 8/16/32/64 (0x48..0x57) ---
    SSLOT_J Lop_inc8_r              // 0x48
    SSLOT_J Lop_inc16_r             // 0x49
    SSLOT_J Lop_inc32_r             // 0x4A
    SSLOT_J Lop_inc64_r             // 0x4B
    SSLOT_J Lop_dec8_r              // 0x4C
    SSLOT_J Lop_dec16_r             // 0x4D
    SSLOT_J Lop_dec32_r             // 0x4E
    SSLOT_J Lop_dec64_r             // 0x4F
    SSLOT_J Lop_neg8_r              // 0x50
    SSLOT_J Lop_neg16_r             // 0x51
    SSLOT_J Lop_neg32_r             // 0x52
    SSLOT_J Lop_neg64_r             // 0x53
    SSLOT_J Lop_not8_r              // 0x54
    SSLOT_J Lop_not16_r             // 0x55
99: ubfx w5, w4, #8, #4             // 0x56 NOT32_R (inline)
    ldr  x0, [x19, x5, lsl #3]
    mvn  w0, w0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
99: ubfx w5, w4, #8, #4             // 0x57 NOT64_R (inline)
    ldr  x0, [x19, x5, lsl #3]
    mvn  x0, x0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD

    // --- Group 5: CMP & TEST RR / RI / RM 8/16/32/64 (0x58..0x6F) ---
    SSLOT_J Lop_cmp8_rr             // 0x58
    SSLOT_J Lop_cmp16_rr            // 0x59
    SSLOT_J Lop_cmp32_rr            // 0x5A CMP32_RR
    SSLOT_J Lop_cmp64_rr            // 0x5B CMP64_RR
    SSLOT_J Lop_cmp8_ri             // 0x5C
    SSLOT_J Lop_cmp16_ri            // 0x5D
    SSLOT_J Lop_cmp32_ri            // 0x5E CMP32_RI
    SSLOT_J Lop_cmp64_ri            // 0x5F CMP64_RI
    SSLOT_J Lop_test8_rr            // 0x60
    SSLOT_J Lop_test16_rr           // 0x61
    S_TEST_RR_SLOT w                // 0x62 TEST32_RR (inline)
    S_TEST_RR_SLOT x                // 0x63 TEST64_RR (inline)
    SSLOT_J Lop_test8_ri            // 0x64
    SSLOT_J Lop_test16_ri           // 0x65
    S_TEST_RI_SLOT w                // 0x66 TEST32_RI (inline)
    S_TEST_RI_SLOT x                // 0x67 TEST64_RI (inline)
    SSLOT_J Lop_cmp8_rm             // 0x68
    SSLOT_J Lop_cmp16_rm            // 0x69
    SSLOT_J Lop_cmp32_rm            // 0x6A
    SSLOT_J Lop_cmp64_rm            // 0x6B
    SSLOT_J Lop_test8_rm            // 0x6C
    SSLOT_J Lop_test16_rm           // 0x6D
    SSLOT_J Lop_test32_rm           // 0x6E
    SSLOT_J Lop_test64_rm           // 0x6F

    // --- Group 6: MOV / PUSH / POP / LEA (0x70..0x8F) ---
    SSLOT_J Lop_mov8_rr             // 0x70
    SSLOT_J Lop_mov16_rr            // 0x71
99: ubfx w5, w4, #8, #4             // 0x72 MOV32_RR (inline)
    lsr  w6, w4, #12
    ldr  x0, [x19, x6, lsl #3]
    mov  w0, w0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
99: ubfx w5, w4, #8, #4             // 0x73 MOV64_RR (inline)
    lsr  w6, w4, #12
    ldr  x0, [x19, x6, lsl #3]
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
    SSLOT_J Lop_mov8_ri             // 0x74
    SSLOT_J Lop_mov16_ri            // 0x75
99: ubfx w5, w4, #8, #4             // 0x76 MOV32_RI (inline)
    ldr  w0, [x22], #8
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
99: ubfx w5, w4, #8, #4             // 0x77 MOV64_RI (inline)
    ldr  x0, [x22], #8
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
    SSLOT_J Lop_mov8_rm             // 0x78
    SSLOT_J Lop_mov16_rm            // 0x79
    S_MOV_RM_BD_SLOT Lld32 // 0x7A
    S_MOV_RM_BD_SLOT Lld64 // 0x7B
    SSLOT_J Lop_mov8_mr             // 0x7C
    SSLOT_J Lop_mov16_mr            // 0x7D
    SSLOT_J Lop_mov32_mr            // 0x7E
    SSLOT_J Lop_mov64_mr            // 0x7F
    SSLOT_J Lop_mov8_mi             // 0x80
    SSLOT_J Lop_mov16_mi            // 0x81
    SSLOT_J Lop_mov32_mi            // 0x82
    SSLOT_J Lop_mov64_mi            // 0x83
    SSLOT_J Lop_mov8_rm_abs         // 0x84
    SSLOT_J Lop_mov16_rm_abs        // 0x85
    SSLOT_J Lop_mov32_rm_abs        // 0x86
    SSLOT_J Lop_mov64_rm_abs        // 0x87
    SSLOT_J Lop_push64_r            // 0x88
    SSLOT_J Lop_push64_i            // 0x89
    SSLOT_J Lop_pop64_r             // 0x8A
99: ubfx w5, w4, #8, #4             // 0x8B LEA32_BD (inline)
    lsr  w6, w4, #12
    ldr  x0, [x19, x6, lsl #3]
    ldr  x1, [x22], #8
    add  w0, w0, w1
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
99: ubfx w5, w4, #8, #4             // 0x8C LEA64_BD (inline)
    lsr  w6, w4, #12
    ldr  x0, [x19, x6, lsl #3]
    ldr  x1, [x22], #8
    add  x0, x0, x1
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
    SSLOT_J Lop_lea32_sib           // 0x8D
    SSLOT_J Lop_lea64_sib           // 0x8E
    SSLOT_J Lop_lea16_sib           // 0x8F

    // --- Group 7: MOVZX / MOVSX / MOVSXD (0x90..0x9F) ---
    SSLOT_J Lop_movzx16_r8          // 0x90
    S_EXT_RR_SLOT uxtb, w           // 0x91 MOVZX32_R8 (inline, covers r64)
    S_EXT_RR_SLOT uxth, w           // 0x92 MOVZX32_R16 (inline, covers r64)
    SSLOT_J Lop_movsx16_r8          // 0x93
    S_EXT_RR_SLOT sxtb, w           // 0x94 MOVSX32_R8 (inline)
    S_EXT_RR_SLOT sxtb, x           // 0x95 MOVSX64_R8 (inline)
    S_EXT_RR_SLOT sxth, w           // 0x96 MOVSX32_R16 (inline)
    S_EXT_RR_SLOT sxth, x           // 0x97 MOVSX64_R16 (inline)
    S_EXT_RR_SLOT sxtw, x           // 0x98 MOVSXD64_R32 (inline)
    SSLOT_J Lop_movzx16_m8          // 0x99
    S_MOV_RM_BD_SLOT Lld8 // 0x9A
    S_MOV_RM_BD_SLOT Lld16 // 0x9B
    SSLOT_J Lop_movsx16_m8          // 0x9C
    SSLOT_J Lop_movsx32_m8          // 0x9D
    SSLOT_J Lop_movsx64_m8          // 0x9E
    SSLOT_J Lop_movsx32_m16         // 0x9F

    // --- Group 8: Shifts SHL / SHR / SAR RI & RC 8/16/32/64 (0xA0..0xB7) ---
    SSLOT_J Lop_shl8_ri             // 0xA0
    SSLOT_J Lop_shl16_ri            // 0xA1
    SSLOT_J Lop_shl32_ri            // 0xA2
    SSLOT_J Lop_shl64_ri            // 0xA3
    SSLOT_J Lop_shr8_ri             // 0xA4
    SSLOT_J Lop_shr16_ri            // 0xA5
    SSLOT_J Lop_shr32_ri            // 0xA6
    SSLOT_J Lop_shr64_ri            // 0xA7
    SSLOT_J Lop_sar8_ri             // 0xA8
    SSLOT_J Lop_sar16_ri            // 0xA9
    SSLOT_J Lop_sar32_ri            // 0xAA
    SSLOT_J Lop_sar64_ri            // 0xAB
    SSLOT_J Lop_shl8_rc             // 0xAC
    SSLOT_J Lop_shl16_rc            // 0xAD
    SSLOT_J Lop_shl32_rc            // 0xAE
    SSLOT_J Lop_shl64_rc            // 0xAF
    SSLOT_J Lop_shr8_rc             // 0xB0
    SSLOT_J Lop_shr16_rc            // 0xB1
    SSLOT_J Lop_shr32_rc            // 0xB2
    SSLOT_J Lop_shr64_rc            // 0xB3
    SSLOT_J Lop_sar8_rc             // 0xB4
    SSLOT_J Lop_sar16_rc            // 0xB5
    SSLOT_J Lop_sar32_rc            // 0xB6
    SSLOT_J Lop_sar64_rc            // 0xB7

    // --- Group 9: IMUL / MOVSX64_M16,M32 / XCHG / BSWAP / MOV_MR_ABS (0xB8..0xC7) ---
    SSLOT_J Lop_imul16_rr           // 0xB8
    SSLOT_J Lop_imul32_rr           // 0xB9
    SSLOT_J Lop_imul64_rr           // 0xBA
    SSLOT_J Lop_imul16_rri          // 0xBB
    SSLOT_J Lop_imul32_rri          // 0xBC
    SSLOT_J Lop_imul64_rri          // 0xBD
    SSLOT_J Lop_movsx64_m16         // 0xBE
    SSLOT_J Lop_movsxd64_m32        // 0xBF
    SSLOT_J Lop_xchg8_rr            // 0xC0
    SSLOT_J Lop_xchg16_rr           // 0xC1
    SSLOT_J Lop_xchg32_rr           // 0xC2
    SSLOT_J Lop_xchg64_rr           // 0xC3
99: ubfx w5, w4, #8, #4             // 0xC4 BSWAP32_R (inline)
    ldr  x0, [x19, x5, lsl #3]
    rev  w0, w0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
99: ubfx w5, w4, #8, #4             // 0xC5 BSWAP64_R (inline)
    ldr  x0, [x19, x5, lsl #3]
    rev  x0, x0
    str  x0, [x19, x5, lsl #3]
    strb w15, [x25, x5]
    SDISPATCH_1
    SSLOT_PAD
    SSLOT_J Lop_mov32_mr_abs        // 0xC6
    SSLOT_J Lop_mov64_mr_abs        // 0xC7

    // --- Group 10: CMOVcc / SETcc / Jcc / ALU RM & MR / SEXT_ACC (0xC8..0xDF) ---
    SSLOT_J Lop_cmov16_rr           // 0xC8
    SSLOT_J Lop_cmov32_rr           // 0xC9
    SSLOT_J Lop_cmov64_rr           // 0xCA
    SSLOT_J Lop_setcc_r             // 0xCB
    SSLOT_J Lop_jcc_cc              // 0xCC
    SSLOT_J Lop_add32_rm            // 0xCD
    SSLOT_J Lop_add64_rm            // 0xCE
    SSLOT_J Lop_sub32_rm            // 0xCF
    SSLOT_J Lop_sub64_rm            // 0xD0
    SSLOT_J Lop_and32_rm            // 0xD1
    SSLOT_J Lop_and64_rm            // 0xD2
    SSLOT_J Lop_or32_rm             // 0xD3
    SSLOT_J Lop_or64_rm             // 0xD4
    SSLOT_J Lop_xor32_rm            // 0xD5
    SSLOT_J Lop_xor64_rm            // 0xD6
    SSLOT_J Lop_add32_mr            // 0xD7
    SSLOT_J Lop_add64_mr            // 0xD8
    SSLOT_J Lop_sub32_mr            // 0xD9
    SSLOT_J Lop_sub64_mr            // 0xDA
    SSLOT_J Lop_add8_rm             // 0xDB
    SSLOT_J Lop_add16_rm            // 0xDC
    SSLOT_J Lop_sub8_rm             // 0xDD
    SSLOT_J Lop_sub16_rm            // 0xDE
    SSLOT_J Lop_sext_acc            // 0xDF

    // --- Group 11: Fused CMP/TEST+Jcc, Byte-Load Tails, SIB MOV, Guards (0xE0..0xFF) ---
    SSLOT_J Lop_cmp8_rr_jcc         // 0xE0
    SSLOT_J Lop_cmp16_rr_jcc        // 0xE1
    SSLOT_J Lop_cmp32_rr_jcc        // 0xE2
    SSLOT_J Lop_cmp64_rr_jcc        // 0xE3
    SSLOT_J Lop_cmp8_ri_jcc         // 0xE4
    SSLOT_J Lop_cmp16_ri_jcc        // 0xE5
    SSLOT_J Lop_cmp32_ri_jcc        // 0xE6
    SSLOT_J Lop_cmp64_ri_jcc        // 0xE7
    SSLOT_J Lop_test8_rr_jcc        // 0xE8
    SSLOT_J Lop_test16_rr_jcc       // 0xE9
    SSLOT_J Lop_test32_rr_jcc       // 0xEA
    SSLOT_J Lop_test64_rr_jcc       // 0xEB
    SSLOT_J Lop_test8_ri_jcc        // 0xEC
    SSLOT_J Lop_test16_ri_jcc       // 0xED
    SSLOT_J Lop_test32_ri_jcc       // 0xEE
    SSLOT_J Lop_test64_ri_jcc       // 0xEF
    SSLOT_J Lop_cmp8_rm_jcc         // 0xF0
    SSLOT_J Lop_cmp16_rm_jcc        // 0xF1
    SSLOT_J Lop_cmp32_rm_jcc        // 0xF2
    SSLOT_J Lop_cmp64_rm_jcc        // 0xF3
    SSLOT_J Lop_ld_m8_sx64_test_jcc // 0xF4
    SSLOT_J Lop_ld_m8_sx32_test_jcc // 0xF5
    SSLOT_J Lop_ld_m8_zx_test8_jcc  // 0xF6
    SSLOT_J Lop_ld_m8_zx_test32_jcc // 0xF7
    SSLOT_J Lop_ld_m8_test8_jcc     // 0xF8
    SSLOT_J Lop_ld_m8_cmp_ri_jcc    // 0xF9
    SSLOT_J Lop_mov_rm_sib          // 0xFA
    SSLOT_J Lop_mov_mr_sib          // 0xFB
    SSLOT_BAIL                      // 0xFC reserved guard
    SSLOT_BAIL                      // 0xFD reserved guard
    SSLOT_BAIL                      // 0xFE reserved guard
    SSLOT_BAIL                      // 0xFF reserved guard
Lscalar_tbl_end:

.if (Lscalar_tbl_end - Lscalar_tbl) != (256 * 64)
    .error "scalar dispatch table must be exactly 16384 bytes (256 * 64)"
.endif

// ===========================================================================
// Shared internal helpers (leaf w.r.t. external calls; x30 is saved on stack)
// ===========================================================================

// TSO-aware guest loads: input x10=addr, output x1=value (zero-ext). Clobbers x11, NZCV.
.macro DEF_LD name, plain, acq, amask
\name:
    cbz  x10, Lexit_null_mem
    tbz  x27, #16, 1f
.if \amask != 0
    tst  x10, #\amask
    b.ne 2f
.endif
    \acq
    ret
.if \amask != 0
2:  \plain
    dmb  ishld
    ret
.endif
1:  \plain
    ret
.endm

// TSO-aware guest stores: input x10=addr, x1=value. Clobbers x11, NZCV.
.macro DEF_ST name, plain, rel, amask
\name:
    cbz  x10, Lexit_null_mem
    tbz  x27, #16, 1f
.if \amask != 0
    tst  x10, #\amask
    b.ne 2f
.endif
    \rel
    ret
.if \amask != 0
2:  dmb  ish
    \plain
    ret
.endif
1:  \plain
    ret
.endm

DEF_LD Lld8,  "ldrb w1, [x10]", "ldaprb w1, [x10]", 0
DEF_LD Lld16, "ldrh w1, [x10]", "ldaprh w1, [x10]", 1
DEF_LD Lld32, "ldr  w1, [x10]", "ldapr  w1, [x10]", 3
DEF_LD Lld64, "ldr  x1, [x10]", "ldapr  x1, [x10]", 7

DEF_ST Lst8,  "strb w1, [x10]", "stlrb  w1, [x10]", 0
DEF_ST Lst16, "strh w1, [x10]", "stlrh  w1, [x10]", 1
DEF_ST Lst32, "str  w1, [x10]", "stlr   w1, [x10]", 3
DEF_ST Lst64, "str  x1, [x10]", "stlr   x1, [x10]", 7

// Store low 8/16 bits of w0 into gpr[x5] and update last_bits[x5]. Clobbers x10, w11.
Lst_r8:
    add  x10, x19, x5, lsl #3
    strb w0, [x10]
    mov  w11, #8
    strb w11, [x25, x5]
    ret

Lst_r16:
    add  x10, x19, x5, lsl #3
    strh w0, [x10]
    mov  w11, #16
    strb w11, [x25, x5]
    ret

// Compute SIB EA from w6=base, w7=tok2, [x22]++=disp -> x10. Clobbers x0, x11, w12.
// tok2: idx[3:0] | scale[5:4] | has_base[6] | has_idx[7] | addr32[8] | gs[9] | wc[11:10]
Lsib_ea:
    ldr  x10, [x22], #8
    tbz  w7, #6, 1f
    ldr  x0, [x19, x6, lsl #3]
    add  x10, x10, x0
1:  tbz  w7, #7, 2f
    and  w11, w7, #15
    ubfx w12, w7, #4, #2
    ldr  x0, [x19, x11, lsl #3]
    lsl  x0, x0, x12
    add  x10, x10, x0
2:  tbz  w7, #8, 3f
    mov  w10, w10
3:  tbz  w7, #9, 4f
    ldr  x0, [sp, #144]
    add  x10, x10, x0
4:  ret

// Evaluate x86 cc nibble w0 (0..15) against x28 -> w0 (0/1). Clobbers w1, w2.
Leval_cc:
    and  w1, w0, #1
    and  w2, w0, #0xE
    cmp  w2, #4
    b.eq 12f
    cbz  w2, 10f
    cmp  w2, #2
    b.eq 11f
    cmp  w2, #6
    b.eq 13f
    cmp  w2, #8
    b.eq 14f
    cmp  w2, #10
    b.eq 15f
    cmp  w2, #12
    b.eq 16f
    lsr  w0, w28, #31
    eor  w0, w0, w28, lsr #28
    orr  w0, w0, w28, lsr #30
    b    17f
10: lsr  w0, w28, #28
    b    17f
11: lsr  w0, w28, #29
    b    17f
12: lsr  w0, w28, #30
    b    17f
13: lsr  w0, w28, #29
    orr  w0, w0, w28, lsr #30
    b    17f
14: lsr  w0, w28, #31
    b    17f
15: and  w0, w28, #0xFF
    eor  w0, w0, w0, lsr #4
    eor  w0, w0, w0, lsr #2
    eor  w0, w0, w0, lsr #1
    eor  w0, w0, #1
    b    17f
16: lsr  w0, w28, #31
    eor  w0, w0, w28, lsr #28
17: eor  w0, w0, w1
    and  w0, w0, #1
    ret

#include "interp_arm64_ops.h"
#include "interp_arm64_fused.h"

// ===========================================================================
// Epilogue exits
// ===========================================================================
Lexit_end:
    mov  w13, #S_EXIT_END
    mov x12, #0
    mov w14, #0
    b Lexit_common
Lexit_budget:
    mov  w13, #S_EXIT_BUDGET
    mov x12, #0
    mov w14, #0
    b Lexit_common
Lexit_taken:
    mov  w13, #S_EXIT_TAKEN
    mov w14, #0
    b Lexit_common
Lexit_fall:
    mov  w13, #S_EXIT_FALL
    mov x12, #0
    mov w14, #0
    b Lexit_common
Lexit_ind:
    mov  w13, #S_EXIT_IND
    mov w14, #0
    b Lexit_common
Lexit_ret:
    mov  w13, #S_EXIT_RET
    mov w14, #0
    b Lexit_common
Lexit_null_mem:
    mov  w13, #S_EXIT_NULL_MEM
    mov x12, #0
    and w14, w4, #0xFF
    b Lexit_common
Lbail:
    mov  w13, #S_EXIT_BAIL
    mov x12, #0
    and w14, w4, #0xFF

Lexit_common:
    ldr  x0, [sp, #96]
    str  x23, [x0, #0x00]           // budget remaining
    ldr  x9, [sp, #120]
    sub  x9, x9, x23
    str  x9, [x0, #0x08]            // steps = init_budget - budget
    str  x12, [x0, #0x18]           // next_rip
    ldr  x9, [sp, #104]
    sub  x9, x21, x9
    lsr  x9, x9, #1
    str  w9, [x0, #0x20]            // tok_index
    ldr  x9, [sp, #112]
    sub  x9, x22, x9
    lsr  x9, x9, #3
    str  w9, [x0, #0x24]            // aux_index
    str  w26, [x0, #0x28]           // cur_slot
    and  w9, w27, #0xFFFF
    str  w9, [x0, #0x2C]            // cur_op_idx
    ldr  w9, [sp, #136]
    str  w9, [x0, #0x34]            // links_taken
    strb w13, [x0, #0x38]           // exit_kind
    strb w14, [x0, #0x3F]           // exit_op

    // Unpack x28 back into (cf, zf, sf, of, pfv) and `cfg_flags` bit 7 (AF).
    strb w28, [x0, #0x3E]
    ldrb w9, [x0, #0x39]
    ubfx w10, w28, #8, #1
    bfi  w9, w10, #7, #1
    strb w9, [x0, #0x39]
    ubfx w9, w28, #28, #1
    strb w9, [x0, #0x3D]
    ubfx w9, w28, #29, #1
    strb w9, [x0, #0x3A]
    ubfx w9, w28, #30, #1
    strb w9, [x0, #0x3B]
    ubfx w9, w28, #31, #1
    strb w9, [x0, #0x3C]

    ldp  x27, x28, [sp, #80]
    ldp  x25, x26, [sp, #64]
    ldp  x23, x24, [sp, #48]
    ldp  x21, x22, [sp, #32]
    ldp  x19, x20, [sp, #16]
    ldp  x29, x30, [sp, #0]
    add  sp, sp, #160
    ret

#endif
