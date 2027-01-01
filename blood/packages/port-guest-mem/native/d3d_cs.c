// SPDX-License-Identifier: MIT OR Apache-2.0
// Lock-free futex wake table (`aspf_wake_*`) and D3D12 command-stream ring +
// shadow descriptor-heap copy accelerator (`aspf_d3d_*`). Pure C11, zero Metal/ObjC.
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "guest_mem.h"

#include <limits.h>
#include <sched.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#if defined(__APPLE__)
#include <os/clock.h>
#include <os/os_sync_wait_on_address.h>
#endif

static inline void aspf_cpu_yield(void) {
#if defined(__aarch64__)
    __asm__ __volatile__("yield" ::: "memory");
#elif defined(__x86_64__)
    __asm__ __volatile__("pause" ::: "memory");
#else
    sched_yield();
#endif
}

static inline void aspf_cpu_pause(void) {
#if defined(__aarch64__)
    __asm__ __volatile__("isb" ::: "memory");
#else
    aspf_cpu_yield();
#endif
}

static _Atomic uint64_t g_cntfrq = 0u;

static inline uint64_t aspf_ticks_now(void) {
#if defined(__aarch64__)
    uint64_t v = 0u;
    __asm__ __volatile__("mrs %0, cntvct_el0" : "=r"(v));
    return v;
#elif defined(__APPLE__)
    return clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
#endif
}

static inline uint64_t aspf_us_to_ticks(uint64_t us) {
    if (us == 0u) {
        return 0u;
    }
#if defined(__aarch64__)
    uint64_t freq = atomic_load_explicit(&g_cntfrq, memory_order_relaxed);
    if (__builtin_expect(freq == 0u, 0)) {
        __asm__ __volatile__("mrs %0, cntfrq_el0" : "=r"(freq));
        if (freq == 0u) {
            freq = 24000000ull;
        }
        atomic_store_explicit(&g_cntfrq, freq, memory_order_relaxed);
    }
    uint64_t ticks = (us * freq) / 1000000ull;
    return ticks == 0u ? 1u : ticks;
#else
    return us * 1000ull;
#endif
}

static inline void aspf_futex_wait_u32(_Atomic uint32_t *addr, uint32_t expected, uint64_t timeout_ns) {
    if (timeout_ns == 0u) {
        return;
    }
#if defined(__APPLE__)
    if (__builtin_available(macOS 14.4, iOS 17.4, *)) {
        uint64_t clamped = timeout_ns > (uint64_t)INT64_MAX ? (uint64_t)INT64_MAX : timeout_ns;
        (void)os_sync_wait_on_address_with_timeout(
            (void *)addr,
            (uint64_t)expected,
            sizeof(uint32_t),
            OS_SYNC_WAIT_ON_ADDRESS_NONE,
            OS_CLOCK_MACH_ABSOLUTE_TIME,
            clamped
        );
        return;
    }
#endif
    uint64_t ns = timeout_ns > 1000000ull ? 1000000ull : timeout_ns;
    struct timespec ts;
    ts.tv_sec = (time_t)(ns / 1000000000ull);
    ts.tv_nsec = (long)(ns % 1000000000ull);
    if (atomic_load_explicit(addr, memory_order_acquire) == expected) {
        nanosleep(&ts, NULL);
    }
}

static inline void aspf_futex_wake_one_u32(_Atomic uint32_t *addr) {
#if defined(__APPLE__)
    if (__builtin_available(macOS 14.4, iOS 17.4, *)) {
        (void)os_sync_wake_by_address_any(
            (void *)addr,
            sizeof(uint32_t),
            OS_SYNC_WAKE_BY_ADDRESS_NONE
        );
    }
#else
    (void)addr;
#endif
}

static inline void aspf_futex_wake_all_u32(_Atomic uint32_t *addr) {
#if defined(__APPLE__)
    if (__builtin_available(macOS 14.4, iOS 17.4, *)) {
        (void)os_sync_wake_by_address_all(
            (void *)addr,
            sizeof(uint32_t),
            OS_SYNC_WAKE_BY_ADDRESS_NONE
        );
    }
#else
    (void)addr;
#endif
}

// ---------------------------------------------------------------------------
// 1. Lock-free 256-bucket exclusive-slot wake table (`aspf_wake_*`)
// ---------------------------------------------------------------------------
// Each bucket holds 32 exclusive 1-waiter slots (plus overflow slot 32). Giving
// each parked waiter its own `std.sync.Semaphore` prevents `Semaphore.release`
// (`os_sync_wake_by_address_all`) from waking every waiter sharing a key. A
// 30-bit generation counter in `state` prevents ABA across waiter reuse.
enum {
    ASPF_WAKE_BUCKETS = 256u,
    ASPF_WAKE_MASK = 255u,
    ASPF_WAKE_SLOTS = 32u,
    ASPF_WAKE_SLOT_OVF = 32u,
    ASPF_WAKE_SPIN_US = 12u,
    ASPF_WAKE_MAX_SPINNERS = 2u,
    ASPF_WAKE_MAX_SPIN_ITERS = 512u,
    ASPF_WAKE_MODE_EXACT = 0u,
    ASPF_WAKE_MODE_ALL = 1u,
    ASPF_WAKE_MODE_CASCADE = 2u,
    ASPF_WAKE_ST_FREE = 0u,
    ASPF_WAKE_ST_INIT = 1u,
    ASPF_WAKE_ST_ARMED = 2u,
    ASPF_WAKE_ST_WOKEN = 3u,
    ASPF_WAKE_ST_MASK = 3u,
    ASPF_WAKE_GEN_INC = 4u
};

typedef struct {
    _Atomic uint64_t key;
    _Atomic uint32_t state; // [31:2]=gen, [1:0]=FREE|INIT|ARMED|WOKEN
    _Atomic uint32_t seq;
} aspf_wake_slot_t;

typedef struct __attribute__((aligned(128))) {
    _Atomic uint64_t epoch;
    _Atomic uint32_t total_waiters;
    _Atomic uint32_t ovf_waiters;
    _Atomic uint32_t spinners;
    _Atomic uint32_t ovf_seq;
    uint32_t _pad[26];
    aspf_wake_slot_t slots[ASPF_WAKE_SLOTS];
} aspf_wake_bucket_t;

typedef struct {
    aspf_wake_bucket_t buckets[ASPF_WAKE_BUCKETS];
} aspf_wake_table_t;

_Static_assert(sizeof(aspf_wake_slot_t) == 16u, "wake slot size");
_Static_assert(sizeof(aspf_wake_bucket_t) == 640u, "wake bucket 5x cache line");

uint64_t aspf_wake_table_new(void) {
    void *ptr = NULL;
    if (posix_memalign(&ptr, 128u, sizeof(aspf_wake_table_t)) != 0 || ptr == NULL) {
        return 0u;
    }
    memset(ptr, 0, sizeof(aspf_wake_table_t));
    return (uint64_t)(uintptr_t)ptr;
}

void aspf_wake_table_free(uint64_t handle) {
    if (handle != 0u) {
        free((void *)(uintptr_t)handle);
    }
}

uint64_t aspf_wake_load_epoch(uint64_t handle, uint64_t idx) {
    if (handle == 0u) {
        return 0u;
    }
    aspf_wake_table_t *t = (aspf_wake_table_t *)(uintptr_t)handle;
    return atomic_load_explicit(&t->buckets[idx & ASPF_WAKE_MASK].epoch, memory_order_seq_cst);
}

static inline void wake_spin_epoch(aspf_wake_bucket_t *b, uint64_t seen_epoch) {
    uint32_t sp = atomic_load_explicit(&b->spinners, memory_order_relaxed);
    while (sp < ASPF_WAKE_MAX_SPINNERS) {
        if (atomic_compare_exchange_weak_explicit(
                &b->spinners, &sp, sp + 1u, memory_order_acquire, memory_order_relaxed)) {
            uint64_t start = aspf_ticks_now();
            uint64_t budget = aspf_us_to_ticks(ASPF_WAKE_SPIN_US);
            uint32_t backoff = 1u;
            uint32_t total = 0u;
            while (total < ASPF_WAKE_MAX_SPIN_ITERS) {
                for (uint32_t k = 0u; k < backoff; ++k) {
                    if (atomic_load_explicit(&b->epoch, memory_order_acquire) != seen_epoch) {
                        atomic_fetch_sub_explicit(&b->spinners, 1u, memory_order_release);
                        return;
                    }
                    aspf_cpu_pause();
                }
                total += backoff;
                if (backoff < 8u) {
                    backoff <<= 1;
                }
                if (aspf_ticks_now() - start >= budget) {
                    break;
                }
            }
            atomic_fetch_sub_explicit(&b->spinners, 1u, memory_order_release);
            return;
        }
    }
}

int32_t aspf_wake_wait_begin(
    uint64_t handle,
    uint64_t idx,
    uint64_t key,
    uint64_t seen_epoch,
    uint32_t *out_seq
) {
    if (handle == 0u || out_seq == NULL) {
        return -1;
    }
    aspf_wake_table_t *t = (aspf_wake_table_t *)(uintptr_t)handle;
    aspf_wake_bucket_t *b = &t->buckets[idx & ASPF_WAKE_MASK];
    if (atomic_load_explicit(&b->epoch, memory_order_acquire) != seen_epoch) {
        return -1;
    }
    wake_spin_epoch(b, seen_epoch);
    if (atomic_load_explicit(&b->epoch, memory_order_acquire) != seen_epoch) {
        return -1;
    }
    atomic_fetch_add_explicit(&b->total_waiters, 1u, memory_order_seq_cst);
    int32_t chosen = -1;
    // Spread the first 4 waiters across stride-8 indices (`0, 8, 16, 24, ...`)
    // so adjacent parked waiters' 16-byte slots sit on distinct 128-byte cache lines.
    for (uint32_t k = 0u; k < ASPF_WAKE_SLOTS; ++k) {
        uint32_t i = ((k << 3) + (k >> 2)) & (ASPF_WAKE_SLOTS - 1u);
        aspf_wake_slot_t *s = &b->slots[i];
        uint32_t st = atomic_load_explicit(&s->state, memory_order_relaxed);
        if ((st & ASPF_WAKE_ST_MASK) == ASPF_WAKE_ST_FREE) {
            uint32_t next_gen = (st & ~ASPF_WAKE_ST_MASK) + ASPF_WAKE_GEN_INC;
            if (atomic_compare_exchange_strong_explicit(
                    &s->state, &st, next_gen | ASPF_WAKE_ST_INIT,
                    memory_order_acq_rel, memory_order_relaxed)) {
                atomic_store_explicit(&s->key, key, memory_order_release);
                atomic_store_explicit(&s->state, next_gen | ASPF_WAKE_ST_ARMED, memory_order_seq_cst);
                chosen = (int32_t)i;
                break;
            }
        }
    }
    if (chosen < 0) {
        atomic_fetch_add_explicit(&b->ovf_waiters, 1u, memory_order_seq_cst);
        chosen = (int32_t)ASPF_WAKE_SLOT_OVF;
    }
    _Atomic uint32_t *seq_ptr = (chosen < (int32_t)ASPF_WAKE_SLOTS)
        ? &b->slots[chosen].seq
        : &b->ovf_seq;
    uint32_t seq = atomic_load_explicit(seq_ptr, memory_order_seq_cst);
    if (chosen < (int32_t)ASPF_WAKE_SLOTS) {
        seq &= ~1u;
    }
    if (atomic_load_explicit(&b->epoch, memory_order_seq_cst) != seen_epoch) {
        aspf_wake_wait_end(handle, idx, chosen);
        return -1;
    }
    *out_seq = seq;
    return chosen;
}

void aspf_wake_wait_park(uint64_t handle, uint64_t idx, int32_t slot, uint32_t seq, uint64_t timeout_ns) {
    if (handle == 0u || timeout_ns == 0u || slot < 0 || slot > (int32_t)ASPF_WAKE_SLOT_OVF) {
        return;
    }
    aspf_wake_table_t *t = (aspf_wake_table_t *)(uintptr_t)handle;
    aspf_wake_bucket_t *b = &t->buckets[idx & ASPF_WAKE_MASK];
    if (slot < (int32_t)ASPF_WAKE_SLOTS) {
        _Atomic uint32_t *seq_ptr = &b->slots[slot].seq;
        uint32_t exp = seq & ~1u;
        if (!atomic_compare_exchange_strong_explicit(
                seq_ptr, &exp, exp | 1u, memory_order_seq_cst, memory_order_acquire)) {
            return;
        }
        aspf_futex_wait_u32(seq_ptr, exp | 1u, timeout_ns);
        atomic_fetch_and_explicit(seq_ptr, ~1u, memory_order_release);
    } else {
        aspf_futex_wait_u32(&b->ovf_seq, seq, timeout_ns);
    }
}

void aspf_wake_wait_end(uint64_t handle, uint64_t idx, int32_t slot) {
    if (handle == 0u || slot < 0 || slot > (int32_t)ASPF_WAKE_SLOT_OVF) {
        return;
    }
    aspf_wake_table_t *t = (aspf_wake_table_t *)(uintptr_t)handle;
    aspf_wake_bucket_t *b = &t->buckets[idx & ASPF_WAKE_MASK];
    if (slot < (int32_t)ASPF_WAKE_SLOTS) {
        aspf_wake_slot_t *s = &b->slots[slot];
        uint32_t st = atomic_load_explicit(&s->state, memory_order_relaxed);
        atomic_store_explicit(&s->state, st & ~ASPF_WAKE_ST_MASK, memory_order_release);
    } else {
        atomic_fetch_sub_explicit(&b->ovf_waiters, 1u, memory_order_acq_rel);
    }
    atomic_fetch_sub_explicit(&b->total_waiters, 1u, memory_order_acq_rel);
}

