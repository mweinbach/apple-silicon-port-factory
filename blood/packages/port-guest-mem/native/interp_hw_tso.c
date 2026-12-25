// SPDX-License-Identifier: MIT OR Apache-2.0
// Per-thread hardware TSO runtime gate (`PORT_INTERP_HW_TSO`) and C-ABI layout
// assertions for the 256-entry static ARM64 scalar interpreter (`interp_arm64.S`).
//
// Resolves `thread_set_x86_64_compat` (macOS 26.5+, `<mach/mach_traps.h>`) and
// optional `os_cross_arch_is_supported` (`<os/arch/arm64.h>`) lazily via
// `dlsym(RTLD_DEFAULT, ...)` on `TARGET_OS_OSX && __aarch64__` only, so older
// macOS deployments and iOS staticlibs emit zero undefined symbol references.

#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#include <TargetConditionals.h>
#if TARGET_OS_OSX && defined(__aarch64__)
#include <dlfcn.h>
#include <pthread.h>
#endif
#endif

#include "guest_mem.h"

#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

_Static_assert(sizeof(aspf_interp_scalar_state_t) == 64u, "scalar_state size");
_Static_assert(offsetof(aspf_interp_scalar_state_t, budget) == 0x00u, "budget off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, steps) == 0x08u, "steps off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, gs_base) == 0x10u, "gs_base off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, next_rip) == 0x18u, "next_rip off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, tok_index) == 0x20u, "tok_index off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, aux_index) == 0x24u, "aux_index off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, cur_slot) == 0x28u, "cur_slot off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, cur_op_idx) == 0x2Cu, "cur_op_idx off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, link_gen) == 0x30u, "link_gen off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, links_taken) == 0x34u, "links_taken off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, exit_kind) == 0x38u, "exit_kind off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, cfg_flags) == 0x39u, "cfg_flags off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, cf) == 0x3Au, "cf off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, zf) == 0x3Bu, "zf off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, sf) == 0x3Cu, "sf off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, of) == 0x3Du, "of off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, pfv) == 0x3Eu, "pfv off");
_Static_assert(offsetof(aspf_interp_scalar_state_t, exit_op) == 0x3Fu, "exit_op off");
_Static_assert(sizeof(aspf_interp_scalar_link_t) == 32u, "scalar_link size");
_Static_assert(sizeof(aspf_hw_tso_stats_t) == 32u, "hw_tso_stats size");

// Matches `port_signals.TLS_SLOT_SIG_TRAP` (read-only check; never mutated here).
#define ASPF_SIG_TRAP_TLS_SLOT 12u

static _Atomic uint64_t g_hw_tso_entered = 0u;
static _Atomic uint64_t g_hw_tso_restored = 0u;
static _Atomic uint64_t g_hw_tso_denied = 0u;

#if defined(__APPLE__) && defined(__aarch64__) && TARGET_OS_OSX

typedef int32_t (*aspf_set_x86_compat_fn)(uint32_t enable);
typedef bool (*aspf_cross_arch_supported_fn)(uint32_t arch);

#define ASPF_OS_CROSS_ARCH_X86_64 1u

static pthread_once_t g_hw_tso_once = PTHREAD_ONCE_INIT;
static aspf_set_x86_compat_fn g_hw_tso_set = NULL;
static _Atomic uint32_t g_hw_tso_probe_bits = 0u;
static _Atomic uint32_t g_hw_tso_inited = 0u;

// Per-thread state: 0 = idle, 1 = active, 2 = denied (stop retrying).
static _Thread_local uint8_t g_hw_tso_thr_state = 0u;

static void aspf_hw_tso_probe_once(void) {
    uint32_t bits = 0u;
    void *set_sym = dlsym(RTLD_DEFAULT, "thread_set_x86_64_compat");
    void *qry_sym = dlsym(RTLD_DEFAULT, "os_cross_arch_is_supported");
    bool ok = (set_sym != NULL);
    if (set_sym != NULL) {
        bits |= ASPF_HW_TSO_PROBE_HAS_SETTER;
    }
    if (qry_sym != NULL) {
        bits |= ASPF_HW_TSO_PROBE_HAS_QUERY;
        aspf_cross_arch_supported_fn qry = (aspf_cross_arch_supported_fn)qry_sym;
        if (qry(ASPF_OS_CROSS_ARCH_X86_64)) {
            bits |= ASPF_HW_TSO_PROBE_SUPPORTED;
        } else {
            ok = false;
        }
    }
    if (ok) {
        bits |= ASPF_HW_TSO_PROBE_USABLE;
        g_hw_tso_set = (aspf_set_x86_compat_fn)set_sym;
    }
    atomic_store_explicit(&g_hw_tso_probe_bits, bits, memory_order_relaxed);
    atomic_store_explicit(&g_hw_tso_inited, 1u, memory_order_release);
}

uint32_t aspf_interp_arm64_hw_tso_probe(void) {
    if (__builtin_expect(atomic_load_explicit(&g_hw_tso_inited, memory_order_acquire) == 0u, 0)) {
        (void)pthread_once(&g_hw_tso_once, aspf_hw_tso_probe_once);
    }
    return atomic_load_explicit(&g_hw_tso_probe_bits, memory_order_relaxed);
}

int32_t aspf_interp_arm64_hw_tso_enter(int32_t guard_armed) {
    if (guard_armed != 0 || g_hw_tso_thr_state != 0u || aspf_tls_get(ASPF_SIG_TRAP_TLS_SLOT) != 0u) {
        return 0;
    }
    uint32_t bits = aspf_interp_arm64_hw_tso_probe();
    if ((bits & ASPF_HW_TSO_PROBE_USABLE) == 0u || g_hw_tso_set == NULL) {
        return 0;
    }
    int32_t rc = g_hw_tso_set(1u);
    if (rc != 0) {
        g_hw_tso_thr_state = 2u;
        atomic_fetch_add_explicit(&g_hw_tso_denied, 1u, memory_order_relaxed);
        return 0;
    }
    g_hw_tso_thr_state = 1u;
    atomic_thread_fence(memory_order_seq_cst);
    atomic_fetch_add_explicit(&g_hw_tso_entered, 1u, memory_order_relaxed);
    return 1;
}

void aspf_interp_arm64_hw_tso_leave(void) {
    if (g_hw_tso_thr_state != 1u) {
        return;
    }
    atomic_thread_fence(memory_order_seq_cst);
    if (g_hw_tso_set == NULL || g_hw_tso_set(0u) != 0) {
        abort();
    }
    g_hw_tso_thr_state = 0u;
    atomic_fetch_add_explicit(&g_hw_tso_restored, 1u, memory_order_relaxed);
}

#else

uint32_t aspf_interp_arm64_hw_tso_probe(void) {
    return 0u;
}

int32_t aspf_interp_arm64_hw_tso_enter(int32_t guard_armed) {
    (void)guard_armed;
    return 0;
}

void aspf_interp_arm64_hw_tso_leave(void) {}

#endif

void aspf_interp_arm64_hw_tso_stats(aspf_hw_tso_stats_t *out) {
    if (out == NULL) {
        return;
    }
    out->entered = atomic_load_explicit(&g_hw_tso_entered, memory_order_relaxed);
    out->restored = atomic_load_explicit(&g_hw_tso_restored, memory_order_relaxed);
    out->denied_threads = atomic_load_explicit(&g_hw_tso_denied, memory_order_relaxed);
    out->probe_bits = aspf_interp_arm64_hw_tso_probe();
    out->pad0 = 0u;
}
