#if defined(__aarch64__) && defined(__APPLE__)

.text

// ---------------------------------------------------------------------------
// Static ARM64 threaded interpreter (`PORT_INTERP_ARM64`)
//
// Zero executable allocation, zero `MAP_JIT`, zero writable code pages:
// lives entirely in `__TEXT,__text`.
//
// Prototype:
//   void aspf_interp_arm64_run(
//       uint64_t       *regs,    // x0: 16 guest GPRs (8-byte aligned)
//       const uint16_t *tokens,  // x1: certified u16 token stream
//       const uint64_t *imms,    // x2: matching 64-bit immediates (8 B stride)
//       size_t          count    // x3: number of tokens to execute
//   );
//
// Token encoding:
//   bits  3:0  -> dst (0..15)
//   bits  7:4  -> src (0..15)
//   bits 12:8  -> handler id (0..23):
//                   0..5   : RR32 (add, sub, and, orr, eor, mov)
//                   6..11  : RR64 (add, sub, and, orr, eor, mov)
//                   12..17 : RI32 (add, sub, and, orr, eor, mov)
//                   18..23 : RI64 (add, sub, and, orr, eor, mov)
//                   24..31 : reserved guard rows (`brk #0`)
//
// Dispatch table layout (512 bytes exact):
//   24 handler rows x 4 fixed-width A64 instructions (384 bytes)
// + 32 `brk #0` guard instructions = 8 guard rows    (128 bytes)
// = 512 bytes total.
//
// Caller-saved registers only (x0..x7, x9..x11); no stack frame required.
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
    // Group 0: RR32 (ids 0..5) — W-register ops zero-extend into x10.
    INTERP_ROW_32_RR add
    INTERP_ROW_32_RR sub
    INTERP_ROW_32_RR and
    INTERP_ROW_32_RR orr
    INTERP_ROW_32_RR eor
    ldr x10, [x0, x6, lsl #3]
    mov w10, w10
    str x10, [x0, x5, lsl #3]
    b 4f

    // Group 1: RR64 (ids 6..11).
    INTERP_ROW_64_RR add
    INTERP_ROW_64_RR sub
    INTERP_ROW_64_RR and
    INTERP_ROW_64_RR orr
    INTERP_ROW_64_RR eor
    ldr x10, [x0, x6, lsl #3]
    mov x10, x10
    str x10, [x0, x5, lsl #3]
    b 4f

    // Group 2: RI32 (ids 12..17) — W-register ops zero-extend into x10.
    INTERP_ROW_32_RI add
    INTERP_ROW_32_RI sub
    INTERP_ROW_32_RI and
    INTERP_ROW_32_RI orr
    INTERP_ROW_32_RI eor
    ldr w10, [x2]
    mov w10, w10
    str x10, [x0, x5, lsl #3]
    b 4f

    // Group 3: RI64 (ids 18..23).
    INTERP_ROW_64_RI add
    INTERP_ROW_64_RI sub
    INTERP_ROW_64_RI and
    INTERP_ROW_64_RI orr
    INTERP_ROW_64_RI eor
    ldr x10, [x2]
    mov x10, x10
    str x10, [x0, x5, lsl #3]
    b 4f

    // Guard rows (ids 24..31): 32 `brk #0` instructions (128 bytes) so even a
    // corrupt 5-bit selector traps strictly inside this function.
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

#endif