// Increment bucket epoch and return a bitmask of exclusive slots `0..31`
// atomically transitioned `ARMED -> WOKEN` (at most `count` when `!match_all`),
// writing any overflow-slot wake count to `*out_ovf`. When `mode == CASCADE`,
// coalesce to at most one in-flight (`WOKEN`) waiter for `key` so burst
// `ReleaseSemaphore` calls stay off the releaser's critical path and each woken
// waiter cascades remaining permits in a binary tree.
static uint64_t wake_bucket_notify_impl(
    aspf_wake_bucket_t *b,
    uint64_t key,
    uint32_t count,
    uint32_t mode,
    uint32_t *out_ovf
) {
    int match_all = (mode == ASPF_WAKE_MODE_ALL);
    int cascade = (mode == ASPF_WAKE_MODE_CASCADE);
    atomic_fetch_add_explicit(&b->epoch, 1u, memory_order_seq_cst);
    if (atomic_load_explicit(&b->total_waiters, memory_order_seq_cst) == 0u) {
        return 0u;
    }
    if (cascade) {
        for (uint32_t i = 0u; i < ASPF_WAKE_SLOTS; ++i) {
            aspf_wake_slot_t *s = &b->slots[i];
            uint32_t st = atomic_load_explicit(&s->state, memory_order_acquire);
            if ((st & ASPF_WAKE_ST_MASK) == ASPF_WAKE_ST_WOKEN) {
                uint64_t sk = atomic_load_explicit(&s->key, memory_order_acquire);
                uint32_t st2 = atomic_load_explicit(&s->state, memory_order_acquire);
                if (st2 == st && sk == key) {
                    return 0u;
                }
            }
        }
        count = 1u;
    }
    uint64_t mask = 0u;
    uint32_t rem = count;
    for (uint32_t i = 0u; i < ASPF_WAKE_SLOTS; ++i) {
        if (!match_all && rem == 0u) {
            break;
        }
        aspf_wake_slot_t *s = &b->slots[i];
        uint32_t st = atomic_load_explicit(&s->state, memory_order_acquire);
        uint32_t phase = st & ASPF_WAKE_ST_MASK;
        if (phase == ASPF_WAKE_ST_FREE) {
            continue;
        }
        if (phase == ASPF_WAKE_ST_WOKEN) {
            if (cascade) {
                uint64_t sk = atomic_load_explicit(&s->key, memory_order_acquire);
                uint32_t st2 = atomic_load_explicit(&s->state, memory_order_acquire);
                if (st2 == st && sk == key) {
                    return 0u;
                }
            }
            continue;
        }
        while (phase == ASPF_WAKE_ST_INIT) {
            aspf_cpu_yield();
            st = atomic_load_explicit(&s->state, memory_order_acquire);
            phase = st & ASPF_WAKE_ST_MASK;
        }
        if (phase != ASPF_WAKE_ST_ARMED) {
            continue;
        }
        if (match_all || atomic_load_explicit(&s->key, memory_order_acquire) == key) {
            uint32_t woken = (st & ~ASPF_WAKE_ST_MASK) | ASPF_WAKE_ST_WOKEN;
            if (atomic_compare_exchange_strong_explicit(
                    &s->state, &st, woken, memory_order_acq_rel, memory_order_relaxed)) {
                uint32_t old_seq = atomic_fetch_add_explicit(&s->seq, 2u, memory_order_seq_cst);
                if ((old_seq & 1u) != 0u) {
                    aspf_futex_wake_one_u32(&s->seq);
                }
                mask |= (1ull << i);
                if (!match_all && rem != UINT32_MAX) {
                    rem -= 1u;
                }
            }
        }
    }
    if (match_all || rem > 0u) {
        uint32_t ovf = atomic_load_explicit(&b->ovf_waiters, memory_order_seq_cst);
        if (ovf != 0u) {
            atomic_fetch_add_explicit(&b->ovf_seq, 1u, memory_order_seq_cst);
            aspf_futex_wake_all_u32(&b->ovf_seq);
            if (out_ovf != NULL) {
                *out_ovf = (match_all || rem == UINT32_MAX) ? ovf : (rem < ovf ? rem : ovf);
            }
        }
    }
    return mask;
}

uint64_t aspf_wake_notify_key(
    uint64_t handle,
    uint64_t idx,
    uint64_t key,
    uint32_t count,
    uint32_t match_all,
    uint32_t *out_ovf
) {
    if (out_ovf != NULL) {
        *out_ovf = 0u;
    }
    if (handle == 0u || (match_all == ASPF_WAKE_MODE_EXACT && count == 0u)) {
        return 0u;
    }
    aspf_wake_table_t *t = (aspf_wake_table_t *)(uintptr_t)handle;
    return wake_bucket_notify_impl(&t->buckets[idx & ASPF_WAKE_MASK], key, count, match_all, out_ovf);
}

uint32_t aspf_wake_slot_waiters(uint64_t handle, uint64_t idx, int32_t slot) {
    if (handle == 0u || slot < 0 || slot > (int32_t)ASPF_WAKE_SLOT_OVF) {
        return 0u;
    }
    aspf_wake_table_t *t = (aspf_wake_table_t *)(uintptr_t)handle;
    aspf_wake_bucket_t *b = &t->buckets[idx & ASPF_WAKE_MASK];
    if (slot < (int32_t)ASPF_WAKE_SLOTS) {
        uint32_t phase = atomic_load_explicit(&b->slots[slot].state, memory_order_acquire) & ASPF_WAKE_ST_MASK;
        return phase == ASPF_WAKE_ST_ARMED ? 1u : 0u;
    }
    return atomic_load_explicit(&b->ovf_waiters, memory_order_acquire);
}

uint32_t aspf_wake_bucket_waiters(uint64_t handle, uint64_t idx) {
    if (handle == 0u) {
        return 0u;
    }
    aspf_wake_table_t *t = (aspf_wake_table_t *)(uintptr_t)handle;
    return atomic_load_explicit(&t->buckets[idx & ASPF_WAKE_MASK].total_waiters, memory_order_acquire);
}

// ---------------------------------------------------------------------------
// 2. D3D12 shadow descriptor-heap table & async command-stream ring (`aspf_d3d_*`)
// ---------------------------------------------------------------------------
enum {
    ASPF_D3D_MAX_HEAPS = 256u,
    ASPF_D3D_MAX_FENCES = 128u,
    ASPF_D3D_MAX_RESOURCES = 65536u,
    ASPF_D3D_MAX_DH = 4096u,
    ASPF_D3D_DH_MASK = 4095u,
    ASPF_D3D_MAX_CL = 4096u,
    ASPF_D3D_CL_MASK = 4095u,
    ASPF_D3D_SRC_CACHE = 4u,
    ASPF_D3D_MAX_READERS = 64u,
    ASPF_D3D_SHARED_READER = 63u,
    ASPF_D3D_RING_CAP = 16384u,
    ASPF_D3D_RING_MASK = 16383u,
    ASPF_D3D_PENDING_COPY_CAP = 256u,
    ASPF_D3D_PENDING_COPY_MASK = 255u,
    ASPF_D3D_PAY_CAP = 4u * 1024u * 1024u,
    ASPF_D3D_PAY_MASK = ASPF_D3D_PAY_CAP - 1u,
    ASPF_D3D_MAX_ONE_PAY = 4096u,
    ASPF_D3D_CMD_WORDS = 10u,
    ASPF_D3D_POLL_SPIN_US = 300u,
    ASPF_D3D_FLUSH_SPIN_US = 1500u,
    ASPF_D3D_WAKE_BATCH = 16u,
    ASPF_D3D_FENCE_STREAK_MAX = 1024u,
    ASPF_D3D_PROD_SPIN_ITERS = 64u,
    ASPF_D3D_FLUSH_HIST = 64u,
    ASPF_D3D_WAIT_TIMEOUT_NS = 10000000ull
};

static const uint64_t ASPF_D3D_UAV_BOUNDS_EMPTY = ((uint64_t)UINT32_MAX << 32);

typedef uint64_t (*aspf_d3d_fence_val_fn)(uint64_t ev_raw);

typedef struct {
    uint64_t cpu_base;
    uint64_t cpu_end;
    uint64_t backing_ptr;
    _Atomic uint64_t *uav_bits;
    _Atomic uint64_t uav_bounds; // ((uint64_t)uav_min << 32) | uav_max
    _Atomic uint32_t uav_count;
    uint32_t kind;
    uint32_t inc;
    uint32_t count;
    uint32_t shader_visible;
    uint32_t uav_words;
} aspf_d3d_heap_t;

typedef struct {
    uint64_t va;
    uint64_t ev_raw;
} aspf_d3d_fence_t;

typedef struct {
    _Atomic uint64_t handle_raw;
    uint64_t res_va;
    uint64_t gpu_va;
    uint64_t cpu_ptr;
    _Atomic uint32_t map_count;
    _Atomic uint32_t desc_valid;
} aspf_d3d_res_t;

typedef struct {
    _Atomic uint64_t handle_raw;
    uint64_t dh_va;
    uint64_t cpu_base;
    uint64_t gpu_base;
    uint32_t type;
    uint32_t num_desc;
    uint32_t flags;
    uint32_t node_mask;
} aspf_d3d_dh_t;

typedef struct {
    _Atomic uint64_t handle_raw;
    uint64_t cl_va;
    uint32_t list_type;
    uint32_t _pad;
} aspf_d3d_cl_t;

typedef struct {
    uint64_t dst_ptr;
    uint64_t dst_end;
    uint64_t src_ptr;
    uint64_t src_end;
} aspf_d3d_pending_copy_t;

typedef struct {
    _Atomic uint64_t va;
    _Atomic uint64_t count;
} aspf_d3d_flush_stat_t;

typedef struct {
    uint64_t va;
    uint64_t rcx;
    uint64_t rdx;
    uint64_t r8;
    uint64_t r9;
    uint64_t stack_args[3];
    uint64_t pay_end;
    uint32_t slot;
    uint32_t _pad;
} aspf_d3d_cmd_t;

_Static_assert(sizeof(aspf_d3d_cmd_t) == ASPF_D3D_CMD_WORDS * sizeof(uint64_t), "d3d cmd size");

typedef struct {
    uint64_t copy_desc_simple_va;
    uint64_t cl_base;
    uint64_t cl_end;
    uint64_t q_ecl_va;
    uint64_t q_sig_va;
    uint64_t q_wait_va;
    uint64_t al_reset_va;
    uint64_t create_cbv_va;
    uint64_t res_map_va;
    uint64_t res_unmap_va;
    uint64_t res_gpu_va;
    uint64_t fence_get_va;
    uint64_t dev_inc_size_va;
    uint64_t res_desc_va;
    uint64_t dh_desc_va;
    uint64_t dh_cpu_va;
    uint64_t dh_gpu_va;
    uint32_t target_desc_inc;
    uint32_t _ro_pad;
    aspf_d3d_fence_val_fn fence_val_fn;
    _Atomic uint32_t fence_inhibit_mask;
    uint32_t fence_count;
    uint32_t flush_stats_on;
    uint32_t in_flight_desc_copies;
    _Atomic uint32_t enabled;
    _Atomic uint32_t trace_on;
    _Atomic uint32_t shutdown;
    _Atomic uint32_t has_err;
    _Atomic uint32_t prod_busy;
    _Atomic uint64_t dev_va;
    _Atomic uint64_t dev_handle_raw;

    _Atomic uint64_t head __attribute__((aligned(128)));
    uint64_t pay_head;
    _Atomic uint64_t pc_head;
    uint64_t pc_min_local;
    uint64_t pc_max_local;
    _Atomic uint64_t pc_min_dst;
    _Atomic uint64_t pc_max_dst;

    _Atomic uint64_t tail __attribute__((aligned(128)));
    _Atomic uint64_t pay_tail;
    _Atomic uint64_t pc_tail;

    _Atomic uint32_t cs_sleeping __attribute__((aligned(128)));
    _Atomic uint32_t wake_seq;

    _Atomic uint32_t flush_sleeping __attribute__((aligned(128)));
    _Atomic uint32_t done_seq;
    _Atomic uint32_t flush_waiters;

    _Atomic uint64_t heap_seq __attribute__((aligned(128)));
    uint32_t heap_count;
    aspf_d3d_heap_t heaps[ASPF_D3D_MAX_HEAPS];
    aspf_d3d_fence_t fences[ASPF_D3D_MAX_FENCES];
    aspf_d3d_pending_copy_t pending_copies[ASPF_D3D_PENDING_COPY_CAP];

    _Atomic uint64_t stat_copy_fast;
    _Atomic uint64_t stat_copy_async;
    _Atomic uint64_t stat_copy_bail;
    _Atomic uint64_t stat_fence_fast;
    _Atomic uint64_t stat_fence_bail;
    _Atomic uint64_t stat_prod_spin;
    _Atomic uint64_t stat_prod_bail;
    aspf_d3d_flush_stat_t flush_hist[ASPF_D3D_FLUSH_HIST];
    aspf_d3d_flush_stat_t inplace_hist[ASPF_D3D_FLUSH_HIST];

    struct __attribute__((aligned(128))) {
        _Atomic uint32_t count;
    } heap_readers[ASPF_D3D_MAX_READERS];

    aspf_d3d_res_t resources[ASPF_D3D_MAX_RESOURCES] __attribute__((aligned(128)));
    uint8_t res_desc[ASPF_D3D_MAX_RESOURCES][56];
    aspf_d3d_dh_t desc_heaps[ASPF_D3D_MAX_DH] __attribute__((aligned(128)));
    aspf_d3d_cl_t cmdlists[ASPF_D3D_MAX_CL] __attribute__((aligned(128)));
    aspf_d3d_cmd_t ring[ASPF_D3D_RING_CAP] __attribute__((aligned(128)));
    uint8_t payload[ASPF_D3D_PAY_CAP] __attribute__((aligned(128)));
} aspf_d3d_ctx_t;

static _Atomic uint64_t g_d3d_seq_seed = 2u;
static _Atomic uint32_t g_d3d_reader_seed = 0u;

typedef struct {
    uint64_t cpu_base;
    uint64_t cpu_end;
    uint64_t backing_ptr;
    const aspf_d3d_heap_t *heap;
    uint32_t kind;
    uint32_t inc;
    uint32_t count;
    uint32_t shader_visible;
} aspf_d3d_heap_cache_t;

typedef struct {
    const aspf_d3d_ctx_t *ctx;
    uint64_t seq;
    uint64_t dev_va;
    uint64_t dev_handle;
    aspf_d3d_heap_cache_t dst_c;
    aspf_d3d_heap_cache_t src_c[ASPF_D3D_SRC_CACHE];
    int32_t last_dst;
    int32_t last_src;
    int32_t reader_slot;
    int32_t idx[16];
    uint64_t last_fence_va;
    uint64_t last_fence_ev;
    uint64_t last_fence_val;
    uint32_t fence_streak;
} aspf_d3d_mru_t;

static _Thread_local aspf_d3d_mru_t g_tls_heap_mru = {
    NULL, 0u, 0u, 0u,
    { 0u, 0u, 0u, NULL, 0u, 0u, 0u, 0u },
    {
        { 0u, 0u, 0u, NULL, 0u, 0u, 0u, 0u },
        { 0u, 0u, 0u, NULL, 0u, 0u, 0u, 0u },
        { 0u, 0u, 0u, NULL, 0u, 0u, 0u, 0u },
        { 0u, 0u, 0u, NULL, 0u, 0u, 0u, 0u }
    },
    -1, -1, -1,
    { -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1 },
    0u, 0u, 0u, 0u
};

uint64_t aspf_d3d_cs_new(uint64_t copy_desc_simple_va, uint64_t cl_base, uint64_t cl_end) {
    void *ptr = NULL;
    if (posix_memalign(&ptr, 128u, sizeof(aspf_d3d_ctx_t)) != 0 || ptr == NULL) {
        return 0u;
    }
    memset(ptr, 0, sizeof(aspf_d3d_ctx_t));
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)ptr;
    c->copy_desc_simple_va = copy_desc_simple_va;
    c->cl_base = cl_base;
    c->cl_end = cl_end;
    uint64_t init_seq = atomic_fetch_add_explicit(&g_d3d_seq_seed, 1u << 20, memory_order_relaxed);
    atomic_store_explicit(&c->heap_seq, init_seq & ~1ull, memory_order_relaxed);
    const char *fs = getenv("PORT_D3D_FLUSH_STATS");
    c->flush_stats_on = (fs != NULL && fs[0] == '1') ? 1u : 0u;
    atomic_store_explicit(&c->enabled, 1u, memory_order_release);
    return (uint64_t)(uintptr_t)c;
}

static inline void d3d_heap_free_uav_bits(aspf_d3d_heap_t *h) {
    if (h->uav_bits != NULL) {
        free(h->uav_bits);
        h->uav_bits = NULL;
        h->uav_words = 0u;
    }
}

