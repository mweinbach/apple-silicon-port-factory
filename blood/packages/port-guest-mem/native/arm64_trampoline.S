#if defined(__aarch64__) && defined(__APPLE__)

.text

// ---------------------------------------------------------------------------
// Counter, FPCR, rounding, and barrier primitives
// ---------------------------------------------------------------------------
.globl _aspf_asm_cntvct
.p2align 2
_aspf_asm_cntvct:
    mrs x0, cntvct_el0
    ret

.globl _aspf_asm_cntvct_ordered
.p2align 2
_aspf_asm_cntvct_ordered:
    dsb ishld
    b _aspf_asm_cntvctss

// Self-synchronized virtual counter (CNTVCTSS_EL0 = S3_3_C14_C0_6) when
// FEAT_ECV is cached, falling back to `isb; mrs x0, cntvct_el0` otherwise.
// `_aspf_cpu_ecv_state`: 0 = unprobed, 1 = absent, 2 = present.
.globl _aspf_asm_cntvctss
.p2align 2
_aspf_asm_cntvctss:
    adrp x9, _aspf_cpu_ecv_state@PAGE
    add x9, x9, _aspf_cpu_ecv_state@PAGEOFF
    ldr w9, [x9]
    cmp w9, #2
    b.ne 1f
    mrs x0, S3_3_C14_C0_6
    ret
1:
    cbz w9, 2f
3:
    isb
    mrs x0, cntvct_el0
    ret