void aspf_d3d_cs_free(uint64_t ctx) {
    if (ctx != 0u) {
        aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
        if (c->flush_stats_on) {
            fprintf(
                stderr,
                "[d3d-cs-stats] copy_fast=%llu copy_async=%llu copy_bail=%llu fence_fast=%llu fence_bail=%llu prod_spin=%llu prod_bail=%llu\n",
                (unsigned long long)atomic_load_explicit(&c->stat_copy_fast, memory_order_relaxed),
                (unsigned long long)atomic_load_explicit(&c->stat_copy_async, memory_order_relaxed),
                (unsigned long long)atomic_load_explicit(&c->stat_copy_bail, memory_order_relaxed),
                (unsigned long long)atomic_load_explicit(&c->stat_fence_fast, memory_order_relaxed),
                (unsigned long long)atomic_load_explicit(&c->stat_fence_bail, memory_order_relaxed),
                (unsigned long long)atomic_load_explicit(&c->stat_prod_spin, memory_order_relaxed),
                (unsigned long long)atomic_load_explicit(&c->stat_prod_bail, memory_order_relaxed)
            );
            for (uint32_t i = 0u; i < ASPF_D3D_FLUSH_HIST; ++i) {
                uint64_t va = atomic_load_explicit(&c->flush_hist[i].va, memory_order_acquire);
                if (va != 0u) {
                    uint64_t cnt = atomic_load_explicit(&c->flush_hist[i].count, memory_order_relaxed);
                    fprintf(stderr, "[d3d-flush-va] va=0x%llx count=%llu\n", (unsigned long long)va, (unsigned long long)cnt);
                }
            }
            for (uint32_t i = 0u; i < ASPF_D3D_FLUSH_HIST; ++i) {
                uint64_t va = atomic_load_explicit(&c->inplace_hist[i].va, memory_order_acquire);
                if (va != 0u) {
                    uint64_t cnt = atomic_load_explicit(&c->inplace_hist[i].count, memory_order_relaxed);
                    fprintf(stderr, "[d3d-inplace-va] va=0x%llx count=%llu\n", (unsigned long long)va, (unsigned long long)cnt);
                }
            }
            fflush(stderr);
        }
        for (uint32_t i = 0u; i < c->heap_count; ++i) {
            d3d_heap_free_uav_bits(&c->heaps[i]);
        }
        free(c);
    }
}

void aspf_d3d_cs_set_enabled(uint64_t ctx, uint32_t enabled) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    atomic_store_explicit(&c->enabled, enabled ? 1u : 0u, memory_order_release);
}

void aspf_d3d_cs_set_trace(uint64_t ctx, uint32_t trace_on) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    atomic_store_explicit(&c->trace_on, trace_on ? 1u : 0u, memory_order_release);
}

void aspf_d3d_cs_set_extra_vas(
    uint64_t ctx,
    uint64_t q_ecl_va,
    uint64_t q_sig_va,
    uint64_t q_wait_va,
    uint64_t al_reset_va
) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    c->q_ecl_va = q_ecl_va;
    c->q_sig_va = q_sig_va;
    c->q_wait_va = q_wait_va;
    c->al_reset_va = al_reset_va;
    atomic_thread_fence(memory_order_release);
}

void aspf_d3d_cs_set_fast_vas(
    uint64_t ctx,
    uint64_t create_cbv_va,
    uint64_t res_map_va,
    uint64_t res_unmap_va,
    uint64_t res_gpu_va
) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    c->create_cbv_va = create_cbv_va;
    c->res_map_va = res_map_va;
    c->res_unmap_va = res_unmap_va;
    c->res_gpu_va = res_gpu_va;
    atomic_thread_fence(memory_order_release);
}

void aspf_d3d_cs_set_ro_vas(
    uint64_t ctx,
    uint64_t dev_inc_va,
    uint64_t res_desc_va,
    uint64_t dh_desc_va,
    uint64_t dh_cpu_va,
    uint64_t dh_gpu_va,
    uint32_t target_inc
) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    c->dev_inc_size_va = dev_inc_va;
    c->res_desc_va = res_desc_va;
    c->dh_desc_va = dh_desc_va;
    c->dh_cpu_va = dh_cpu_va;
    c->dh_gpu_va = dh_gpu_va;
    c->target_desc_inc = target_inc;
    atomic_thread_fence(memory_order_release);
}

void aspf_d3d_res_upsert(
    uint64_t ctx,
    uint64_t handle_raw,
    uint64_t res_va,
    uint64_t gpu_va,
    uint64_t cpu_ptr
) {
    if (ctx == 0u || handle_raw == 0u || res_va == 0u) {
        return;
    }
    uint32_t idx = (uint32_t)handle_raw;
    if (idx >= ASPF_D3D_MAX_RESOURCES) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    aspf_d3d_res_t *e = &c->resources[idx];
    atomic_store_explicit(&e->handle_raw, 0u, memory_order_release);
    atomic_store_explicit(&e->desc_valid, 0u, memory_order_release);
    atomic_thread_fence(memory_order_release);
    e->res_va = res_va;
    e->gpu_va = gpu_va;
    e->cpu_ptr = cpu_ptr;
    atomic_store_explicit(&e->map_count, 0u, memory_order_relaxed);
    atomic_store_explicit(&e->handle_raw, handle_raw, memory_order_release);
}

void aspf_d3d_res_set_desc(
    uint64_t ctx,
    uint64_t handle_raw,
    uint64_t w0,
    uint64_t w1,
    uint64_t w2,
    uint64_t w3,
    uint64_t w4,
    uint64_t w5,
    uint64_t w6
) {
    if (ctx == 0u || handle_raw == 0u) {
        return;
    }
    uint32_t idx = (uint32_t)handle_raw;
    if (idx >= ASPF_D3D_MAX_RESOURCES) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    aspf_d3d_res_t *e = &c->resources[idx];
    if (atomic_load_explicit(&e->handle_raw, memory_order_relaxed) != handle_raw) {
        return;
    }
    uint64_t words[7] = { w0, w1, w2, w3, w4, w5, w6 };
    memcpy(c->res_desc[idx], words, 56u);
    atomic_store_explicit(&e->desc_valid, 1u, memory_order_release);
}

void aspf_d3d_dh_upsert(
    uint64_t ctx,
    uint64_t handle_raw,
    uint64_t dh_va,
    uint64_t cpu_base,
    uint64_t gpu_base,
    uint32_t type,
    uint32_t num_desc,
    uint32_t flags,
    uint32_t node_mask
) {
    if (ctx == 0u || handle_raw == 0u || dh_va == 0u) {
        return;
    }
    uint32_t slot = (uint32_t)handle_raw & ASPF_D3D_DH_MASK;
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    aspf_d3d_dh_t *e = &c->desc_heaps[slot];
    atomic_store_explicit(&e->handle_raw, 0u, memory_order_release);
    atomic_thread_fence(memory_order_release);
    e->dh_va = dh_va;
    e->cpu_base = cpu_base;
    e->gpu_base = gpu_base;
    e->type = type;
    e->num_desc = num_desc;
    e->flags = flags;
    e->node_mask = node_mask;
    atomic_store_explicit(&e->handle_raw, handle_raw, memory_order_release);
}

void aspf_d3d_dh_remove(uint64_t ctx, uint64_t handle_raw) {
    if (ctx == 0u || handle_raw == 0u) {
        return;
    }
    uint32_t slot = (uint32_t)handle_raw & ASPF_D3D_DH_MASK;
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    aspf_d3d_dh_t *e = &c->desc_heaps[slot];
    uint64_t exp = handle_raw;
    (void)atomic_compare_exchange_strong_explicit(
        &e->handle_raw, &exp, 0u, memory_order_acq_rel, memory_order_relaxed);
}

void aspf_d3d_cl_upsert(uint64_t ctx, uint64_t handle_raw, uint64_t cl_va, uint32_t list_type) {
    if (ctx == 0u || handle_raw == 0u || cl_va == 0u) {
        return;
    }
    uint32_t slot = (uint32_t)handle_raw & ASPF_D3D_CL_MASK;
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    aspf_d3d_cl_t *e = &c->cmdlists[slot];
    atomic_store_explicit(&e->handle_raw, 0u, memory_order_release);
    atomic_thread_fence(memory_order_release);
    e->cl_va = cl_va;
    e->list_type = list_type;
    atomic_store_explicit(&e->handle_raw, handle_raw, memory_order_release);
}

void aspf_d3d_cl_remove(uint64_t ctx, uint64_t handle_raw) {
    if (ctx == 0u || handle_raw == 0u) {
        return;
    }
    uint32_t slot = (uint32_t)handle_raw & ASPF_D3D_CL_MASK;
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    aspf_d3d_cl_t *e = &c->cmdlists[slot];
    uint64_t exp = handle_raw;
    (void)atomic_compare_exchange_strong_explicit(
        &e->handle_raw, &exp, 0u, memory_order_acq_rel, memory_order_relaxed);
}

void aspf_d3d_res_remove(uint64_t ctx, uint64_t handle_raw) {
    if (ctx == 0u || handle_raw == 0u) {
        return;
    }
    uint32_t idx = (uint32_t)handle_raw;
    if (idx >= ASPF_D3D_MAX_RESOURCES) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    aspf_d3d_res_t *e = &c->resources[idx];
    uint64_t exp = handle_raw;
    (void)atomic_compare_exchange_strong_explicit(
        &e->handle_raw, &exp, 0u, memory_order_acq_rel, memory_order_relaxed);
}

void aspf_d3d_cs_set_has_err(uint64_t ctx) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    atomic_store_explicit(&c->has_err, 1u, memory_order_release);
}

int32_t aspf_d3d_cs_is_idle(uint64_t ctx) {
    if (ctx == 0u) {
        return 1;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t h = atomic_load_explicit(&c->head, memory_order_acquire);
    uint64_t t = atomic_load_explicit(&c->tail, memory_order_acquire);
    return h == t ? 1 : 0;
}

void aspf_d3d_cs_shutdown(uint64_t ctx) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    atomic_store_explicit(&c->enabled, 0u, memory_order_seq_cst);
    atomic_store_explicit(&c->shutdown, 1u, memory_order_seq_cst);
    atomic_fetch_add_explicit(&c->wake_seq, 1u, memory_order_seq_cst);
    aspf_futex_wake_all_u32(&c->wake_seq);
    atomic_fetch_add_explicit(&c->done_seq, 1u, memory_order_seq_cst);
    aspf_futex_wake_all_u32(&c->done_seq);
}

static inline uint64_t d3d_heap_write_begin(aspf_d3d_ctx_t *c) {
    uint64_t s = atomic_load_explicit(&c->heap_seq, memory_order_relaxed);
    atomic_store_explicit(&c->heap_seq, s + 1u, memory_order_seq_cst);
    for (uint32_t i = 0u; i < ASPF_D3D_MAX_READERS; ++i) {
        while (atomic_load_explicit(&c->heap_readers[i].count, memory_order_seq_cst) != 0u) {
            aspf_cpu_yield();
        }
    }
    return s;
}

static inline void d3d_heap_write_end(aspf_d3d_ctx_t *c, uint64_t prev_seq) {
    atomic_store_explicit(&c->heap_seq, prev_seq + 2u, memory_order_release);
}

void aspf_d3d_cs_set_fence_get(uint64_t ctx, uint64_t fence_get_va, uint64_t fn_addr) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t s = d3d_heap_write_begin(c);
    c->fence_get_va = fence_get_va;
    c->fence_val_fn = (aspf_d3d_fence_val_fn)(uintptr_t)fn_addr;
    d3d_heap_write_end(c, s);
}