2:
    stp x29, x30, [sp, #-16]!
    mov x29, sp
    bl _aspf_cpu_features
    ldp x29, x30, [sp], #16
    tst w0, #2
    b.eq 3b
    mrs x0, S3_3_C14_C0_6
    ret

.globl _aspf_asm_cntfrq
.p2align 2
_aspf_asm_cntfrq:
    mrs x0, cntfrq_el0
    ret

.globl _aspf_asm_read_fpcr
.p2align 2
_aspf_asm_read_fpcr:
    mrs x0, fpcr
    ret

.globl _aspf_asm_write_fpcr
.p2align 2
_aspf_asm_write_fpcr:
    msr fpcr, x0
    ret

.globl _aspf_asm_frinti_f64
.p2align 2
_aspf_asm_frinti_f64:
    frinti d0, d0
    ret

.globl _aspf_asm_dsb_isb
.p2align 2
_aspf_asm_dsb_isb:
    dsb ish
    isb
    ret

// ---------------------------------------------------------------------------
// Non-"returns-twice" callee-saved host anchor (x19..x28, fp, lr, sp, d8..d15)
// ---------------------------------------------------------------------------
.globl _aspf_asm_anchor_enter
.p2align 2
_aspf_asm_anchor_enter:
    // x0 = anchor, x1 = f, x2 = arg
    stp x19, x20, [x0, #0]
    stp x21, x22, [x0, #16]
    stp x23, x24, [x0, #32]
    stp x25, x26, [x0, #48]
    stp x27, x28, [x0, #64]
    stp x29, x30, [x0, #80]
    mov x9, sp
    str x9, [x0, #96]
    stp d8, d9, [x0, #104]
    stp d10, d11, [x0, #120]
    stp d12, d13, [x0, #136]
    stp d14, d15, [x0, #152]
    stp x29, x30, [sp, #-16]!
    mov x29, sp
    adrp x9, _aspf_asm_asan_inited@PAGE
    add x9, x9, _aspf_asm_asan_inited@PAGEOFF
    ldar w9, [x9]
    cbnz w9, 1f
    stp x1, x2, [sp, #-16]!
    bl _aspf_asm_asan_init
    ldp x1, x2, [sp], #16
1:
    mov x0, x2
    blr x1
    ldp x29, x30, [sp], #16
    mov x0, #0
    ret

.globl _aspf_asm_anchor_jump
.p2align 2
_aspf_asm_anchor_jump:
    // x0 = anchor, x1 = value (0 normalized to 1)
    cbnz x1, 1f
    mov x1, #1
1:
    // Unpoison abandoned ASan stack frames before restoring the anchor SP.
    // Resolved once in anchor_enter (0 when running without AddressSanitizer).
    adrp x9, _aspf_asm_asan_no_return_ptr@PAGE
    add x9, x9, _aspf_asm_asan_no_return_ptr@PAGEOFF
    ldar x9, [x9]
    cbz x9, 2f
    // x19/x20/x29 are overwritten from the anchor immediately afterward; preserve
    // (anchor, value) in x19/x20 and establish a clean zero-terminated frame record
    // in case the caller clobbered x29 before jumping.
    mov x19, x0
    mov x20, x1
    stp xzr, xzr, [sp, #-16]!
    mov x29, sp
    blr x9
    add sp, sp, #16
    mov x0, x19
    mov x1, x20
2:
    ldp x19, x20, [x0, #0]
    ldp x21, x22, [x0, #16]
    ldp x23, x24, [x0, #32]
    ldp x25, x26, [x0, #48]
    ldp x27, x28, [x0, #64]
    ldp x29, x30, [x0, #80]
    ldr x9, [x0, #96]
    mov sp, x9
    ldp d8, d9, [x0, #104]
    ldp d10, d11, [x0, #120]
    ldp d12, d13, [x0, #136]
    ldp d14, d15, [x0, #152]
    mov x0, x1
    ret

// ---------------------------------------------------------------------------
// Outbound fenced and plain calls using aspf_call_frame_t
//   +0x00 gpr[8], +0x40 xmm[8] (q0..q3), +0x80 stack_args[8]
// ---------------------------------------------------------------------------
.globl _aspf_asm_call_fenced
.p2align 2
_aspf_asm_call_fenced:
    // x0 = host_fn, x1 = frame
    sub sp, sp, #0xF0
    stp x29, x30, [sp, #0xE0]
    add x29, sp, #0xE0
    str x1, [sp, #0x40]
    stp x19, x20, [sp, #0x50]
    stp x21, x22, [sp, #0x60]
    stp x23, x24, [sp, #0x70]
    stp x25, x26, [sp, #0x80]
    stp x27, x28, [sp, #0x90]
    stp d8, d9, [sp, #0xA0]
    stp d10, d11, [sp, #0xB0]
    stp d12, d13, [sp, #0xC0]
    stp d14, d15, [sp, #0xD0]
    mov x16, x0
    mov x17, x1
    ldp x9, x10, [x17, #0x80]
    stp x9, x10, [sp, #0x00]
    ldp x9, x10, [x17, #0x90]
    stp x9, x10, [sp, #0x10]
    ldp x9, x10, [x17, #0xA0]
    stp x9, x10, [sp, #0x20]
    ldp x9, x10, [x17, #0xB0]
    stp x9, x10, [sp, #0x30]
    ldp q0, q1, [x17, #0x40]
    ldp q2, q3, [x17, #0x60]
    ldp x0, x1, [x17, #0x00]
    ldp x2, x3, [x17, #0x10]
    ldp x4, x5, [x17, #0x20]
    ldp x6, x7, [x17, #0x30]
    blr x16
    ldr x9, [sp, #0x40]
    str x0, [x9, #0x00]
    str q0, [x9, #0x40]
    ldp x19, x20, [sp, #0x50]
    ldp x21, x22, [sp, #0x60]
    ldp x23, x24, [sp, #0x70]
    ldp x25, x26, [sp, #0x80]
    ldp x27, x28, [sp, #0x90]
    ldp d8, d9, [sp, #0xA0]
    ldp d10, d11, [sp, #0xB0]
    ldp d12, d13, [sp, #0xC0]
    ldp d14, d15, [sp, #0xD0]
    ldp x29, x30, [sp, #0xE0]
    add sp, sp, #0xF0
    ret

.globl _aspf_asm_call_plain
.p2align 2
_aspf_asm_call_plain:
    // x0 = host_fn, x1 = frame, w2 = with_stack
    cbnz w2, 1f
    sub sp, sp, #0x20
    stp x29, x30, [sp, #0x10]
    add x29, sp, #0x10
    str x1, [sp, #0x00]
    mov x16, x0
    mov x17, x1
    ldp q0, q1, [x17, #0x40]
    ldp q2, q3, [x17, #0x60]
    ldp x0, x1, [x17, #0x00]
    ldp x2, x3, [x17, #0x10]
    ldp x4, x5, [x17, #0x20]
    ldp x6, x7, [x17, #0x30]
    blr x16
    ldr x9, [sp, #0x00]
    str x0, [x9, #0x00]
    str q0, [x9, #0x40]
    ldp x29, x30, [sp, #0x10]
    add sp, sp, #0x20
    ret
1:
    sub sp, sp, #0x60
    stp x29, x30, [sp, #0x50]
    add x29, sp, #0x50
    str x1, [sp, #0x40]
    mov x16, x0
    mov x17, x1
    ldp x9, x10, [x17, #0x80]
    stp x9, x10, [sp, #0x00]
    ldp x9, x10, [x17, #0x90]
    stp x9, x10, [sp, #0x10]
    ldp x9, x10, [x17, #0xA0]
    stp x9, x10, [sp, #0x20]
    ldp x9, x10, [x17, #0xB0]
    stp x9, x10, [sp, #0x30]
    ldp q0, q1, [x17, #0x40]
    ldp q2, q3, [x17, #0x60]
    ldp x0, x1, [x17, #0x00]
    ldp x2, x3, [x17, #0x10]
    ldp x4, x5, [x17, #0x20]
    ldp x6, x7, [x17, #0x30]
    blr x16
    ldr x9, [sp, #0x40]
    str x0, [x9, #0x00]
    str q0, [x9, #0x40]
    ldp x29, x30, [sp, #0x50]
    add sp, sp, #0x60
    ret

// ---------------------------------------------------------------------------
// Thin tail-branch JIT/AOT block entry (no frame, 3 instructions)
//   x0 = code_addr, x1 = cpu_addr -> x0 = block return value.
//   Callee contract: AAPCS64-clean (x86-jit / x86-jit-ext save/restore x27/x28
//   and leave x18, x19..x26, x29, x30, and d8..d15 untouched).
// ---------------------------------------------------------------------------
.globl _aspf_asm_call_jit
.p2align 2
_aspf_asm_call_jit:
    mov x16, x0
    mov x0, x1
    br x16

// ---------------------------------------------------------------------------
// Inbound bridge trampoline (target VA arrives in x16)
// ---------------------------------------------------------------------------
.globl _aspf_asm_bridge_trampoline
.private_extern _aspf_asm_bridge_trampoline
.p2align 2
_aspf_asm_bridge_trampoline:
    sub sp, sp, #0xD0
    stp x29, x30, [sp, #0xC0]
    add x29, sp, #0xC0
    stp x0, x1, [sp, #0x00]
    stp x2, x3, [sp, #0x10]
    stp x4, x5, [sp, #0x20]
    stp x6, x7, [sp, #0x30]
    stp q0, q1, [sp, #0x40]
    stp q2, q3, [sp, #0x60]
    stp xzr, xzr, [sp, #0x80]
    stp xzr, xzr, [sp, #0x90]
    stp xzr, xzr, [sp, #0xA0]
    stp xzr, xzr, [sp, #0xB0]
    adrp x9, _aspf_bridge_dispatch_ptr@PAGE
    add x9, x9, _aspf_bridge_dispatch_ptr@PAGEOFF
    ldar x9, [x9]
    cbz x9, 1f
    mov x0, x16
    mov x1, sp
    add x2, sp, #0xD0
    blr x9
    ldr x0, [sp, #0x00]
    ldr q0, [sp, #0x40]
    b 2f
1:
    mov x0, #0
    movi v0.2d, #0
2:
    ldp x29, x30, [sp, #0xC0]
    add sp, sp, #0xD0
    ret

.globl _aspf_asm_bridge_trampoline_addr
.p2align 2
_aspf_asm_bridge_trampoline_addr:
    adrp x0, _aspf_asm_bridge_trampoline@PAGE
    add x0, x0, _aspf_asm_bridge_trampoline@PAGEOFF
    ret

// ---------------------------------------------------------------------------
// Non-volatile register + (fp, lr, sp) capture
// ---------------------------------------------------------------------------
.globl _aspf_asm_capture_nv
.p2align 2
_aspf_asm_capture_nv:
    cbz x0, 1f
    stp x19, x20, [x0, #0x00]
    stp x21, x22, [x0, #0x10]
    stp x23, x24, [x0, #0x20]
    stp x25, x26, [x0, #0x30]
    stp x27, x28, [x0, #0x40]
1:
    cbz x1, 2f
    mov x9, sp
    stp x29, x30, [x1, #0x00]
    str x9, [x1, #0x10]
2:
    ret

// ---------------------------------------------------------------------------
// Signal-safe guarded probe loads (FEAT_LRCPC for naturally-aligned reads)
// No .subsections_via_symbols so all four probes remain strictly within
// [_aspf_probe_begin, _aspf_probe_end).
// ---------------------------------------------------------------------------
.arch_extension rcpc

.globl _aspf_asm_probe_bounds
.p2align 2
_aspf_asm_probe_bounds:
    adrp x9, _aspf_probe_begin@PAGE
    add x9, x9, _aspf_probe_begin@PAGEOFF
    adrp x10, _aspf_probe_end@PAGE
    add x10, x10, _aspf_probe_end@PAGEOFF
    cbz x0, 1f
    str x9, [x0]
1:
    cbz x1, 2f
    str x10, [x1]
2:
    ret

.p2align 2
.private_extern _aspf_probe_begin
_aspf_probe_begin:

.globl _aspf_asm_probe_ld8
.p2align 2
_aspf_asm_probe_ld8:
    mov x2, x0
    mov x0, #0
    ldaprb w3, [x2]
    cbz x1, 2f
    str x3, [x1]
2:
    ret

.globl _aspf_asm_probe_ld16
.p2align 2
_aspf_asm_probe_ld16:
    mov x2, x0
    mov x0, #0
    tst x2, #1
    b.ne 1f
    ldaprh w3, [x2]
    cbz x1, 2f
    str x3, [x1]
2:
    ret
1:
    ldrh w3, [x2]
    cbz x1, 3f
    str x3, [x1]
3:
    ret

.globl _aspf_asm_probe_ld32
.p2align 2
_aspf_asm_probe_ld32:
    mov x2, x0
    mov x0, #0
    tst x2, #3
    b.ne 1f
    ldapr w3, [x2]
    cbz x1, 2f
    str x3, [x1]
2:
    ret
1:
    ldr w3, [x2]
    cbz x1, 3f
    str x3, [x1]
3:
    ret

.globl _aspf_asm_probe_ld64
.p2align 2
_aspf_asm_probe_ld64:
    mov x2, x0
    mov x0, #0
    tst x2, #7
    b.ne 1f
    ldapr x3, [x2]
    cbz x1, 2f
    str x3, [x1]
2:
    ret
1:
    ldr x3, [x2]
    cbz x1, 3f
    str x3, [x1]
3:
    ret

.globl _aspf_asm_probe_st8
.p2align 2
_aspf_asm_probe_st8:
    mov x2, x0
    mov x0, #0
    strb w1, [x2]
    ret

.p2align 2
.private_extern _aspf_probe_end
_aspf_probe_end:
    brk #0xf00d

// ---------------------------------------------------------------------------
// 128-bit CASPAL (requires 16-byte aligned addr)
// ---------------------------------------------------------------------------
.arch_extension lse

.globl _aspf_asm_caspal128
.p2align 2
_aspf_asm_caspal128:
    // x0 = addr, x1 = lo*, x2 = hi*, x3 = rep_lo, x4 = rep_hi
    mov x9, x0
    mov x10, x1
    mov x11, x2
    mov x2, x3
    mov x3, x4
    ldr x0, [x10]
    ldr x1, [x11]
    caspal x0, x1, x2, x3, [x9]
    str x0, [x10]
    str x1, [x11]
    ret

// ---------------------------------------------------------------------------
// Static AOT host-transfer symbol (preserves x0..x7, q0..q7, and x0 return)
// Tail-dispatches to the handler installed by aspf_static_aot_set_host_xfer;
// traps honestly when unwired rather than returning fake success.
// ---------------------------------------------------------------------------
.globl _port_static_aot_host_xfer
.p2align 2
_port_static_aot_host_xfer:
    adrp x16, _aspf_saot_host_xfer_ptr@PAGE
    add x16, x16, _aspf_saot_host_xfer_ptr@PAGEOFF
    ldar x16, [x16]
    cbz x16, 1f
    br x16
1:
    brk #0xa070

#endif