void aspf_d3d_fence_upsert(uint64_t ctx, uint64_t fence_va, uint64_t ev_raw) {
    if (ctx == 0u || fence_va == 0u || ev_raw == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t s = d3d_heap_write_begin(c);
    uint32_t n = c->fence_count;
    for (uint32_t i = 0u; i < n; ++i) {
        if (c->fences[i].va == fence_va) {
            c->fences[i].ev_raw = ev_raw;
            d3d_heap_write_end(c, s);
            return;
        }
    }
    if (n < ASPF_D3D_MAX_FENCES) {
        c->fences[n].va = fence_va;
        c->fences[n].ev_raw = ev_raw;
        c->fence_count = n + 1u;
    }
    d3d_heap_write_end(c, s);
}

void aspf_d3d_fence_remove(uint64_t ctx, uint64_t fence_va) {
    if (ctx == 0u || fence_va == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t s = d3d_heap_write_begin(c);
    uint32_t n = c->fence_count;
    for (uint32_t i = 0u; i < n; ++i) {
        if (c->fences[i].va == fence_va) {
            if (i + 1u < n) {
                c->fences[i] = c->fences[n - 1u];
            }
            c->fence_count = n - 1u;
            break;
        }
    }
    d3d_heap_write_end(c, s);
}

void aspf_d3d_fence_set_inhibit(uint64_t ctx, uint32_t bit, uint32_t set) {
    if (ctx == 0u || bit == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    if (set != 0u) {
        atomic_fetch_or_explicit(&c->fence_inhibit_mask, bit, memory_order_release);
    } else {
        atomic_fetch_and_explicit(&c->fence_inhibit_mask, ~bit, memory_order_release);
    }
}

int32_t aspf_d3d_cs_has_pending_desc_copies(uint64_t ctx) {
    if (ctx == 0u) {
        return 0;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t h = atomic_load_explicit(&c->pc_head, memory_order_acquire);
    uint64_t t = atomic_load_explicit(&c->pc_tail, memory_order_acquire);
    return h != t ? 1 : 0;
}

int32_t aspf_d3d_cs_src_conflicts_pending(uint64_t ctx, uint64_t cpu_ptr) {
    if (ctx == 0u || cpu_ptr == 0u) {
        return 0;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t t = atomic_load_explicit(&c->pc_tail, memory_order_acquire);
    uint64_t h = atomic_load_explicit(&c->pc_head, memory_order_acquire);
    if (h == t) {
        return 0;
    }
    if (h - t > ASPF_D3D_PENDING_COPY_CAP) {
        return 1;
    }
    for (uint64_t k = t; k < h; ++k) {
        const aspf_d3d_pending_copy_t *e = &c->pending_copies[k & ASPF_D3D_PENDING_COPY_MASK];
        if (cpu_ptr >= e->src_ptr && cpu_ptr < e->src_end) {
            return 1;
        }
    }
    atomic_thread_fence(memory_order_acquire);
    if (atomic_load_explicit(&c->pc_head, memory_order_acquire) - t > ASPF_D3D_PENDING_COPY_CAP) {
        return 1;
    }
    return 0;
}

void aspf_d3d_cs_note_flush(uint64_t ctx, uint64_t va) {
    if (ctx == 0u || va == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    if (!c->flush_stats_on) {
        return;
    }
    uint64_t h = atomic_load_explicit(&c->head, memory_order_acquire);
    uint64_t t = atomic_load_explicit(&c->tail, memory_order_acquire);
    if (h == t) {
        return;
    }
    for (uint32_t i = 0u; i < ASPF_D3D_FLUSH_HIST; ++i) {
        uint64_t cur = atomic_load_explicit(&c->flush_hist[i].va, memory_order_acquire);
        if (cur == va) {
            atomic_fetch_add_explicit(&c->flush_hist[i].count, 1u, memory_order_relaxed);
            return;
        }
        if (cur == 0u) {
            uint64_t exp = 0u;
            if (atomic_compare_exchange_strong_explicit(
                    &c->flush_hist[i].va, &exp, va, memory_order_acq_rel, memory_order_acquire)
                || exp == va) {
                atomic_fetch_add_explicit(&c->flush_hist[i].count, 1u, memory_order_relaxed);
                return;
            }
        }
    }
}

void aspf_d3d_cs_note_inplace(uint64_t ctx, uint64_t va) {
    if (ctx == 0u || va == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    if (!c->flush_stats_on) {
        return;
    }
    for (uint32_t i = 0u; i < ASPF_D3D_FLUSH_HIST; ++i) {
        uint64_t cur = atomic_load_explicit(&c->inplace_hist[i].va, memory_order_acquire);
        if (cur == va) {
            atomic_fetch_add_explicit(&c->inplace_hist[i].count, 1u, memory_order_relaxed);
            return;
        }
        if (cur == 0u) {
            uint64_t exp = 0u;
            if (atomic_compare_exchange_strong_explicit(
                    &c->inplace_hist[i].va, &exp, va, memory_order_acq_rel, memory_order_acquire)
                || exp == va) {
                atomic_fetch_add_explicit(&c->inplace_hist[i].count, 1u, memory_order_relaxed);
                return;
            }
        }
    }
}

void aspf_d3d_set_device(uint64_t ctx, uint64_t dev_va, uint64_t dev_handle_raw) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t s = d3d_heap_write_begin(c);
    atomic_store_explicit(&c->dev_va, dev_va, memory_order_relaxed);
    atomic_store_explicit(&c->dev_handle_raw, dev_handle_raw, memory_order_relaxed);
    if (dev_va == 0u) {
        c->fence_count = 0u;
        atomic_fetch_and_explicit(&c->fence_inhibit_mask, ~3u, memory_order_release);
        for (uint32_t i = 0u; i < ASPF_D3D_MAX_RESOURCES; ++i) {
            atomic_store_explicit(&c->resources[i].handle_raw, 0u, memory_order_relaxed);
            atomic_store_explicit(&c->resources[i].desc_valid, 0u, memory_order_relaxed);
        }
        for (uint32_t i = 0u; i < ASPF_D3D_MAX_DH; ++i) {
            atomic_store_explicit(&c->desc_heaps[i].handle_raw, 0u, memory_order_relaxed);
        }
        for (uint32_t i = 0u; i < ASPF_D3D_MAX_CL; ++i) {
            atomic_store_explicit(&c->cmdlists[i].handle_raw, 0u, memory_order_relaxed);
        }
    }
    d3d_heap_write_end(c, s);
}

void aspf_d3d_heap_upsert(
    uint64_t ctx,
    uint64_t cpu_base,
    uint64_t backing_ptr,
    uint64_t byte_len,
    uint32_t kind,
    uint32_t inc,
    uint32_t count,
    uint32_t shader_visible
) {
    if (ctx == 0u || cpu_base == 0u || backing_ptr == 0u || byte_len == 0u || inc == 0u || kind > 1u) {
        return;
    }
    if (cpu_base > UINT64_MAX - byte_len) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t s = d3d_heap_write_begin(c);
    uint32_t n = c->heap_count;
    uint32_t pos = 0u;
    while (pos < n && c->heaps[pos].cpu_base < cpu_base) {
        pos += 1u;
    }
    if (pos == n || c->heaps[pos].cpu_base != cpu_base) {
        if (n >= ASPF_D3D_MAX_HEAPS) {
            d3d_heap_write_end(c, s);
            return;
        }
        if (pos < n) {
            memmove(&c->heaps[pos + 1u], &c->heaps[pos], (size_t)(n - pos) * sizeof(aspf_d3d_heap_t));
        }
        c->heaps[pos].uav_bits = NULL;
        c->heaps[pos].uav_words = 0u;
        c->heap_count = n + 1u;
    } else {
        d3d_heap_free_uav_bits(&c->heaps[pos]);
    }
    aspf_d3d_heap_t *h = &c->heaps[pos];
    h->cpu_base = cpu_base;
    h->cpu_end = cpu_base + byte_len;
    h->backing_ptr = backing_ptr;
    h->kind = kind;
    h->inc = inc;
    h->count = count;
    h->shader_visible = shader_visible ? 1u : 0u;
    atomic_store_explicit(&h->uav_bounds, ASPF_D3D_UAV_BOUNDS_EMPTY, memory_order_relaxed);
    atomic_store_explicit(&h->uav_count, 0u, memory_order_relaxed);
    d3d_heap_write_end(c, s);
}

void aspf_d3d_heap_remove(uint64_t ctx, uint64_t cpu_base) {
    if (ctx == 0u || cpu_base == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint32_t n = c->heap_count;
    uint32_t pos = n;
    for (uint32_t i = 0u; i < n; ++i) {
        if (c->heaps[i].cpu_base == cpu_base) {
            pos = i;
            break;
        }
    }
    if (pos == n) {
        return;
    }
    uint64_t s = d3d_heap_write_begin(c);
    d3d_heap_free_uav_bits(&c->heaps[pos]);
    if (pos + 1u < n) {
        memmove(&c->heaps[pos], &c->heaps[pos + 1u], (size_t)(n - 1u - pos) * sizeof(aspf_d3d_heap_t));
    }
    c->heap_count = n - 1u;
    d3d_heap_write_end(c, s);
}

static aspf_d3d_heap_t *d3d_find_heap_mut(aspf_d3d_ctx_t *c, uint64_t cpu_base) {
    uint32_t lo = 0u;
    uint32_t hi = c->heap_count;
    while (lo < hi) {
        uint32_t mid = lo + ((hi - lo) >> 1);
        uint64_t mb = c->heaps[mid].cpu_base;
        if (cpu_base < mb) {
            hi = mid;
        } else if (cpu_base > mb) {
            lo = mid + 1u;
        } else {
            return &c->heaps[mid];
        }
    }
    return NULL;
}

static int d3d_heap_ensure_uav_bits(aspf_d3d_ctx_t *c, aspf_d3d_heap_t *h) {
    if (h->uav_bits != NULL) {
        return 1;
    }
    if (h->count == 0u) {
        return 0;
    }
    uint64_t w64 = ((uint64_t)h->count + 63ull) >> 6;
    if (w64 > UINT32_MAX) {
        return 0;
    }
    _Atomic uint64_t *bits = (_Atomic uint64_t *)calloc((size_t)w64, sizeof(_Atomic uint64_t));
    if (bits == NULL) {
        return 0;
    }
    uint64_t s = d3d_heap_write_begin(c);
    h->uav_bits = bits;
    h->uav_words = (uint32_t)w64;
    d3d_heap_write_end(c, s);
    return 1;
}

static inline int d3d_heap_has_uav_in_range(const aspf_d3d_heap_t *h, uint32_t start, uint32_t num) {
    if (num == 0u || atomic_load_explicit(&h->uav_count, memory_order_acquire) == 0u) {
        return 0;
    }
    uint64_t bounds = atomic_load_explicit(&h->uav_bounds, memory_order_acquire);
    uint32_t uav_min = (uint32_t)(bounds >> 32);
    uint32_t uav_max = (uint32_t)bounds;
    uint64_t end = (uint64_t)start + (uint64_t)num;
    if (uav_min > uav_max || end <= (uint64_t)uav_min || start > uav_max) {
        return 0;
    }
    if (h->uav_bits == NULL || h->uav_words == 0u) {
        return 1;
    }
    uint32_t w0 = start >> 6;
    uint32_t w1 = (uint32_t)((end - 1ull) >> 6);
    if (w1 >= h->uav_words) {
        return 1;
    }
    uint64_t m0 = ~0ull << (start & 63u);
    uint32_t rem = (uint32_t)(end & 63u);
    uint64_t m1 = rem == 0u ? ~0ull : ((1ull << rem) - 1ull);
    if (w0 == w1) {
        return (atomic_load_explicit(&h->uav_bits[w0], memory_order_acquire) & (m0 & m1)) != 0ull;
    }
    if ((atomic_load_explicit(&h->uav_bits[w0], memory_order_acquire) & m0) != 0ull) {
        return 1;
    }
    for (uint32_t w = w0 + 1u; w < w1; ++w) {
        if (atomic_load_explicit(&h->uav_bits[w], memory_order_acquire) != 0ull) {
            return 1;
        }
    }
    return (atomic_load_explicit(&h->uav_bits[w1], memory_order_acquire) & m1) != 0ull;
}

void aspf_d3d_heap_set_uav(uint64_t ctx, uint64_t cpu_base, uint32_t uav_count, uint32_t uav_min, uint32_t uav_max) {
    if (ctx == 0u || cpu_base == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    aspf_d3d_heap_t *h = d3d_find_heap_mut(c, cpu_base);
    if (h == NULL) {
        return;
    }
    uint64_t new_bounds = (uav_count == 0u)
        ? ASPF_D3D_UAV_BOUNDS_EMPTY
        : (((uint64_t)uav_min << 32) | (uint64_t)uav_max);
    uint32_t cur_cnt = atomic_load_explicit(&h->uav_count, memory_order_relaxed);
    uint64_t cur_bounds = atomic_load_explicit(&h->uav_bounds, memory_order_relaxed);
    if (cur_cnt == uav_count
        && cur_bounds == new_bounds
        && (uav_count != 0u || h->uav_bits == NULL)) {
        return;
    }
    if (uav_count == 0u) {
        atomic_store_explicit(&h->uav_count, 0u, memory_order_release);
        atomic_store_explicit(&h->uav_bounds, ASPF_D3D_UAV_BOUNDS_EMPTY, memory_order_release);
        if (h->uav_bits != NULL) {
            uint64_t s = d3d_heap_write_begin(c);
            d3d_heap_free_uav_bits(h);
            d3d_heap_write_end(c, s);
        }
        return;
    }
    atomic_store_explicit(&h->uav_bounds, new_bounds, memory_order_release);
    atomic_store_explicit(&h->uav_count, uav_count, memory_order_release);
}

void aspf_d3d_heap_set_uav_bit(uint64_t ctx, uint64_t cpu_base, uint32_t idx, uint32_t is_uav) {
    if (ctx == 0u || cpu_base == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    aspf_d3d_heap_t *h = d3d_find_heap_mut(c, cpu_base);
    if (h == NULL || h->kind != 0u || idx >= h->count) {
        return;
    }
    if (is_uav == 0u) {
        if (h->uav_bits == NULL) {
            return;
        }
        uint32_t w = idx >> 6;
        uint64_t bit = 1ull << (idx & 63u);
        atomic_fetch_and_explicit(&h->uav_bits[w], ~bit, memory_order_release);
        return;
    }
    if (h->uav_bits == NULL) {
        if (atomic_load_explicit(&h->uav_count, memory_order_relaxed) != 0u) {
            return; // already in conservative fallback mode after prior OOM
        }
        if (!d3d_heap_ensure_uav_bits(c, h)) {
            return;
        }
    }
    uint32_t w = idx >> 6;
    uint64_t bit = 1ull << (idx & 63u);
    atomic_fetch_or_explicit(&h->uav_bits[w], bit, memory_order_release);
}

void aspf_d3d_heap_copy_uav_bits(
    uint64_t ctx,
    uint64_t dst_base,
    uint32_t dst_idx,
    uint64_t src_base,
    uint32_t src_idx,
    uint32_t num
) {
    if (ctx == 0u || dst_base == 0u || src_base == 0u || num == 0u) {
        return;
    }
    if (dst_base == src_base && dst_idx == src_idx) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    aspf_d3d_heap_t *dst_h = d3d_find_heap_mut(c, dst_base);
    aspf_d3d_heap_t *src_h = d3d_find_heap_mut(c, src_base);
    if (dst_h == NULL || src_h == NULL || dst_h->kind != 0u || src_h->kind != 0u) {
        return;
    }
    if ((uint64_t)dst_idx + (uint64_t)num > (uint64_t)dst_h->count
        || (uint64_t)src_idx + (uint64_t)num > (uint64_t)src_h->count) {
        return;
    }
    if (atomic_load_explicit(&src_h->uav_count, memory_order_relaxed) != 0u && src_h->uav_bits == NULL) {
        if (dst_h->uav_bits != NULL) {
            uint64_t s = d3d_heap_write_begin(c);
            d3d_heap_free_uav_bits(dst_h);
            d3d_heap_write_end(c, s);
        }
        return;
    }
    int src_has = (src_h->uav_bits != NULL) && d3d_heap_has_uav_in_range(src_h, src_idx, num);
    if (!src_has && dst_h->uav_bits == NULL) {
        return;
    }
    if (src_has && dst_h->uav_bits == NULL) {
        if (atomic_load_explicit(&dst_h->uav_count, memory_order_relaxed) != 0u || !d3d_heap_ensure_uav_bits(c, dst_h)) {
            return;
        }
    }
    if (dst_h == src_h && dst_idx > src_idx) {
        for (uint32_t rem = num; rem > 0u; --rem) {
            uint32_t k = rem - 1u;
            uint32_t si = src_idx + k;
            uint32_t di = dst_idx + k;
            int bit_set = src_has
                && ((atomic_load_explicit(&src_h->uav_bits[si >> 6], memory_order_relaxed) >> (si & 63u)) & 1ull) != 0ull;
            uint64_t dm = 1ull << (di & 63u);
            if (bit_set) {
                atomic_fetch_or_explicit(&dst_h->uav_bits[di >> 6], dm, memory_order_release);
            } else {
                atomic_fetch_and_explicit(&dst_h->uav_bits[di >> 6], ~dm, memory_order_release);
            }
        }
    } else {
        for (uint32_t k = 0u; k < num; ++k) {
            uint32_t si = src_idx + k;
            uint32_t di = dst_idx + k;
            int bit_set = src_has
                && ((atomic_load_explicit(&src_h->uav_bits[si >> 6], memory_order_relaxed) >> (si & 63u)) & 1ull) != 0ull;
            uint64_t dm = 1ull << (di & 63u);
            if (bit_set) {
                atomic_fetch_or_explicit(&dst_h->uav_bits[di >> 6], dm, memory_order_release);
            } else {
                atomic_fetch_and_explicit(&dst_h->uav_bits[di >> 6], ~dm, memory_order_release);
            }
        }
    }
}

void aspf_d3d_heap_clear(uint64_t ctx) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t s = d3d_heap_write_begin(c);
    for (uint32_t i = 0u; i < c->heap_count; ++i) {
        d3d_heap_free_uav_bits(&c->heaps[i]);
    }
    c->heap_count = 0u;
    d3d_heap_write_end(c, s);
}

static inline const aspf_d3d_heap_t *d3d_lookup_heap(
    const aspf_d3d_ctx_t *c,
    aspf_d3d_mru_t *m,
    uint64_t ptr,
    uint32_t heap_type,
    int is_dst
) {
    int32_t *hint = is_dst ? &m->last_dst : &m->last_src;
    int32_t hidx = *hint;
    if (hidx >= 0) {
        const aspf_d3d_heap_t *hh = &c->heaps[hidx];
        if (ptr >= hh->cpu_base && ptr < hh->cpu_end && hh->kind == heap_type) {
            return hh;
        }
    }
    for (uint32_t k = 0u; k < 16u; ++k) {
        int32_t idx = m->idx[k];
        if (idx < 0) {
            break;
        }
        const aspf_d3d_heap_t *h = &c->heaps[idx];
        if (ptr >= h->cpu_base && ptr < h->cpu_end && h->kind == heap_type) {
            if (k > 0u) {
                for (uint32_t j = k; j > 0u; --j) {
                    m->idx[j] = m->idx[j - 1u];
                }
                m->idx[0] = idx;
            }
            *hint = idx;
            return h;
        }
    }
    uint32_t lo = 0u;
    uint32_t hi = c->heap_count;
    while (lo < hi) {
        uint32_t mid = lo + ((hi - lo) >> 1);
        const aspf_d3d_heap_t *h = &c->heaps[mid];
        if (ptr < h->cpu_base) {
            hi = mid;
        } else if (ptr >= h->cpu_end) {
            lo = mid + 1u;
        } else if (h->kind == heap_type) {
            for (uint32_t j = 15u; j > 0u; --j) {
                m->idx[j] = m->idx[j - 1u];
            }
            m->idx[0] = (int32_t)mid;
            *hint = (int32_t)mid;
            return h;
        } else {
            return NULL;
        }
    }
    return NULL;
}

static inline __attribute__((always_inline)) int d3d_diff_to_idx(uint64_t diff, uint32_t inc, uint32_t count, uint32_t *out_idx) {
    if (__builtin_expect(inc == 24u, 1)) {
        if (__builtin_expect((diff & 7u) != 0u, 0)) {
            return 0;
        }
        if (__builtin_expect(count < 0x10000000u && diff < (uint64_t)count * 24ull, 1)) {
            uint32_t q = (uint32_t)(diff >> 3) * 0xAAAAAAABu;
            if (__builtin_expect(q >= count, 0)) {
                return 0;
            }
            *out_idx = q;
            return 1;
        }
        uint64_t d8 = diff >> 3;
        uint64_t q = d8 * 0xAAAAAAAAAAAAAAABull;
        if (q >= count || q * 3ull != d8) {
            return 0;
        }
        *out_idx = (uint32_t)q;
        return 1;
    }
    if (inc == 0u || (diff % inc) != 0u) {
        return 0;
    }
    uint64_t q = diff / inc;
    if (q >= count) {
        return 0;
    }
    *out_idx = (uint32_t)q;
    return 1;
}

static inline uint64_t d3d_rd_u64(uint64_t addr) {
    uint64_t v = 0u;
    memcpy(&v, (const void *)(uintptr_t)addr, sizeof(v));
    return v;
}

static inline int d3d_ptr_ok(uint64_t addr, uint64_t len) {
    return addr >= 0x10000u && addr <= UINT64_MAX - len;
}

static inline uint64_t d3d_copy_pay(
    aspf_d3d_ctx_t *c,
    uint64_t *local_ph,
    uint64_t pt,
    uint64_t src,
    uint64_t len
) {
    if (len == 0u || len > ASPF_D3D_MAX_ONE_PAY || !d3d_ptr_ok(src, len)) {
        return 0u;
    }
    uint64_t al = (len + 7u) & ~7ull;
    uint64_t ph = *local_ph;
    uint64_t off = ph & ASPF_D3D_PAY_MASK;
    if (off + al > ASPF_D3D_PAY_CAP) {
        ph += (ASPF_D3D_PAY_CAP - off);
        off = 0u;
    }
    if (ph + al - pt > ASPF_D3D_PAY_CAP) {
        return 0u;
    }
    uint8_t *dst = c->payload + off;
    memcpy(dst, (const void *)(uintptr_t)src, (size_t)len);
    *local_ph = ph + al;
    return (uint64_t)(uintptr_t)dst;
}

static inline int d3d_try_lock_prod(aspf_d3d_ctx_t *c) {
    uint32_t expected = 0u;
    if (__builtin_expect(atomic_compare_exchange_strong_explicit(
            &c->prod_busy, &expected, 1u, memory_order_acquire, memory_order_relaxed), 1)) {
        return 1;
    }
    if (c->flush_stats_on) {
        atomic_fetch_add_explicit(&c->stat_prod_spin, 1u, memory_order_relaxed);
    }
    for (uint32_t k = 0u; k < ASPF_D3D_PROD_SPIN_ITERS; ++k) {
        aspf_cpu_pause();
        if (atomic_load_explicit(&c->prod_busy, memory_order_relaxed) == 0u) {
            expected = 0u;
            if (atomic_compare_exchange_strong_explicit(
                    &c->prod_busy, &expected, 1u, memory_order_acquire, memory_order_relaxed)) {
                return 1;
            }
        }
    }
    if (c->flush_stats_on) {
        atomic_fetch_add_explicit(&c->stat_prod_bail, 1u, memory_order_relaxed);
    }
    return 0;
}

static inline __attribute__((always_inline)) void d3d_reader_exit(_Atomic uint32_t *rcnt, int32_t rslot) {
    if (__builtin_expect(rslot < (int32_t)ASPF_D3D_SHARED_READER, 1)) {
        atomic_store_explicit(rcnt, 0u, memory_order_release);
    } else {
        atomic_fetch_sub_explicit(rcnt, 1u, memory_order_release);
    }
}

static inline __attribute__((always_inline)) _Atomic uint32_t *d3d_reader_enter(
    aspf_d3d_ctx_t *c,
    aspf_d3d_mru_t **out_m,
    int32_t *out_rslot
) {
    aspf_d3d_mru_t *m = &g_tls_heap_mru;
    int32_t rslot = m->reader_slot;
    if (__builtin_expect(rslot < 0, 0)) {
        uint32_t s = atomic_fetch_add_explicit(&g_d3d_reader_seed, 1u, memory_order_relaxed);
        rslot = (s < ASPF_D3D_SHARED_READER) ? (int32_t)s : (int32_t)ASPF_D3D_SHARED_READER;
        m->reader_slot = rslot;
    }
    _Atomic uint32_t *rcnt = &c->heap_readers[rslot].count;
    uint64_t seq = 0u;
    if (__builtin_expect(rslot < (int32_t)ASPF_D3D_SHARED_READER, 1)) {
#if defined(__aarch64__)
        uint32_t one = 1u;
        const _Atomic uint64_t *seq_ptr = &c->heap_seq;
        __asm__ __volatile__(
            "stlr %w[one], [%[rcnt]]\n\t"
            "ldar %[seq], [%[sp]]"
            : [seq] "=&r"(seq)
            : [one] "r"(one), [rcnt] "r"(rcnt), [sp] "r"(seq_ptr)
            : "memory"
        );
#else
        atomic_store_explicit(rcnt, 1u, memory_order_seq_cst);
        seq = atomic_load_explicit(&c->heap_seq, memory_order_seq_cst);
#endif
    } else {
        atomic_fetch_add_explicit(rcnt, 1u, memory_order_seq_cst);
        seq = atomic_load_explicit(&c->heap_seq, memory_order_seq_cst);
    }
    if (__builtin_expect((seq & 1u) != 0u, 0)) {
        d3d_reader_exit(rcnt, rslot);
        return NULL;
    }
    if (__builtin_expect(m->ctx != c || m->seq != seq, 0)) {
        m->ctx = c;
        m->seq = seq;
        m->dev_va = atomic_load_explicit(&c->dev_va, memory_order_relaxed);
        m->dev_handle = atomic_load_explicit(&c->dev_handle_raw, memory_order_relaxed);
        m->dst_c.heap = NULL;
        m->dst_c.cpu_base = 0u;
        m->dst_c.cpu_end = 0u;
        for (uint32_t k = 0u; k < ASPF_D3D_SRC_CACHE; ++k) {
            m->src_c[k].heap = NULL;
            m->src_c[k].cpu_base = 0u;
            m->src_c[k].cpu_end = 0u;
        }
        m->last_dst = -1;
        m->last_src = -1;
        for (uint32_t k = 0u; k < 16u; ++k) {
            m->idx[k] = -1;
        }
        m->last_fence_va = 0u;
        m->last_fence_ev = 0u;
        m->fence_streak = 0u;
    }
    *out_m = m;
    *out_rslot = rslot;
    return rcnt;
}

static inline __attribute__((always_inline)) void d3d_fill_heap_cache(aspf_d3d_heap_cache_t *hc, const aspf_d3d_heap_t *h) {
    hc->cpu_base = h->cpu_base;
    hc->cpu_end = h->cpu_end;
    hc->backing_ptr = h->backing_ptr;
    hc->heap = h;
    hc->kind = h->kind;
    hc->inc = h->inc;
    hc->count = h->count;
    hc->shader_visible = h->shader_visible;
}

static inline __attribute__((always_inline)) int d3d_pending_copy_overlaps_dst(const aspf_d3d_ctx_t *c, uint64_t dst_ptr, uint64_t dst_end) {
    uint64_t t = atomic_load_explicit(&c->pc_tail, memory_order_acquire);
    uint64_t h = atomic_load_explicit(&c->pc_head, memory_order_acquire);
    if (__builtin_expect(h == t, 1)) {
        return 0;
    }
    if (h - t > ASPF_D3D_PENDING_COPY_CAP) {
        return 1;
    }
    uint64_t mx = atomic_load_explicit(&c->pc_max_dst, memory_order_acquire);
    if (dst_ptr >= mx && atomic_load_explicit(&c->pc_tail, memory_order_acquire) == t) {
        return 0;
    }
    uint64_t mn = atomic_load_explicit(&c->pc_min_dst, memory_order_acquire);
    if (dst_end <= mn && atomic_load_explicit(&c->pc_tail, memory_order_acquire) == t) {
        return 0;
    }
    for (uint64_t k = t; k < h; ++k) {
        const aspf_d3d_pending_copy_t *e = &c->pending_copies[k & ASPF_D3D_PENDING_COPY_MASK];
        if (dst_ptr < e->dst_end && dst_end > e->dst_ptr) {
            return 1;
        }
    }
    atomic_thread_fence(memory_order_acquire);
    return (atomic_load_explicit(&c->pc_head, memory_order_acquire) - t > ASPF_D3D_PENDING_COPY_CAP) ? 1 : 0;
}

static inline int d3d_pending_copy_overlaps_any(const aspf_d3d_ctx_t *c, uint64_t ptr, uint64_t end) {
    uint64_t t = atomic_load_explicit(&c->pc_tail, memory_order_acquire);
    uint64_t h = atomic_load_explicit(&c->pc_head, memory_order_acquire);
    if (__builtin_expect(h == t, 1)) {
        return 0;
    }
    if (h - t > ASPF_D3D_PENDING_COPY_CAP) {
        return 1;
    }
    for (uint64_t k = t; k < h; ++k) {
        const aspf_d3d_pending_copy_t *e = &c->pending_copies[k & ASPF_D3D_PENDING_COPY_MASK];
        if ((ptr < e->dst_end && end > e->dst_ptr) || (ptr < e->src_end && end > e->src_ptr)) {
            return 1;
        }
    }
    atomic_thread_fence(memory_order_acquire);
    return (atomic_load_explicit(&c->pc_head, memory_order_acquire) - t > ASPF_D3D_PENDING_COPY_CAP) ? 1 : 0;
}

static uint64_t d3d_try_enqueue_copy_desc_simple(
    aspf_d3d_ctx_t *c,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t byte_len,
    uint64_t *ok_out
) {
    if (!d3d_try_lock_prod(c)) {
        if (c->flush_stats_on) {
            atomic_fetch_add_explicit(&c->stat_copy_bail, 1u, memory_order_relaxed);
        }
        return 0u;
    }
    uint64_t h = atomic_load_explicit(&c->head, memory_order_relaxed);
    uint64_t t = atomic_load_explicit(&c->tail, memory_order_acquire);
    uint64_t pc_h = atomic_load_explicit(&c->pc_head, memory_order_relaxed);
    uint64_t pc_t = atomic_load_explicit(&c->pc_tail, memory_order_acquire);
    if (h - t >= ASPF_D3D_RING_CAP
        || pc_h - pc_t >= ASPF_D3D_PENDING_COPY_CAP
        || atomic_load_explicit(&c->shutdown, memory_order_relaxed) != 0u
        || atomic_load_explicit(&c->enabled, memory_order_relaxed) == 0u
        || atomic_load_explicit(&c->trace_on, memory_order_relaxed) != 0u) {
        atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
        if (c->flush_stats_on) {
            atomic_fetch_add_explicit(&c->stat_copy_bail, 1u, memory_order_relaxed);
        }
        return 0u;
    }
    aspf_d3d_pending_copy_t *pe = &c->pending_copies[pc_h & ASPF_D3D_PENDING_COPY_MASK];
    uint64_t dst_end = r8 + byte_len;
    pe->dst_ptr = r8;
    pe->dst_end = dst_end;
    pe->src_ptr = r9;
    pe->src_end = r9 + byte_len;
    if (pc_h == pc_t) {
        c->pc_min_local = r8;
        c->pc_max_local = dst_end;
        atomic_store_explicit(&c->pc_min_dst, r8, memory_order_release);
        atomic_store_explicit(&c->pc_max_dst, dst_end, memory_order_release);
    } else {
        if (r8 < c->pc_min_local) {
            c->pc_min_local = r8;
            atomic_store_explicit(&c->pc_min_dst, r8, memory_order_release);
        }
        if (dst_end > c->pc_max_local) {
            c->pc_max_local = dst_end;
            atomic_store_explicit(&c->pc_max_dst, dst_end, memory_order_release);
        }
    }
    atomic_store_explicit(&c->pc_head, pc_h + 1u, memory_order_release);

    aspf_d3d_cmd_t *dst = &c->ring[h & ASPF_D3D_RING_MASK];
    dst->va = c->copy_desc_simple_va;
    dst->rcx = rcx;
    dst->rdx = rdx;
    dst->r8 = r8;
    dst->r9 = r9;
    dst->stack_args[0] = 0u;
    dst->stack_args[1] = 0u;
    dst->stack_args[2] = 0u;
    dst->pay_end = c->pay_head;
    dst->slot = 0x318u;
    dst->_pad = 0u;
    int check_wake = (h + 1u - t) >= ASPF_D3D_WAKE_BATCH;
    atomic_store_explicit(&c->head, h + 1u, check_wake ? memory_order_seq_cst : memory_order_release);
    int need_wake = check_wake && atomic_load_explicit(&c->cs_sleeping, memory_order_seq_cst) != 0u;
    atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
    if (need_wake) {
        atomic_fetch_add_explicit(&c->wake_seq, 1u, memory_order_release);
        aspf_futex_wake_one_u32(&c->wake_seq);
    }
    if (c->flush_stats_on) {
        atomic_fetch_add_explicit(&c->stat_copy_async, 1u, memory_order_relaxed);
    }
    *ok_out = 1u;
    return 0u;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_fence_get(
    uint64_t target_va,
    uint64_t fence_va,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)target_va;
    (void)rdx;
    (void)r8;
    (void)r9;
    (void)call_rsp;
    if (__builtin_expect(fence_va < 0x10000u || c->fence_val_fn == NULL
        || atomic_load_explicit(&c->fence_inhibit_mask, memory_order_acquire) != 0u, 0)) {
        if (c->flush_stats_on) {
            atomic_fetch_add_explicit(&c->stat_fence_bail, 1u, memory_order_relaxed);
        }
        return 0u;
    }
    aspf_d3d_mru_t *m = NULL;
    int32_t rslot = 0;
    _Atomic uint32_t *rcnt = d3d_reader_enter(c, &m, &rslot);
    if (__builtin_expect(rcnt == NULL, 0)) {
        if (c->flush_stats_on) {
            atomic_fetch_add_explicit(&c->stat_fence_bail, 1u, memory_order_relaxed);
        }
        return 0u;
    }
    uint64_t ev_raw = 0u;
    int same_fence = (m->last_fence_va == fence_va && m->last_fence_ev != 0u);
    if (__builtin_expect(same_fence, 1)) {
        ev_raw = m->last_fence_ev;
    } else {
        uint32_t n = c->fence_count;
        for (uint32_t i = 0u; i < n; ++i) {
            if (c->fences[i].va == fence_va) {
                ev_raw = c->fences[i].ev_raw;
                break;
            }
        }
        if (ev_raw != 0u) {
            m->last_fence_va = fence_va;
            m->last_fence_ev = ev_raw;
            m->fence_streak = 0u;
        }
    }
    if (__builtin_expect(ev_raw == 0u, 0)) {
        d3d_reader_exit(rcnt, rslot);
        if (c->flush_stats_on) {
            atomic_fetch_add_explicit(&c->stat_fence_bail, 1u, memory_order_relaxed);
        }
        return 0u;
    }
    aspf_d3d_fence_val_fn fn = c->fence_val_fn;
    uint64_t val = fn(ev_raw);
    d3d_reader_exit(rcnt, rslot);
    if (val == UINT64_MAX) {
        if (c->flush_stats_on) {
            atomic_fetch_add_explicit(&c->stat_fence_bail, 1u, memory_order_relaxed);
        }
        return 0u;
    }
    if (same_fence && val == m->last_fence_val) {
        m->fence_streak += 1u;
        if (m->fence_streak >= ASPF_D3D_FENCE_STREAK_MAX) {
            m->fence_streak = 0u;
            if (c->flush_stats_on) {
                atomic_fetch_add_explicit(&c->stat_fence_bail, 1u, memory_order_relaxed);
            }
            return 0u;
        }
        if (m->fence_streak >= 8u) {
            uint32_t shift = (m->fence_streak >> 3u);
            if (shift > 4u) {
                shift = 4u;
            }
            uint32_t spins = 1u << shift;
            for (uint32_t si = 0u; si < spins; ++si) {
                aspf_cpu_pause();
            }
        }
    } else {
        m->last_fence_val = val;
        m->fence_streak = 1u;
    }
    if (c->flush_stats_on) {
        atomic_fetch_add_explicit(&c->stat_fence_fast, 1u, memory_order_relaxed);
    }
    *ok_out = 1u;
    return val;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_copy_descriptors_simple(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)target_va;
    if (__builtin_expect(!d3d_ptr_ok(call_rsp, 0x28u), 0)) {
        return 0u;
    }
    uint32_t heap_type = (uint32_t)d3d_rd_u64(call_rsp + 0x20u);
    if (__builtin_expect(heap_type > 1u, 0)) {
        return 0u;
    }
    uint32_t num = (uint32_t)rdx;
    aspf_d3d_mru_t *m = NULL;
    int32_t rslot = 0;
    _Atomic uint32_t *rcnt = d3d_reader_enter(c, &m, &rslot);
    if (__builtin_expect(rcnt == NULL, 0)) {
        return 0u;
    }
    if (__builtin_expect(m->dev_va == 0u || rcx != m->dev_va || !d3d_ptr_ok(rcx, 16u) || d3d_rd_u64(rcx + 8u) != m->dev_handle, 0)) {
        d3d_reader_exit(rcnt, rslot);
        return 0u;
    }
    if (__builtin_expect(num == 0u || r8 == 0u || r9 == 0u, 0)) {
        d3d_reader_exit(rcnt, rslot);
        *ok_out = 1u;
        return 0u;
    }
    aspf_d3d_heap_cache_t dc = m->dst_c;
    if (__builtin_expect(!(dc.heap != NULL && r8 >= dc.cpu_base && r8 < dc.cpu_end && dc.kind == heap_type), 0)) {
        const aspf_d3d_heap_t *dh = d3d_lookup_heap(c, m, r8, heap_type, 1);
        if (dh == NULL) {
            d3d_reader_exit(rcnt, rslot);
            return 0u;
        }
        d3d_fill_heap_cache(&m->dst_c, dh);
        dc = m->dst_c;
    }
    aspf_d3d_heap_cache_t sc = m->src_c[0];
    if (__builtin_expect(!(sc.heap != NULL && r9 >= sc.cpu_base && r9 < sc.cpu_end && sc.kind == heap_type), 0)) {
        int found = 0;
        for (uint32_t k = 1u; k < ASPF_D3D_SRC_CACHE; ++k) {
            aspf_d3d_heap_cache_t cand = m->src_c[k];
            if (cand.heap != NULL && r9 >= cand.cpu_base && r9 < cand.cpu_end && cand.kind == heap_type) {
                for (uint32_t j = k; j > 0u; --j) {
                    m->src_c[j] = m->src_c[j - 1u];
                }
                m->src_c[0] = cand;
                sc = cand;
                found = 1;
                break;
            }
        }
        if (!found) {
            const aspf_d3d_heap_t *sh = d3d_lookup_heap(c, m, r9, heap_type, 0);
            if (sh == NULL) {
                d3d_reader_exit(rcnt, rslot);
                return 0u;
            }
            for (uint32_t j = ASPF_D3D_SRC_CACHE - 1u; j > 0u; --j) {
                m->src_c[j] = m->src_c[j - 1u];
            }
            d3d_fill_heap_cache(&m->src_c[0], sh);
            sc = m->src_c[0];
        }
    }
    if (__builtin_expect(sc.shader_visible != 0u, 0)) {
        d3d_reader_exit(rcnt, rslot);
        return 0u;
    }
    uint64_t dst_diff = r8 - dc.cpu_base;
    uint64_t src_diff = r9 - sc.cpu_base;
    uint32_t dst_idx = 0u;
    uint32_t src_idx = 0u;
    if (__builtin_expect(!d3d_diff_to_idx(dst_diff, dc.inc, dc.count, &dst_idx)
        || !d3d_diff_to_idx(src_diff, sc.inc, sc.count, &src_idx)
        || (uint64_t)dst_idx + (uint64_t)num > (uint64_t)dc.count
        || (uint64_t)src_idx + (uint64_t)num > (uint64_t)sc.count, 0)) {
        d3d_reader_exit(rcnt, rslot);
        return 0u;
    }
    uint64_t byte_len = (uint64_t)num * (uint64_t)dc.inc;
    if (__builtin_expect(heap_type == 0u, 1)) {
        int dst_sv = (dc.shader_visible != 0u);
        int overlaps_pc = dst_sv && d3d_pending_copy_overlaps_dst(c, r8, r8 + byte_len);
        if (__builtin_expect(overlaps_pc
            || d3d_heap_has_uav_in_range(sc.heap, src_idx, num)
            || d3d_heap_has_uav_in_range(dc.heap, dst_idx, num), 0)) {
            d3d_reader_exit(rcnt, rslot);
            if (dst_sv) {
                return d3d_try_enqueue_copy_desc_simple(c, rcx, rdx, r8, r9, byte_len, ok_out);
            }
            if (c->flush_stats_on) {
                atomic_fetch_add_explicit(&c->stat_copy_bail, 1u, memory_order_relaxed);
            }
            return 0u;
        }
    }
    uint8_t *dp = (uint8_t *)(uintptr_t)(dc.backing_ptr + dst_diff);
    const uint8_t *sp = (const uint8_t *)(uintptr_t)(sc.backing_ptr + src_diff);
    if (__builtin_expect(num == 1u && dc.inc == 24u, 1)) {
        uint64_t w0, w1, w2;
        memcpy(&w0, sp, 8u);
        memcpy(&w1, sp + 8u, 8u);
        memcpy(&w2, sp + 16u, 8u);
        memcpy(dp, &w0, 8u);
        memcpy(dp + 8u, &w1, 8u);
        memcpy(dp + 16u, &w2, 8u);
    } else if (dc.heap != sc.heap) {
        if (byte_len <= 512u && (byte_len & 7u) == 0u) {
            uint64_t rem = byte_len;
            while (rem >= 32u) {
                uint64_t w0, w1, w2, w3;
                memcpy(&w0, sp, 8u);
                memcpy(&w1, sp + 8u, 8u);
                memcpy(&w2, sp + 16u, 8u);
                memcpy(&w3, sp + 24u, 8u);
                memcpy(dp, &w0, 8u);
                memcpy(dp + 8u, &w1, 8u);
                memcpy(dp + 16u, &w2, 8u);
                memcpy(dp + 24u, &w3, 8u);
                sp += 32u;
                dp += 32u;
                rem -= 32u;
                __asm__ __volatile__("" : "+r"(sp), "+r"(dp) : : "memory");
            }
            while (rem >= 8u) {
                uint64_t w0;
                memcpy(&w0, sp, 8u);
                memcpy(dp, &w0, 8u);
                sp += 8u;
                dp += 8u;
                rem -= 8u;
                __asm__ __volatile__("" : "+r"(sp), "+r"(dp) : : "memory");
            }
        } else {
            memcpy(dp, sp, (size_t)byte_len);
        }
    } else {
        memmove(dp, sp, (size_t)byte_len);
    }
    d3d_reader_exit(rcnt, rslot);
    if (__builtin_expect(c->flush_stats_on, 0)) {
        atomic_fetch_add_explicit(&c->stat_copy_fast, 1u, memory_order_relaxed);
    }
    *ok_out = 1u;
    return 0u;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_create_cbv(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)target_va;
    (void)r9;
    (void)call_rsp;
    uint64_t loc = 0u;
    uint32_t size = 0u;
    if (rdx != 0u) {
        if (!d3d_ptr_ok(rdx, 12u)) {
            return 0u;
        }
        loc = d3d_rd_u64(rdx);
        memcpy(&size, (const void *)(uintptr_t)(rdx + 8u), sizeof(size));
        if (!(loc == 0u && size == 0u)) {
            if (loc == 0u || size == 0u || (loc & 255u) != 0u || (size & 255u) != 0u) {
                return 0u;
            }
        }
    }
    if (r8 == 0u) {
        return 0u;
    }
    aspf_d3d_mru_t *m = NULL;
    int32_t rslot = 0;
    _Atomic uint32_t *rcnt = d3d_reader_enter(c, &m, &rslot);
    if (rcnt == NULL) {
        return 0u;
    }
    if (m->dev_va == 0u || rcx != m->dev_va || !d3d_ptr_ok(rcx, 16u) || d3d_rd_u64(rcx + 8u) != m->dev_handle) {
        d3d_reader_exit(rcnt, rslot);
        return 0u;
    }
    aspf_d3d_heap_cache_t dc = m->dst_c;
    if (!(dc.heap != NULL && r8 >= dc.cpu_base && r8 < dc.cpu_end && dc.kind == 0u)) {
        const aspf_d3d_heap_t *dh = d3d_lookup_heap(c, m, r8, 0u, 1);
        if (dh == NULL) {
            d3d_reader_exit(rcnt, rslot);
            return 0u;
        }
        d3d_fill_heap_cache(&m->dst_c, dh);
        dc = m->dst_c;
    }
    uint64_t diff = r8 - dc.cpu_base;
    uint32_t idx = 0u;
    if (dc.inc != 24u || !d3d_diff_to_idx(diff, 24u, dc.count, &idx)) {
        d3d_reader_exit(rcnt, rslot);
        return 0u;
    }
    if (d3d_pending_copy_overlaps_any(c, r8, r8 + 24u) || d3d_heap_has_uav_in_range(dc.heap, idx, 1u)) {
        d3d_reader_exit(rcnt, rslot);
        return 0u;
    }
    uint8_t *dp = (uint8_t *)(uintptr_t)(dc.backing_ptr + diff);
    uint64_t w0 = loc;
    uint64_t w1 = 0u;
    uint64_t w2 = (uint64_t)size;
    memcpy(dp, &w0, 8u);
    memcpy(dp + 8u, &w1, 8u);
    memcpy(dp + 16u, &w2, 8u);
    d3d_reader_exit(rcnt, rslot);
    *ok_out = 1u;
    return 0u;
}

static inline int d3d_lookup_res(const aspf_d3d_ctx_t *c, uint64_t rcx, uint64_t *out_gpu_va, uint64_t *out_cpu_ptr, aspf_d3d_res_t **out_e, uint64_t *out_h) {
    if (!d3d_ptr_ok(rcx, 16u)) {
        return 0;
    }
    uint64_t h = d3d_rd_u64(rcx + 8u);
    uint32_t idx = (uint32_t)h;
    if (h == 0u || idx >= ASPF_D3D_MAX_RESOURCES) {
        return 0;
    }
    aspf_d3d_res_t *e = (aspf_d3d_res_t *)&c->resources[idx];
    uint64_t h1 = atomic_load_explicit(&e->handle_raw, memory_order_acquire);
    if (h1 != h) {
        return 0;
    }
    uint64_t rva = e->res_va;
    uint64_t gva = e->gpu_va;
    uint64_t cptr = e->cpu_ptr;
    atomic_thread_fence(memory_order_acquire);
    if (rva != rcx || atomic_load_explicit(&e->handle_raw, memory_order_relaxed) != h) {
        return 0;
    }
    *out_gpu_va = gva;
    *out_cpu_ptr = cptr;
    *out_e = e;
    *out_h = h;
    return 1;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_res_map(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)target_va;
    (void)r8;
    (void)call_rsp;
    if ((uint32_t)rdx != 0u) {
        return 0u;
    }
    uint64_t gva = 0u, cptr = 0u, h = 0u;
    aspf_d3d_res_t *e = NULL;
    if (!d3d_lookup_res(c, rcx, &gva, &cptr, &e, &h) || cptr == 0u) {
        return 0u;
    }
    uint32_t prev = atomic_fetch_add_explicit(&e->map_count, 1u, memory_order_relaxed);
    if (prev == UINT32_MAX || atomic_load_explicit(&e->handle_raw, memory_order_acquire) != h) {
        atomic_fetch_sub_explicit(&e->map_count, 1u, memory_order_relaxed);
        return 0u;
    }
    if (r9 != 0u) {
        if (!d3d_ptr_ok(r9, 8u)) {
            atomic_fetch_sub_explicit(&e->map_count, 1u, memory_order_relaxed);
            return 0u;
        }
        memcpy((void *)(uintptr_t)r9, &cptr, sizeof(cptr));
    }
    *ok_out = 1u;
    return 0u; // S_OK
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_res_unmap(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)target_va;
    (void)r8;
    (void)r9;
    (void)call_rsp;
    if ((uint32_t)rdx != 0u) {
        return 0u;
    }
    uint64_t gva = 0u, cptr = 0u, h = 0u;
    aspf_d3d_res_t *e = NULL;
    if (!d3d_lookup_res(c, rcx, &gva, &cptr, &e, &h) || cptr == 0u) {
        return 0u;
    }
    uint32_t cur = atomic_load_explicit(&e->map_count, memory_order_relaxed);
    while (cur > 0u) {
        if (atomic_compare_exchange_weak_explicit(
                &e->map_count, &cur, cur - 1u, memory_order_release, memory_order_relaxed)) {
            if (atomic_load_explicit(&e->handle_raw, memory_order_acquire) != h) {
                return 0u;
            }
            *ok_out = 1u;
            return 0u;
        }
    }
    return 0u;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_res_gpu_va(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)target_va;
    (void)rdx;
    (void)r8;
    (void)r9;
    (void)call_rsp;
    uint64_t gva = 0u, cptr = 0u, h = 0u;
    aspf_d3d_res_t *e = NULL;
    if (!d3d_lookup_res(c, rcx, &gva, &cptr, &e, &h)) {
        return 0u;
    }
    *ok_out = 1u;
    return gva;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_dev_inc_size(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)target_va;
    (void)r8;
    (void)r9;
    (void)call_rsp;
    aspf_d3d_mru_t *m = NULL;
    int32_t rslot = 0;
    _Atomic uint32_t *rcnt = d3d_reader_enter(c, &m, &rslot);
    if (__builtin_expect(rcnt == NULL, 0)) {
        return 0u;
    }
    int ok = (m->dev_va != 0u && rcx == m->dev_va && d3d_ptr_ok(rcx, 16u) && d3d_rd_u64(rcx + 8u) == m->dev_handle);
    d3d_reader_exit(rcnt, rslot);
    if (!ok) {
        return 0u;
    }
    uint32_t ht = (uint32_t)rdx;
    *ok_out = 1u;
    if (ht <= 1u) {
        return 24u;
    }
    if (ht <= 3u) {
        return (uint64_t)c->target_desc_inc;
    }
    return 0u;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_res_desc(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)target_va;
    (void)r8;
    (void)r9;
    (void)call_rsp;
    if (rdx == 0u || !d3d_ptr_ok(rdx, 56u)) {
        return 0u;
    }
    uint64_t gva = 0u, cptr = 0u, h = 0u;
    aspf_d3d_res_t *e = NULL;
    if (!d3d_lookup_res(c, rcx, &gva, &cptr, &e, &h)) {
        return 0u;
    }
    if (atomic_load_explicit(&e->desc_valid, memory_order_acquire) == 0u) {
        return 0u;
    }
    const uint8_t *src = c->res_desc[(uint32_t)h];
    uint64_t t0, t1, t2, t3, t4, t5, t6;
    memcpy(&t0, src, 8u);
    memcpy(&t1, src + 8u, 8u);
    memcpy(&t2, src + 16u, 8u);
    memcpy(&t3, src + 24u, 8u);
    memcpy(&t4, src + 32u, 8u);
    memcpy(&t5, src + 40u, 8u);
    memcpy(&t6, src + 48u, 8u);
    atomic_thread_fence(memory_order_acquire);
    if (atomic_load_explicit(&e->handle_raw, memory_order_relaxed) != h) {
        return 0u;
    }
    uint8_t *dst = (uint8_t *)(uintptr_t)rdx;
    memcpy(dst, &t0, 8u);
    memcpy(dst + 8u, &t1, 8u);
    memcpy(dst + 16u, &t2, 8u);
    memcpy(dst + 24u, &t3, 8u);
    memcpy(dst + 32u, &t4, 8u);
    memcpy(dst + 40u, &t5, 8u);
    memcpy(dst + 48u, &t6, 8u);
    *ok_out = 1u;
    return rdx;
}

static inline int d3d_lookup_dh(const aspf_d3d_ctx_t *c, uint64_t rcx, aspf_d3d_dh_t *out) {
    if (!d3d_ptr_ok(rcx, 16u)) {
        return 0;
    }
    uint64_t h = d3d_rd_u64(rcx + 8u);
    if (h == 0u) {
        return 0;
    }
    const aspf_d3d_dh_t *e = &c->desc_heaps[(uint32_t)h & ASPF_D3D_DH_MASK];
    if (atomic_load_explicit(&e->handle_raw, memory_order_acquire) != h) {
        return 0;
    }
    out->dh_va = e->dh_va;
    out->cpu_base = e->cpu_base;
    out->gpu_base = e->gpu_base;
    out->type = e->type;
    out->num_desc = e->num_desc;
    out->flags = e->flags;
    out->node_mask = e->node_mask;
    atomic_thread_fence(memory_order_acquire);
    return (out->dh_va == rcx && atomic_load_explicit(&e->handle_raw, memory_order_relaxed) == h) ? 1 : 0;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_dh_desc(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)target_va;
    (void)r8;
    (void)r9;
    (void)call_rsp;
    if (rdx == 0u || !d3d_ptr_ok(rdx, 16u)) {
        return 0u;
    }
    aspf_d3d_dh_t snap;
    if (!d3d_lookup_dh(c, rcx, &snap)) {
        return 0u;
    }
    uint64_t lo = (uint64_t)snap.type | ((uint64_t)snap.num_desc << 32u);
    uint64_t hi = (uint64_t)snap.flags | ((uint64_t)snap.node_mask << 32u);
    uint8_t *dst = (uint8_t *)(uintptr_t)rdx;
    memcpy(dst, &lo, 8u);
    memcpy(dst + 8u, &hi, 8u);
    *ok_out = 1u;
    return rdx;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_dh_handle(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)r8;
    (void)r9;
    (void)call_rsp;
    if (rdx == 0u || !d3d_ptr_ok(rdx, 8u)) {
        return 0u;
    }
    aspf_d3d_dh_t snap;
    if (!d3d_lookup_dh(c, rcx, &snap)) {
        return 0u;
    }
    uint64_t val = (target_va == c->dh_gpu_va) ? snap.gpu_base : snap.cpu_base;
    memcpy((void *)(uintptr_t)rdx, &val, 8u);
    *ok_out = 1u;
    return rdx;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_cl_get_type(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    (void)target_va;
    (void)rdx;
    (void)r8;
    (void)r9;
    (void)call_rsp;
    if (!d3d_ptr_ok(rcx, 16u)) {
        return 0u;
    }
    uint64_t h = d3d_rd_u64(rcx + 8u);
    if (h == 0u) {
        return 0u;
    }
    const aspf_d3d_cl_t *e = &c->cmdlists[(uint32_t)h & ASPF_D3D_CL_MASK];
    if (atomic_load_explicit(&e->handle_raw, memory_order_acquire) != h) {
        return 0u;
    }
    uint64_t cva = e->cl_va;
    uint32_t lt = e->list_type;
    atomic_thread_fence(memory_order_acquire);
    if (cva != rcx || atomic_load_explicit(&e->handle_raw, memory_order_relaxed) != h) {
        return 0u;
    }
    *ok_out = 1u;
    return (uint64_t)lt;
}

__attribute__((noinline, visibility("hidden"))) uint64_t d3d_try_enqueue_cmd(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    aspf_d3d_ctx_t *c,
    uint64_t *ok_out
) {
    uint32_t slot = 0u;
    uint32_t n_stack = 0u;
    int has_pay = 0;
    int is_eager_wake = 0;
    if (target_va >= c->cl_base && target_va < c->cl_end && (target_va & 15u) == 0u) {
        slot = (uint32_t)((target_va - c->cl_base) >> 4);
        if (slot == 56u || slot == 57u || slot == 58u) {
            *ok_out = 1u;
            return 0u;
        }
        if (slot == 26u && (uint32_t)rdx == 0u) {
            *ok_out = 1u;
            return 0u;
        }
        switch (slot) {
            case 9u: // Close(this) -> S_OK
                if (atomic_load_explicit(&c->has_err, memory_order_relaxed) != 0u || !d3d_ptr_ok(rcx, 8u)) {
                    return 0u;
                }
                is_eager_wake = 1;
                break;
            case 10u: // Reset(this, pAllocator, pInitialState) -> S_OK
                if (atomic_load_explicit(&c->has_err, memory_order_relaxed) != 0u
                    || !d3d_ptr_ok(rcx, 8u) || !d3d_ptr_ok(rdx, 8u)) {
                    return 0u;
                }
                break;
            case 11u: case 14u: case 17u: case 20u: case 24u: case 25u:
            case 29u: case 30u: case 31u: case 32u: case 33u: case 34u:
            case 37u: case 38u: case 39u: case 40u: case 41u: case 42u:
            case 52u: case 53u: case 55u: case 79u: case 81u:
                break;
            case 51u:
                if (r8 != 0u) {
                    return 0u;
                }
                break;
            case 12u:
                n_stack = 1u;
                break;
            case 13u: case 15u: case 19u:
                n_stack = 2u;
                break;
            case 54u:
                n_stack = 3u;
                break;
            case 59u:
                n_stack = 3u;
                is_eager_wake = 1;
                break;
            case 16u: case 49u: case 50u:
                n_stack = 3u;
                has_pay = 1;
                break;
            case 35u: case 36u: case 46u: case 48u:
                n_stack = 1u;
                has_pay = 1;
                break;
            case 21u: case 22u: case 23u: case 26u: case 28u: case 43u: case 44u:
                has_pay = 1;
                break;
            default:
                return 0u;
        }
    } else if (target_va == c->q_ecl_va && target_va != 0u) {
        if (!d3d_ptr_ok(rcx, 8u)) {
            return 0u;
        }
        uint32_t n = (uint32_t)rdx;
        if (n > 128u || (n > 0u && !d3d_ptr_ok(r8, (uint64_t)n * 8u))) {
            return 0u;
        }
        slot = 0x10Au;
        has_pay = (n > 0u) ? 1 : 0;
        is_eager_wake = 1;
    } else if (c->q_sig_va >= 48u && target_va >= c->q_sig_va - 48u && target_va < c->q_sig_va && (target_va & 15u) == 0u) {
        // ID3D12CommandQueue::{SetMarker, BeginEvent, EndEvent} (slots 11..13) are no-ops.
        *ok_out = 1u;
        return 0u;
    } else if ((target_va == c->q_sig_va || target_va == c->q_wait_va) && target_va != 0u) {
        if (atomic_load_explicit(&c->has_err, memory_order_relaxed) != 0u
            || !d3d_ptr_ok(rcx, 8u) || !d3d_ptr_ok(rdx, 8u)) {
            return 0u;
        }
        slot = (target_va == c->q_sig_va) ? 0x10Eu : 0x10Fu;
        is_eager_wake = 1;
    } else if (target_va == c->al_reset_va && target_va != 0u) {
        if (atomic_load_explicit(&c->has_err, memory_order_relaxed) != 0u || !d3d_ptr_ok(rcx, 8u)) {
            return 0u;
        }
        slot = 0x208u;
    } else {
        return 0u;
    }
    uint64_t sa0 = 0u;
    uint64_t sa1 = 0u;
    uint64_t sa2 = 0u;
    if (n_stack > 0u) {
        uint64_t need = 0x20u + (uint64_t)n_stack * 8u;
        if (!d3d_ptr_ok(call_rsp, need)) {
            return 0u;
        }
        sa0 = d3d_rd_u64(call_rsp + 0x20u);
        if (n_stack >= 2u) {
            sa1 = d3d_rd_u64(call_rsp + 0x28u);
        }
        if (n_stack >= 3u) {
            sa2 = d3d_rd_u64(call_rsp + 0x30u);
        }
    }
    if (!d3d_try_lock_prod(c)) {
        return 0u;
    }
    uint64_t h = atomic_load_explicit(&c->head, memory_order_relaxed);
    uint64_t t = atomic_load_explicit(&c->tail, memory_order_acquire);
    if (h - t >= ASPF_D3D_RING_CAP) {
        atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
        return 0u;
    }
    uint64_t local_ph = c->pay_head;
    if (has_pay) {
        uint64_t pt = atomic_load_explicit(&c->pay_tail, memory_order_acquire);
        uint64_t cp = 0u;
        switch (slot) {
            case 16u: // CopyTextureRegion(this, pDst, x, y, z, pSrc, pSrcBox)
                cp = d3d_copy_pay(c, &local_ph, pt, rdx, 48u);
                if (cp == 0u) { goto bail_pay; }
                rdx = cp;
                cp = d3d_copy_pay(c, &local_ph, pt, sa1, 48u);
                if (cp == 0u) { goto bail_pay; }
                sa1 = cp;
                if (sa2 != 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, sa2, 24u);
                    if (cp == 0u) { goto bail_pay; }
                    sa2 = cp;
                }
                break;
            case 21u: { // RSSetViewports(this, n, pVps)
                uint32_t n = (uint32_t)rdx;
                if (n > 16u) { goto bail_pay; }
                if (n > 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, r8, (uint64_t)n * 24u);
                    if (cp == 0u) { goto bail_pay; }
                    r8 = cp;
                }
                break;
            }
            case 22u: { // RSSetScissorRects(this, n, pRects)
                uint32_t n = (uint32_t)rdx;
                if (n > 16u) { goto bail_pay; }
                if (n > 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, r8, (uint64_t)n * 16u);
                    if (cp == 0u) { goto bail_pay; }
                    r8 = cp;
                }
                break;
            }
            case 23u: // OMSetBlendFactor(this, pFactor)
                if (rdx != 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, rdx, 16u);
                    if (cp == 0u) { goto bail_pay; }
                    rdx = cp;
                }
                break;
            case 26u: { // ResourceBarrier(this, n, pBarriers)
                uint32_t n = (uint32_t)rdx;
                if (n > 128u) { goto bail_pay; }
                cp = d3d_copy_pay(c, &local_ph, pt, r8, (uint64_t)n * 32u);
                if (cp == 0u) { goto bail_pay; }
                r8 = cp;
                break;
            }
            case 28u: { // SetDescriptorHeaps(this, n, ppHeaps)
                uint32_t n = (uint32_t)rdx;
                if (n > 16u) { goto bail_pay; }
                if (n > 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, r8, (uint64_t)n * 8u);
                    if (cp == 0u) { goto bail_pay; }
                    r8 = cp;
                }
                break;
            }
            case 35u: case 36u: { // Set{Compute,Graphics}Root32BitConstants(this, param, n, pSrc, dstOff)
                uint32_t n = (uint32_t)r8;
                if (n > 1024u) { goto bail_pay; }
                if (n > 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, r9, (uint64_t)n * 4u);
                    if (cp == 0u) { goto bail_pay; }
                    r9 = cp;
                }
                break;
            }
            case 43u: // IASetIndexBuffer(this, pView)
                if (rdx != 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, rdx, 16u);
                    if (cp == 0u) { goto bail_pay; }
                    rdx = cp;
                }
                break;
            case 44u: { // IASetVertexBuffers(this, start, n, pViews)
                uint32_t n = (uint32_t)r8;
                if (n > 32u) { goto bail_pay; }
                if (n > 0u && r9 != 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, r9, (uint64_t)n * 16u);
                    if (cp == 0u) { goto bail_pay; }
                    r9 = cp;
                }
                break;
            }
            case 46u: { // OMSetRenderTargets(this, n, pRtvs, single, pDsv)
                uint32_t n = (uint32_t)rdx;
                if (n > 8u) { goto bail_pay; }
                if (n > 0u) {
                    uint32_t cnt = ((uint32_t)r9 != 0u) ? 1u : n;
                    cp = d3d_copy_pay(c, &local_ph, pt, r8, (uint64_t)cnt * 8u);
                    if (cp == 0u) { goto bail_pay; }
                    r8 = cp;
                }
                if (sa0 != 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, sa0, 8u);
                    if (cp == 0u) { goto bail_pay; }
                    sa0 = cp;
                }
                break;
            }
            case 48u: { // ClearRenderTargetView(this, rtv, pColor, nRects, pRects)
                cp = d3d_copy_pay(c, &local_ph, pt, r8, 16u);
                if (cp == 0u) { goto bail_pay; }
                r8 = cp;
                uint32_t nr = (uint32_t)r9;
                if (nr > 256u) { goto bail_pay; }
                if (nr > 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, sa0, (uint64_t)nr * 16u);
                    if (cp == 0u) { goto bail_pay; }
                    sa0 = cp;
                }
                break;
            }
            case 49u: case 50u: { // ClearUAV{Uint,Float}(this, gpu, cpu, res, pVals, nRects, pRects)
                cp = d3d_copy_pay(c, &local_ph, pt, sa0, 16u);
                if (cp == 0u) { goto bail_pay; }
                sa0 = cp;
                uint32_t nr = (uint32_t)sa1;
                if (nr > 256u) { goto bail_pay; }
                if (nr > 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, sa2, (uint64_t)nr * 16u);
                    if (cp == 0u) { goto bail_pay; }
                    sa2 = cp;
                }
                break;
            }
            case 0x10Au: { // Queue::ExecuteCommandLists(this, n, ppLists)
                uint32_t n = (uint32_t)rdx;
                if (n > 128u) { goto bail_pay; }
                if (n > 0u) {
                    cp = d3d_copy_pay(c, &local_ph, pt, r8, (uint64_t)n * 8u);
                    if (cp == 0u) { goto bail_pay; }
                    r8 = cp;
                }
                break;
            }
            default:
                goto bail_pay;
        }
    }
    if (atomic_load_explicit(&c->shutdown, memory_order_relaxed) != 0u) {
        goto bail_pay;
    }
    aspf_d3d_cmd_t *dst = &c->ring[h & ASPF_D3D_RING_MASK];
    dst->va = target_va;
    dst->rcx = rcx;
    dst->rdx = rdx;
    dst->r8 = r8;
    dst->r9 = r9;
    dst->stack_args[0] = sa0;
    dst->stack_args[1] = sa1;
    dst->stack_args[2] = sa2;
    dst->pay_end = local_ph;
    dst->slot = slot;
    dst->_pad = 0u;
    c->pay_head = local_ph;
    int check_wake = is_eager_wake || (h + 1u - t) >= ASPF_D3D_WAKE_BATCH;
    atomic_store_explicit(&c->head, h + 1u, check_wake ? memory_order_seq_cst : memory_order_release);
    int need_wake = check_wake && atomic_load_explicit(&c->cs_sleeping, memory_order_seq_cst) != 0u;
    atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
    if (need_wake) {
        atomic_fetch_add_explicit(&c->wake_seq, 1u, memory_order_release);
        aspf_futex_wake_one_u32(&c->wake_seq);
    }
    *ok_out = 1u;
    return 0u;

bail_pay:
    atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
    return 0u;
}

uint64_t aspf_d3d_plain_dispatch(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    uint64_t ctx,
    uint64_t *ok_out
) {
    if (__builtin_expect(ctx == 0u || target_va == 0u, 0)) {
        return 0u;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    if (__builtin_expect(atomic_load_explicit(&c->enabled, memory_order_relaxed) == 0u
        || atomic_load_explicit(&c->trace_on, memory_order_relaxed) != 0u, 0)) {
        return 0u;
    }
    if (target_va == c->copy_desc_simple_va) {
        return d3d_try_copy_descriptors_simple(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    if (target_va == c->fence_get_va) {
        return d3d_try_fence_get(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    if (target_va >= c->cl_base && target_va < c->cl_end) {
        if (target_va == c->cl_base + 8u * 16u) {
            return d3d_try_cl_get_type(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
        }
        return d3d_try_enqueue_cmd(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    if (target_va == c->create_cbv_va) {
        return d3d_try_create_cbv(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    if (target_va == c->res_map_va) {
        return d3d_try_res_map(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    if (target_va == c->res_unmap_va) {
        return d3d_try_res_unmap(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    if (target_va == c->res_gpu_va) {
        return d3d_try_res_gpu_va(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    if (target_va == c->dev_inc_size_va) {
        return d3d_try_dev_inc_size(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    if (target_va == c->res_desc_va) {
        return d3d_try_res_desc(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    if (target_va == c->dh_desc_va) {
        return d3d_try_dh_desc(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    if (target_va == c->dh_cpu_va || target_va == c->dh_gpu_va) {
        return d3d_try_dh_handle(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
    }
    return d3d_try_enqueue_cmd(target_va, rcx, rdx, r8, r9, call_rsp, c, ok_out);
}

uint64_t aspf_d3d_plain_dispatch_addr(void) {
    return (uint64_t)(uintptr_t)&aspf_d3d_plain_dispatch;
}

int32_t aspf_d3d_cs_enqueue_custom(
    uint64_t ctx,
    uint64_t va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint32_t slot,
    int32_t wake_now
) {
    if (ctx == 0u || va == 0u) {
        return 0;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    if (atomic_load_explicit(&c->enabled, memory_order_acquire) == 0u
        || atomic_load_explicit(&c->trace_on, memory_order_relaxed) != 0u
        || atomic_load_explicit(&c->has_err, memory_order_relaxed) != 0u) {
        return 0;
    }
    if (!d3d_try_lock_prod(c)) {
        return 0;
    }
    uint64_t h = atomic_load_explicit(&c->head, memory_order_relaxed);
    uint64_t t = atomic_load_explicit(&c->tail, memory_order_acquire);
    if (h - t >= ASPF_D3D_RING_CAP
        || atomic_load_explicit(&c->shutdown, memory_order_relaxed) != 0u
        || atomic_load_explicit(&c->has_err, memory_order_relaxed) != 0u) {
        atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
        return 0;
    }
    aspf_d3d_cmd_t *dst = &c->ring[h & ASPF_D3D_RING_MASK];
    dst->va = va;
    dst->rcx = rcx;
    dst->rdx = rdx;
    dst->r8 = r8;
    dst->r9 = r9;
    dst->stack_args[0] = 0u;
    dst->stack_args[1] = 0u;
    dst->stack_args[2] = 0u;
    dst->pay_end = c->pay_head;
    dst->slot = slot;
    dst->_pad = 0u;
    int check_wake = (wake_now != 0) || ((h + 1u - t) >= ASPF_D3D_WAKE_BATCH);
    atomic_store_explicit(&c->head, h + 1u, check_wake ? memory_order_seq_cst : memory_order_release);
    int need_wake = check_wake && atomic_load_explicit(&c->cs_sleeping, memory_order_seq_cst) != 0u;
    atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
    if (need_wake) {
        atomic_fetch_add_explicit(&c->wake_seq, 1u, memory_order_release);
        aspf_futex_wake_one_u32(&c->wake_seq);
    }
    return 1;
}

int32_t aspf_d3d_cs_enqueue_cdsv(
    uint64_t ctx,
    uint64_t va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint32_t depth_bits,
    uint64_t stencil,
    uint64_t nrects,
    uint64_t prects
) {
    if (ctx == 0u || va == 0u) {
        return 0;
    }
    uint32_t nr = (uint32_t)nrects;
    if (nr > 256u) {
        return 0;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    if (atomic_load_explicit(&c->enabled, memory_order_acquire) == 0u
        || atomic_load_explicit(&c->trace_on, memory_order_relaxed) != 0u) {
        return 0;
    }
    if (!d3d_try_lock_prod(c)) {
        return 0;
    }
    uint64_t h = atomic_load_explicit(&c->head, memory_order_relaxed);
    uint64_t t = atomic_load_explicit(&c->tail, memory_order_acquire);
    if (h - t >= ASPF_D3D_RING_CAP) {
        atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
        return 0;
    }
    uint64_t local_ph = c->pay_head;
    uint64_t sa2 = prects;
    if (nr > 0u) {
        uint64_t pt = atomic_load_explicit(&c->pay_tail, memory_order_acquire);
        uint64_t cp = d3d_copy_pay(c, &local_ph, pt, prects, (uint64_t)nr * 16u);
        if (cp == 0u) {
            atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
            return 0;
        }
        sa2 = cp;
    }
    if (atomic_load_explicit(&c->shutdown, memory_order_relaxed) != 0u) {
        atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
        return 0;
    }
    aspf_d3d_cmd_t *dst = &c->ring[h & ASPF_D3D_RING_MASK];
    dst->va = va;
    dst->rcx = rcx;
    dst->rdx = rdx;
    dst->r8 = r8;
    dst->r9 = 0u;
    dst->stack_args[0] = stencil;
    dst->stack_args[1] = (uint64_t)nr;
    dst->stack_args[2] = sa2;
    dst->pay_end = local_ph;
    dst->slot = 47u;
    dst->_pad = depth_bits;
    c->pay_head = local_ph;
    int check_wake = (h + 1u - t) >= ASPF_D3D_WAKE_BATCH;
    atomic_store_explicit(&c->head, h + 1u, check_wake ? memory_order_seq_cst : memory_order_release);
    int need_wake = check_wake && atomic_load_explicit(&c->cs_sleeping, memory_order_seq_cst) != 0u;
    atomic_store_explicit(&c->prod_busy, 0u, memory_order_release);
    if (need_wake) {
        atomic_fetch_add_explicit(&c->wake_seq, 1u, memory_order_release);
        aspf_futex_wake_one_u32(&c->wake_seq);
    }
    return 1;
}

int32_t aspf_d3d_cs_poll_batch_us(
    uint64_t ctx,
    uint64_t *out_slots,
    uint32_t max_batch,
    uint64_t *out_pay_tail,
    uint32_t spin_us
) {
    if (ctx == 0u || out_slots == NULL || max_batch == 0u || out_pay_tail == NULL) {
        return -1;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t t = atomic_load_explicit(&c->tail, memory_order_relaxed);
    uint64_t h = atomic_load_explicit(&c->head, memory_order_acquire);
    if (h == t) {
        if (spin_us > 0u) {
            uint64_t start = aspf_ticks_now();
            uint64_t budget = aspf_us_to_ticks(spin_us);
            for (;;) {
                if (atomic_load_explicit(&c->shutdown, memory_order_acquire) != 0u) {
                    h = atomic_load_explicit(&c->head, memory_order_acquire);
                    break;
                }
                for (uint32_t k = 0u; k < 4u; ++k) {
                    aspf_cpu_pause();
                }
                h = atomic_load_explicit(&c->head, memory_order_acquire);
                if (h != t || (aspf_ticks_now() - start >= budget)) {
                    break;
                }
            }
        }
        if (h == t) {
            return atomic_load_explicit(&c->shutdown, memory_order_acquire) != 0u ? -1 : 0;
        }
    }
    uint64_t avail = h - t;
    uint32_t n = (avail < (uint64_t)max_batch) ? (uint32_t)avail : max_batch;
    uint64_t last_pay = 0u;
    uint32_t dc = 0u;
    for (uint32_t i = 0u; i < n; ++i) {
        const aspf_d3d_cmd_t *src = &c->ring[(t + (uint64_t)i) & ASPF_D3D_RING_MASK];
        memcpy(out_slots + (uint64_t)i * ASPF_D3D_CMD_WORDS, src, sizeof(aspf_d3d_cmd_t));
        last_pay = src->pay_end;
        if (src->slot == 0x318u) {
            dc += 1u;
        }
    }
    c->in_flight_desc_copies = dc;
    *out_pay_tail = last_pay;
    return (int32_t)n;
}

int32_t aspf_d3d_cs_poll_batch(
    uint64_t ctx,
    uint64_t *out_slots,
    uint32_t max_batch,
    uint64_t *out_pay_tail
) {
    return aspf_d3d_cs_poll_batch_us(ctx, out_slots, max_batch, out_pay_tail, ASPF_D3D_POLL_SPIN_US);
}

void aspf_d3d_cs_commit_batch(uint64_t ctx, uint32_t n, uint64_t new_pay_tail) {
    if (ctx == 0u || n == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint32_t dc = c->in_flight_desc_copies;
    if (dc != 0u) {
        c->in_flight_desc_copies = 0u;
        atomic_fetch_add_explicit(&c->pc_tail, (uint64_t)dc, memory_order_release);
    }
    atomic_store_explicit(&c->pay_tail, new_pay_tail, memory_order_release);
    atomic_fetch_add_explicit(&c->tail, (uint64_t)n, memory_order_seq_cst);
    if (atomic_load_explicit(&c->flush_sleeping, memory_order_seq_cst) != 0u) {
        atomic_fetch_add_explicit(&c->done_seq, 1u, memory_order_release);
        aspf_futex_wake_all_u32(&c->done_seq);
    }
}

void aspf_d3d_cs_wait_idle(uint64_t ctx) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint32_t seq = atomic_load_explicit(&c->wake_seq, memory_order_acquire);
    atomic_store_explicit(&c->cs_sleeping, 1u, memory_order_seq_cst);
    uint64_t t = atomic_load_explicit(&c->tail, memory_order_relaxed);
    if (atomic_load_explicit(&c->head, memory_order_seq_cst) == t
        && atomic_load_explicit(&c->shutdown, memory_order_seq_cst) == 0u) {
        aspf_futex_wait_u32(&c->wake_seq, seq, ASPF_D3D_WAIT_TIMEOUT_NS);
    }
    atomic_store_explicit(&c->cs_sleeping, 0u, memory_order_release);
}

int32_t aspf_d3d_cs_flush_begin(uint64_t ctx, uint64_t *out_target) {
    if (ctx == 0u || out_target == NULL) {
        return 1;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    uint64_t target = atomic_load_explicit(&c->head, memory_order_seq_cst);
    if (atomic_load_explicit(&c->tail, memory_order_acquire) >= target) {
        return 1;
    }
    if (atomic_load_explicit(&c->cs_sleeping, memory_order_seq_cst) != 0u) {
        atomic_fetch_add_explicit(&c->wake_seq, 1u, memory_order_release);
        aspf_futex_wake_one_u32(&c->wake_seq);
    }
    uint64_t start = aspf_ticks_now();
    uint64_t budget = aspf_us_to_ticks(ASPF_D3D_FLUSH_SPIN_US);
    for (;;) {
        if (atomic_load_explicit(&c->tail, memory_order_acquire) >= target) {
            return 1;
        }
        if (atomic_load_explicit(&c->shutdown, memory_order_acquire) != 0u) {
            break;
        }
        if (aspf_ticks_now() - start >= budget) {
            break;
        }
        for (uint32_t k = 0u; k < 8u; ++k) {
            aspf_cpu_pause();
        }
    }
    atomic_fetch_add_explicit(&c->flush_waiters, 1u, memory_order_seq_cst);
    if (atomic_load_explicit(&c->tail, memory_order_acquire) >= target) {
        atomic_fetch_sub_explicit(&c->flush_waiters, 1u, memory_order_release);
        return 1;
    }
    *out_target = target;
    return 0;
}

int32_t aspf_d3d_cs_flush_wait(uint64_t ctx, uint64_t target) {
    if (ctx == 0u) {
        return 1;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    if (atomic_load_explicit(&c->tail, memory_order_acquire) >= target) {
        return 1;
    }
    uint32_t seq = atomic_load_explicit(&c->done_seq, memory_order_acquire);
    atomic_fetch_add_explicit(&c->flush_sleeping, 1u, memory_order_seq_cst);
    if (atomic_load_explicit(&c->tail, memory_order_seq_cst) < target
        && atomic_load_explicit(&c->shutdown, memory_order_seq_cst) == 0u) {
        if (atomic_load_explicit(&c->cs_sleeping, memory_order_seq_cst) != 0u) {
            atomic_fetch_add_explicit(&c->wake_seq, 1u, memory_order_release);
            aspf_futex_wake_all_u32(&c->wake_seq);
        }
        aspf_futex_wait_u32(&c->done_seq, seq, ASPF_D3D_WAIT_TIMEOUT_NS);
    }
    atomic_fetch_sub_explicit(&c->flush_sleeping, 1u, memory_order_release);
    return atomic_load_explicit(&c->tail, memory_order_acquire) >= target ? 1 : 0;
}

void aspf_d3d_cs_flush_end(uint64_t ctx) {
    if (ctx == 0u) {
        return;
    }
    aspf_d3d_ctx_t *c = (aspf_d3d_ctx_t *)(uintptr_t)ctx;
    atomic_fetch_sub_explicit(&c->flush_waiters, 1u, memory_order_release);
}
