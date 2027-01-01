// SPDX-License-Identifier: MIT OR Apache-2.0
// Direct pure-integer C `PlainHostInt` dispatcher for `port-runner`.
// Chains D3D12 COM hot VAs straight into `aspf_d3d_plain_dispatch` via a tail
// call and handles cached Win32 sync/time calls (`WaitForSingleObject{,Ex}`,
// `ReleaseSemaphore`, `SetEvent`, `ResetEvent`, `Wake{,All}ConditionVariable`,
// `GetSystemTimePreciseAsFileTime`, `Sleep(0)`) plus safe pure-integer CRT
// string/memory calls (`strcmp`, `strncmp`, `strncpy`, `strncpy_s`, `wcscpy_s`,
// `wcsncpy_s`, `strlen`, `memcpy`, `memmove`, `memset`, `memcmp`) across both
// canonical band VAs and fake-PE export stub aliases without exiting the JIT
// frame, flushing `Cpu`, acquiring Blood `Mutex`es, or touching guest `FPCR`.
//
// Invariant: pure integer operations only (zero FP, zero ObjC, zero Metal).
// Any cache miss, unsupported handle kind, alertable wait, shutdown/deadline,
// pending thread QoS change, active multi-wait/IOCP wait, or invalid/error
// CRT argument leaves `*ok_out` zero so `PlainHostInt` bails to `STOP_HOST_CALL`.
#include <sched.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

extern uint64_t aspf_d3d_plain_dispatch(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    uint64_t ctx,
    uint64_t *ok_out
);
extern uint64_t aspf_wake_load_epoch(uint64_t handle, uint64_t idx);
extern int32_t  aspf_wake_wait_begin(uint64_t handle, uint64_t idx, uint64_t key, uint64_t seen_epoch, uint32_t *out_seq);
extern void     aspf_wake_wait_park(uint64_t handle, uint64_t idx, int32_t slot, uint32_t seq, uint64_t timeout_ns);
extern void     aspf_wake_wait_end(uint64_t handle, uint64_t idx, int32_t slot);
extern uint64_t aspf_wake_notify_key(uint64_t handle, uint64_t idx, uint64_t key, uint32_t count, uint32_t match_all, uint32_t *out_ovf);

// Must match `threads.blood` and `port-runner-config/wake_bucket.blood`.
#define ASPF_SYNC_KIND_EVENT_AUTO   1u
#define ASPF_SYNC_KIND_EVENT_MANUAL 2u
#define ASPF_SYNC_KIND_SEMAPHORE    3u
#define ASPF_SYNC_CACHE_MASK        511ULL
#define ASPF_SYNC_CACHE_STRIDE      32ULL
#define ASPF_SYNC_CACHE_ADDR_MAX    0x00FFFFFFFFFFFFFFULL
#define ASPF_WAKE_BUCKET_MASK       255ULL
#define ASPF_WAIT_FALLBACK_MAX_NS   15000000ULL
#define ASPF_WAIT_TIMEOUT_U32       258ULL
#define ASPF_INFINITE_MS            0xFFFFFFFFu
// Lowest special non-NT handle (`T4_KE_HANDLE_FIRST` in `wave_host_t4_sys.blood`).
#define ASPF_NT_SYNC_HANDLE_LIMIT   0x25010004ULL

#define ASPF_EVENT_SIGNALED_BIT     0x00000001u
#define ASPF_EVENT_AUTO_PULSE_BIT   0x00000002u

#define ASPF_FILETIME_UNIX_EPOCH    116444736000000000ULL
#define ASPF_CRT_TRUNCATE           UINT64_MAX
#define ASPF_CRT_STRUNCATE          80ULL
#define ASPF_CRT_MAX_BYTES          (16ULL << 20u)
#define ASPF_CRT_MAX_WCHARS         (8ULL << 20u)

#define ASPF_SIG_SLOTS              64u
#define ASPF_MULTI_BUCKETS          64u
#define ASPF_MULTI_BUCKET_MASK      63ULL
#define ASPF_ALIAS_SLOTS            1024u
#define ASPF_ALIAS_MASK             1023ULL
#define ASPF_ALIAS_MAX_FILL         512ULL

#define ASPF_PK_WFSO                1u
#define ASPF_PK_WFSO_EX             2u
#define ASPF_PK_RELEASE_SEMAPHORE   3u
#define ASPF_PK_SET_EVENT           4u
#define ASPF_PK_RESET_EVENT         5u
#define ASPF_PK_WAKE_CV             6u
#define ASPF_PK_WAKE_ALL_CV         7u
#define ASPF_PK_GSTPFT              8u
#define ASPF_PK_SLEEP               9u
#define ASPF_PK_STRCMP              10u
#define ASPF_PK_STRNCMP             11u
#define ASPF_PK_STRNCPY             12u
#define ASPF_PK_STRNCPY_S           13u
#define ASPF_PK_WCSCPY_S            14u
#define ASPF_PK_WCSNCPY_S           15u
#define ASPF_PK_STRLEN              16u
#define ASPF_PK_MEMCPY              17u
#define ASPF_PK_MEMMOVE             18u
#define ASPF_PK_MEMSET              19u
#define ASPF_PK_MEMCMP              20u
#define ASPF_PK_COUNT               21u

typedef struct {
    _Atomic uint32_t count;
    uint8_t pad[124];
} aspf_plain_sig_slot_t;

typedef struct {
    _Atomic uint64_t va;
    _Atomic uint64_t kind;
} aspf_plain_alias_slot_t;

typedef struct {
    // Cache line 0 (bytes 0..127): cold atomic flags mirrored by Blood via
    // `port_guest_mem.atomic_*_u64` at fixed offsets.
    _Atomic uint64_t sync_cache_va;        // +0
    _Atomic uint64_t sync_close_gen;       // +8  (init 1; always >= ri.atomics.sync_close_gen)
    _Atomic uint64_t thread_prio_epoch;    // +16 (init 0)
    _Atomic uint64_t process_exiting;      // +24 (init 0)
    _Atomic uint64_t inhibit_sync;         // +32 (init 0 or 1)
    _Atomic uint64_t sync_multi_waiters;   // +40 (init 0)
    _Atomic uint64_t pending_port_waits;   // +48 (init 0)
    _Atomic uint64_t wsa_events_count;     // +56 (init 0)
    _Atomic uint64_t terminating_threads;  // +64 (init 0)
    _Atomic uint64_t alias_count;          // +72 (init 0; capped at 512)
    uint64_t _pad0[6];                     // +80..+127

    // Cache line 1 (bytes 128..255): immutable read-only dispatch configuration.
    uint64_t d3d_lo;
    uint64_t d3d_hi;
    uint64_t d3d_ctx;
    uint64_t sync_tbl;
    uint64_t cv_tbl;
    uint64_t deadline_uptime_ns;
    uint64_t ctx_id;
    uint32_t stats_on;
    uint32_t _pad1_u32;
    uint64_t _pad1[8];

    // Cache line 2 (bytes 256..383): per-thread signaler slot allocator.
    _Atomic uint32_t next_sig_slot;
    uint8_t _pad2[124];

    // Bytes 384..8575: cache-line-isolated Dekker in-flight signaler counters
    // drained by Blood only when `sync_multi_waiters` or `pending_port_waits`
    // is raised.
    aspf_plain_sig_slot_t sig_slots[ASPF_SIG_SLOTS];

    // Bytes 8576..24959: wait-free 1024-slot open-addressed VA -> kind table
    // (populated under `with_meta(h)` in `sync_mapper_artifacts` and at init;
    // write-once per slot, load factor <= 50%).
    aspf_plain_alias_slot_t aliases[ASPF_ALIAS_SLOTS];

    // Bytes 24960..25215: per-handle-bucket active multi-wait counts matching
    // `ri.atomics.sync_multi_buckets[(handle >> 2) & 63]` so an idle
    // `WaitForMultipleObjects` on unrelated handles does not bail hot signals.
    _Atomic uint32_t multi_buckets[ASPF_MULTI_BUCKETS];

    // Optional per-kind diagnostics (written ONLY when `PORT_PLAIN_STATS=1`).
    _Atomic uint64_t stat_hit[ASPF_PK_COUNT];
    _Atomic uint64_t stat_bail[ASPF_PK_COUNT];
    _Atomic uint64_t stat_sig_bail_multi;
    _Atomic uint64_t stat_sig_bail_port;
    _Atomic uint64_t stat_sig_bail_cache;
    _Atomic uint64_t stat_wfso_fb;
    _Atomic uint64_t stat_wfso_fb_acq;
} aspf_runner_plain_ctx_t;

_Static_assert(sizeof(aspf_plain_sig_slot_t) == 128u, "sig slot cache line size");
_Static_assert(sizeof(aspf_plain_alias_slot_t) == 16u, "alias slot size");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, sync_cache_va) == 0u, "off sync_cache_va");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, sync_close_gen) == 8u, "off sync_close_gen");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, thread_prio_epoch) == 16u, "off thread_prio_epoch");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, process_exiting) == 24u, "off process_exiting");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, inhibit_sync) == 32u, "off inhibit_sync");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, sync_multi_waiters) == 40u, "off sync_multi_waiters");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, pending_port_waits) == 48u, "off pending_port_waits");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, wsa_events_count) == 56u, "off wsa_events_count");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, terminating_threads) == 64u, "off terminating_threads");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, alias_count) == 72u, "off alias_count");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, d3d_lo) == 128u, "off d3d_lo");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, sig_slots) == 384u, "off sig_slots");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, aliases) == 8576u, "off aliases");
_Static_assert(offsetof(aspf_runner_plain_ctx_t, multi_buckets) == 24960u, "off multi_buckets");

static _Atomic uint64_t g_plain_next_ctx_id = 0u;
static _Thread_local uint64_t tls_prio_ctx_id = 0u;
static _Thread_local uint64_t tls_prio_epoch = 0u;
static _Thread_local uint32_t tls_sig_slot_plus1 = 0u;

static inline uint64_t sat_add_u64(uint64_t a, uint64_t b) {
    return (UINT64_MAX - a < b) ? UINT64_MAX : (a + b);
}

static inline uint64_t plain_now_ns(void) {
    return clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
}

static inline uint64_t plain_alias_hash(uint64_t va) {
    return ((va >> 4u) ^ (va >> 14u) ^ (va >> 24u)) & ASPF_ALIAS_MASK;
}

static inline uint64_t plain_lookup_kind(const aspf_runner_plain_ctx_t *c, uint64_t target_va) {
    if (__builtin_expect(target_va == 0u, 0)) {
        return 0u;
    }
    uint64_t idx = plain_alias_hash(target_va);
    for (uint32_t step = 0u; step < ASPF_ALIAS_SLOTS; ++step) {
        uint64_t k = atomic_load_explicit(&c->aliases[idx].va, memory_order_acquire);
        if (k == target_va) {
            return atomic_load_explicit(&c->aliases[idx].kind, memory_order_relaxed);
        }
        if (k == 0u) {
            return 0u;
        }
        idx = (idx + 1ULL) & ASPF_ALIAS_MASK;
    }
    return 0u;
}

static inline int plain_ptr_range_ok(uint64_t p, uint64_t n) {
    return p >= 0x10000ULL && (UINT64_MAX - p >= n);
}

static inline uint64_t plain_norm_cmp(int r) {
    if (r < 0) {
        return (uint64_t)(uint32_t)-1;
    }
    return (r > 0) ? 1ULL : 0ULL;
}

static inline _Atomic uint32_t *plain_sig_slot(aspf_runner_plain_ctx_t *c) {
    uint32_t s = tls_sig_slot_plus1;
    if (__builtin_expect(s == 0u, 0)) {
        s = (atomic_fetch_add_explicit(&c->next_sig_slot, 1u, memory_order_relaxed) & (ASPF_SIG_SLOTS - 1u)) + 1u;
        tls_sig_slot_plus1 = s;
    }
    return &c->sig_slots[s - 1u].count;
}

static inline int plain_try_enter_signal(
    aspf_runner_plain_ctx_t *c,
    uint64_t handle,
    _Atomic uint32_t **out_slot
) {
    uint64_t mb = (handle >> 2u) & ASPF_MULTI_BUCKET_MASK;
    uint32_t mcnt = atomic_load_explicit(&c->multi_buckets[mb], memory_order_relaxed);
    uint64_t pcnt = atomic_load_explicit(&c->pending_port_waits, memory_order_relaxed);
    if (__builtin_expect(mcnt != 0u || pcnt != 0u, 0)) {
        if (__builtin_expect(c->stats_on != 0u, 0)) {
            if (mcnt != 0u) {
                atomic_fetch_add_explicit(&c->stat_sig_bail_multi, 1ULL, memory_order_relaxed);
            } else {
                atomic_fetch_add_explicit(&c->stat_sig_bail_port, 1ULL, memory_order_relaxed);
            }
        }
        return 0;
    }
    _Atomic uint32_t *sp = plain_sig_slot(c);
    atomic_fetch_add_explicit(sp, 1u, memory_order_seq_cst);
    mcnt = atomic_load_explicit(&c->multi_buckets[mb], memory_order_seq_cst);
    pcnt = atomic_load_explicit(&c->pending_port_waits, memory_order_seq_cst);
    if (__builtin_expect(mcnt != 0u || pcnt != 0u, 0)) {
        atomic_fetch_sub_explicit(sp, 1u, memory_order_release);
        if (__builtin_expect(c->stats_on != 0u, 0)) {
            if (mcnt != 0u) {
                atomic_fetch_add_explicit(&c->stat_sig_bail_multi, 1ULL, memory_order_relaxed);
            } else {
                atomic_fetch_add_explicit(&c->stat_sig_bail_port, 1ULL, memory_order_relaxed);
            }
        }
        return 0;
    }
    *out_slot = sp;
    return 1;
}

static inline int plain_sync_cache_lookup(
    const aspf_runner_plain_ctx_t *c,
    uint64_t handle,
    uint64_t *out_gen,
    uint8_t *out_kind,
    uint64_t *out_addr
) {
    if (__builtin_expect(handle == 0u || handle >= ASPF_NT_SYNC_HANDLE_LIMIT, 0)) {
        return 0;
    }
    uint64_t base = atomic_load_explicit(&c->sync_cache_va, memory_order_acquire);
    if (__builtin_expect(base == 0u || (base & 7u) != 0u, 0)) {
        return 0;
    }
    uint64_t g0 = atomic_load_explicit(&c->sync_close_gen, memory_order_acquire);
    uint64_t idx = ((handle >> 2u) ^ (handle >> 11u)) & ASPF_SYNC_CACHE_MASK;
    const _Atomic uint64_t *slot = (const _Atomic uint64_t *)(uintptr_t)(base + idx * ASPF_SYNC_CACHE_STRIDE);
    uint64_t s1 = atomic_load_explicit(&slot[0], memory_order_acquire);
    if (__builtin_expect((s1 & 1u) != 0u, 0)) {
        return 0;
    }
    uint64_t g = atomic_load_explicit(&slot[1], memory_order_relaxed);
    uint64_t hv = atomic_load_explicit(&slot[2], memory_order_relaxed);
    uint64_t pk = atomic_load_explicit(&slot[3], memory_order_relaxed);
    atomic_thread_fence(memory_order_acquire);
    uint64_t s2 = atomic_load_explicit(&slot[0], memory_order_acquire);
    if (__builtin_expect(s1 != s2 || g != g0 || hv != handle || pk == 0u, 0)) {
        return 0;
    }
    uint8_t kind = (uint8_t)(pk >> 56u);
    uint64_t addr = pk & ASPF_SYNC_CACHE_ADDR_MAX;
    if (__builtin_expect(kind == 0u || kind > ASPF_SYNC_KIND_SEMAPHORE || addr == 0u || (addr & 3u) != 0u, 0)) {
        return 0;
    }
    *out_gen = g0;
    *out_kind = kind;
    *out_addr = addr;
    return 1;
}

static inline int plain_try_acquire_sync(uint8_t kind, uint64_t addr) {
    _Atomic uint32_t *word = (_Atomic uint32_t *)(uintptr_t)addr;
    if (kind == ASPF_SYNC_KIND_SEMAPHORE) {
        uint32_t cur = atomic_load_explicit(word, memory_order_acquire);
        while (cur != 0u) {
            if (atomic_compare_exchange_weak_explicit(
                    word, &cur, cur - 1u, memory_order_acq_rel, memory_order_acquire)) {
                return 1;
            }
        }
        return 0;
    }
    if (kind == ASPF_SYNC_KIND_EVENT_MANUAL) {
        return (atomic_load_explicit(word, memory_order_acquire) & ASPF_EVENT_SIGNALED_BIT) != 0u;
    }
    uint32_t cur = atomic_load_explicit(word, memory_order_acquire);
    while ((cur & ASPF_EVENT_SIGNALED_BIT) != 0u) {
        if (atomic_compare_exchange_weak_explicit(
                word, &cur, cur & ~ASPF_EVENT_SIGNALED_BIT, memory_order_acq_rel, memory_order_acquire)) {
            return 1;
        }
    }
    return 0;
}

static inline void plain_cascade_sem(
    const aspf_runner_plain_ctx_t *c,
    uint64_t handle,
    uint64_t bidx,
    uint64_t sem_addr,
    uint64_t close_gen
) {
    if (sem_addr == 0u) {
        return;
    }
    if (atomic_load_explicit(&c->sync_close_gen, memory_order_acquire) != close_gen) {
        return;
    }
    const _Atomic uint32_t *cnt = (const _Atomic uint32_t *)(uintptr_t)sem_addr;
    if (atomic_load_explicit(cnt, memory_order_acquire) > 0u) {
        uint32_t ovf = 0u;
        (void)aspf_wake_notify_key(c->sync_tbl, bidx, handle, 1u, 2u, &ovf);
    }
}

__attribute__((noinline)) static uint64_t plain_wait_single(
    aspf_runner_plain_ctx_t *c,
    uint64_t handle,
    uint32_t timeout_ms,
    uint64_t *ok_out
) {
    uint64_t pep = atomic_load_explicit(&c->thread_prio_epoch, memory_order_acquire);
    if (__builtin_expect(pep != 0u && (tls_prio_ctx_id != c->ctx_id || tls_prio_epoch != pep), 0)) {
        return 0u;
    }
    if (__builtin_expect(
            atomic_load_explicit(&c->process_exiting, memory_order_acquire) != 0u
            || atomic_load_explicit(&c->terminating_threads, memory_order_acquire) != 0u
            || atomic_load_explicit(&c->wsa_events_count, memory_order_acquire) != 0u, 0)) {
        return 0u;
    }
    uint64_t runner_dl = c->deadline_uptime_ns;
    if (runner_dl != 0u && __builtin_expect(plain_now_ns() >= runner_dl, 0)) {
        return 0u;
    }
    uint64_t g0 = 0u;
    uint8_t kind = 0u;
    uint64_t addr = 0u;
    if (__builtin_expect(!plain_sync_cache_lookup(c, handle, &g0, &kind, &addr), 0)) {
        return 0u;
    }
    if (plain_try_acquire_sync(kind, addr)) {
        *ok_out = 1u;
        return 0u;
    }
    if (timeout_ms == 0u) {
        *ok_out = 1u;
        return ASPF_WAIT_TIMEOUT_U32;
    }
    uint64_t sync_tbl = c->sync_tbl;
    if (__builtin_expect(sync_tbl == 0u, 0)) {
        return 0u;
    }
    int has_wait_dl = (timeout_ms != ASPF_INFINITE_MS);
    uint64_t wait_dl = 0u;
    if (has_wait_dl) {
        wait_dl = sat_add_u64(plain_now_ns(), (uint64_t)timeout_ms * 1000000ULL);
    }
    uint64_t bidx = (handle >> 2u) & ASPF_WAKE_BUCKET_MASK;
    uint64_t waited_sem = 0u;
    int just_hit_fb = 0;
    for (;;) {
        uint64_t seen = aspf_wake_load_epoch(sync_tbl, bidx);
        if (__builtin_expect(atomic_load_explicit(&c->sync_close_gen, memory_order_acquire) != g0, 0)) {
            plain_cascade_sem(c, handle, bidx, waited_sem, g0);
            return 0u;
        }
        if (plain_try_acquire_sync(kind, addr)) {
            if (__builtin_expect(just_hit_fb != 0, 0)) {
                atomic_fetch_add_explicit(&c->stat_wfso_fb_acq, 1ULL, memory_order_relaxed);
            }
            plain_cascade_sem(c, handle, bidx, waited_sem, g0);
            *ok_out = 1u;
            return 0u;
        }
        just_hit_fb = 0;
        uint64_t sleep_ns = ASPF_WAIT_FALLBACK_MAX_NS;
        if (has_wait_dl || runner_dl != 0u) {
            uint64_t now = plain_now_ns();
            if (runner_dl != 0u) {
                if (__builtin_expect(now >= runner_dl, 0)) {
                    plain_cascade_sem(c, handle, bidx, waited_sem, g0);
                    return 0u;
                }
                uint64_t rrem = runner_dl - now;
                if (rrem < sleep_ns) {
                    sleep_ns = rrem;
                }
            }
            if (has_wait_dl) {
                if (now >= wait_dl) {
                    plain_cascade_sem(c, handle, bidx, waited_sem, g0);
                    *ok_out = 1u;
                    return ASPF_WAIT_TIMEOUT_U32;
                }
                uint64_t wrem = wait_dl - now;
                if (wrem < sleep_ns) {
                    sleep_ns = wrem;
                }
            }
        }
        if (kind == ASPF_SYNC_KIND_SEMAPHORE && waited_sem == 0u) {
            waited_sem = addr;
        }
        uint32_t seq = 0u;
        int track_fb = (__builtin_expect(c->stats_on != 0u, 0) && sleep_ns == ASPF_WAIT_FALLBACK_MAX_NS);
        uint64_t t_park = track_fb ? plain_now_ns() : 0u;
        int32_t slot = aspf_wake_wait_begin(sync_tbl, bidx, handle, seen, &seq);
        if (slot >= 0) {
            aspf_wake_wait_park(sync_tbl, bidx, slot, seq, sleep_ns);
            aspf_wake_wait_end(sync_tbl, bidx, slot);
            if (__builtin_expect(track_fb != 0, 0)) {
                uint64_t now_after = plain_now_ns();
                if (now_after >= t_park && (now_after - t_park) >= 12000000ULL) {
                    just_hit_fb = 1;
                    atomic_fetch_add_explicit(&c->stat_wfso_fb, 1ULL, memory_order_relaxed);
                }
            }
        }
        if (__builtin_expect(
                atomic_load_explicit(&c->process_exiting, memory_order_acquire) != 0u
                || atomic_load_explicit(&c->terminating_threads, memory_order_acquire) != 0u
                || atomic_load_explicit(&c->wsa_events_count, memory_order_acquire) != 0u
                || atomic_load_explicit(&c->inhibit_sync, memory_order_relaxed) != 0u, 0)) {
            plain_cascade_sem(c, handle, bidx, waited_sem, g0);
            return 0u;
        }
    }
}

__attribute__((noinline)) static uint64_t plain_release_semaphore(
    aspf_runner_plain_ctx_t *c,
    uint64_t handle,
    int32_t rel_i32,
    uint64_t prev_va,
    uint64_t *ok_out
) {
    uint64_t sync_tbl = c->sync_tbl;
    if (__builtin_expect(sync_tbl == 0u || rel_i32 <= 0, 0)) {
        return 0u;
    }
    if (__builtin_expect(prev_va != 0u && !plain_ptr_range_ok(prev_va, 4ULL), 0)) {
        return 0u;
    }
    uint64_t g0 = 0u;
    uint8_t kind = 0u;
    uint64_t addr = 0u;
    if (__builtin_expect(!plain_sync_cache_lookup(c, handle, &g0, &kind, &addr), 0)) {
        if (__builtin_expect(c->stats_on != 0u, 0)) {
            atomic_fetch_add_explicit(&c->stat_sig_bail_cache, 1ULL, memory_order_relaxed);
        }
        return 0u;
    }
    if (__builtin_expect(kind != ASPF_SYNC_KIND_SEMAPHORE, 0)) {
        return 0u;
    }
    _Atomic uint32_t *sig_slot = NULL;
    if (__builtin_expect(!plain_try_enter_signal(c, handle, &sig_slot), 0)) {
        return 0u;
    }
    uint32_t rel = (uint32_t)rel_i32;
    _Atomic uint32_t *cnt = (_Atomic uint32_t *)(uintptr_t)addr;
    const _Atomic uint32_t *maxp = (const _Atomic uint32_t *)(uintptr_t)(addr + 4ULL);
    uint32_t max_c = atomic_load_explicit(maxp, memory_order_acquire);
    uint32_t cur = atomic_load_explicit(cnt, memory_order_acquire);
    for (;;) {
        if (__builtin_expect(cur > max_c || rel > max_c - cur, 0)) {
            atomic_fetch_sub_explicit(sig_slot, 1u, memory_order_release);
            return 0u;
        }
        if (atomic_compare_exchange_weak_explicit(
                cnt, &cur, cur + rel, memory_order_acq_rel, memory_order_acquire)) {
            break;
        }
    }
    atomic_fetch_sub_explicit(sig_slot, 1u, memory_order_release);
    if (prev_va != 0u) {
        memcpy((void *)(uintptr_t)prev_va, &cur, 4u);
    }
    uint32_t ovf = 0u;
    (void)aspf_wake_notify_key(sync_tbl, (handle >> 2u) & ASPF_WAKE_BUCKET_MASK, handle, 1u, 2u, &ovf);
    *ok_out = 1u;
    return 1u;
}

__attribute__((noinline)) static uint64_t plain_set_event(
    aspf_runner_plain_ctx_t *c,
    uint64_t handle,
    uint64_t *ok_out
) {
    uint64_t sync_tbl = c->sync_tbl;
    if (__builtin_expect(sync_tbl == 0u, 0)) {
        return 0u;
    }
    uint64_t g0 = 0u;
    uint8_t kind = 0u;
    uint64_t addr = 0u;
    if (__builtin_expect(!plain_sync_cache_lookup(c, handle, &g0, &kind, &addr), 0)) {
        if (__builtin_expect(c->stats_on != 0u, 0)) {
            atomic_fetch_add_explicit(&c->stat_sig_bail_cache, 1ULL, memory_order_relaxed);
        }
        return 0u;
    }
    if (__builtin_expect(kind != ASPF_SYNC_KIND_EVENT_AUTO && kind != ASPF_SYNC_KIND_EVENT_MANUAL, 0)) {
        return 0u;
    }
    _Atomic uint32_t *sig_slot = NULL;
    if (__builtin_expect(!plain_try_enter_signal(c, handle, &sig_slot), 0)) {
        return 0u;
    }
    _Atomic uint32_t *word = (_Atomic uint32_t *)(uintptr_t)addr;
    uint32_t cur = atomic_load_explicit(word, memory_order_acquire);
    for (;;) {
        uint32_t next = (cur & ~ASPF_EVENT_AUTO_PULSE_BIT) | ASPF_EVENT_SIGNALED_BIT;
        if (atomic_compare_exchange_weak_explicit(
                word, &cur, next, memory_order_acq_rel, memory_order_acquire)) {
            break;
        }
    }
    atomic_fetch_sub_explicit(sig_slot, 1u, memory_order_release);
    uint32_t ovf = 0u;
    uint32_t wake_n = (kind == ASPF_SYNC_KIND_EVENT_MANUAL) ? UINT32_MAX : 1u;
    (void)aspf_wake_notify_key(sync_tbl, (handle >> 2u) & ASPF_WAKE_BUCKET_MASK, handle, wake_n, 0u, &ovf);
    *ok_out = 1u;
    return 1u;
}

__attribute__((noinline)) static uint64_t plain_reset_event(
    const aspf_runner_plain_ctx_t *c,
    uint64_t handle,
    uint64_t *ok_out
) {
    uint64_t g0 = 0u;
    uint8_t kind = 0u;
    uint64_t addr = 0u;
    if (__builtin_expect(!plain_sync_cache_lookup(c, handle, &g0, &kind, &addr), 0)) {
        return 0u;
    }
    if (__builtin_expect(kind != ASPF_SYNC_KIND_EVENT_AUTO && kind != ASPF_SYNC_KIND_EVENT_MANUAL, 0)) {
        return 0u;
    }
    _Atomic uint32_t *word = (_Atomic uint32_t *)(uintptr_t)addr;
    uint32_t cur = atomic_load_explicit(word, memory_order_acquire);
    uint32_t keep = ~(ASPF_EVENT_SIGNALED_BIT | ASPF_EVENT_AUTO_PULSE_BIT);
    for (;;) {
        uint32_t next = cur & keep;
        if (next == cur) {
            break;
        }
        if (atomic_compare_exchange_weak_explicit(
                word, &cur, next, memory_order_acq_rel, memory_order_acquire)) {
            break;
        }
    }
    *ok_out = 1u;
    return 1u;
}

__attribute__((noinline)) static uint64_t plain_wake_cv(
    const aspf_runner_plain_ctx_t *c,
    uint64_t cv_va,
    uint32_t count,
    uint64_t *ok_out
) {
    uint64_t cv_tbl = c->cv_tbl;
    if (__builtin_expect(cv_tbl == 0u || (cv_va & 7ULL) != 0u || !plain_ptr_range_ok(cv_va, 8ULL), 0)) {
        return 0u;
    }
    _Atomic uint64_t *word = (_Atomic uint64_t *)(uintptr_t)cv_va;
    atomic_fetch_add_explicit(word, 1ULL, memory_order_release);
    uint32_t ovf = 0u;
    (void)aspf_wake_notify_key(cv_tbl, (cv_va >> 3u) & ASPF_WAKE_BUCKET_MASK, cv_va, count, 0u, &ovf);
    *ok_out = 1u;
    return 0u;
}

__attribute__((noinline)) static uint64_t plain_get_system_time_precise(
    uint64_t ft_va,
    uint64_t *ok_out
) {
    if (__builtin_expect(ft_va == 0u, 0)) {
        *ok_out = 1u;
        return 0u;
    }
    if (__builtin_expect(!plain_ptr_range_ok(ft_va, 8ULL), 0)) {
        return 0u;
    }
    struct timespec ts;
    if (__builtin_expect(clock_gettime(CLOCK_REALTIME, &ts) != 0 || ts.tv_sec < 0 || ts.tv_nsec < 0, 0)) {
        return 0u;
    }
    uint64_t ft = (uint64_t)ts.tv_sec * 10000000ULL + (uint64_t)ts.tv_nsec / 100ULL + ASPF_FILETIME_UNIX_EPOCH;
    memcpy((void *)(uintptr_t)ft_va, &ft, 8u);
    *ok_out = 1u;
    return 0u;
}

__attribute__((noinline)) static uint64_t plain_sleep_zero(
    const aspf_runner_plain_ctx_t *c,
    uint32_t ms,
    uint64_t *ok_out
) {
    if (ms != 0u) {
        return 0u;
    }
    uint64_t pep = atomic_load_explicit(&c->thread_prio_epoch, memory_order_acquire);
    if (__builtin_expect(pep != 0u && (tls_prio_ctx_id != c->ctx_id || tls_prio_epoch != pep), 0)) {
        return 0u;
    }
    if (__builtin_expect(
            atomic_load_explicit(&c->process_exiting, memory_order_acquire) != 0u
            || atomic_load_explicit(&c->terminating_threads, memory_order_acquire) != 0u, 0)) {
        return 0u;
    }
    if (c->deadline_uptime_ns != 0u && __builtin_expect(plain_now_ns() >= c->deadline_uptime_ns, 0)) {
        return 0u;
    }
    sched_yield();
    *ok_out = 1u;
    return 0u;
}

static inline uint64_t plain_wcs16_nlen(uint64_t src_va, uint64_t limit) {
    const uint8_t *p = (const uint8_t *)(uintptr_t)src_va;
    uint64_t i = 0u;
    while (i < limit) {
        if ((p[0] | p[1]) == 0u) {
            break;
        }
        p += 2u;
        ++i;
    }
    return i;
}

__attribute__((noinline)) static uint64_t plain_strncpy_s(
    uint64_t dst,
    uint64_t dst_sz,
    uint64_t src,
    uint64_t count,
    uint64_t *ok_out
) {
    if (count == 0u && dst == 0u && dst_sz == 0u) {
        *ok_out = 1u;
        return 0u;
    }
    if (dst_sz == 0u || dst_sz > ASPF_CRT_MAX_BYTES || !plain_ptr_range_ok(dst, dst_sz)) {
        return 0u;
    }
    if (count == 0u) {
        *(uint8_t *)(uintptr_t)dst = 0u;
        *ok_out = 1u;
        return 0u;
    }
    int trunc = (count == ASPF_CRT_TRUNCATE);
    uint64_t limit = trunc ? dst_sz : ((count < dst_sz) ? count : dst_sz);
    if (!plain_ptr_range_ok(src, limit)) {
        return 0u;
    }
    uint64_t slen = strnlen((const char *)(uintptr_t)src, (size_t)limit);
    if (slen < dst_sz) {
        if (slen != 0u) {
            memmove((void *)(uintptr_t)dst, (const void *)(uintptr_t)src, (size_t)slen);
        }
        *((uint8_t *)(uintptr_t)dst + slen) = 0u;
        *ok_out = 1u;
        return 0u;
    }
    if (trunc) {
        uint64_t copy_n = dst_sz - 1u;
        if (copy_n != 0u) {
            memmove((void *)(uintptr_t)dst, (const void *)(uintptr_t)src, (size_t)copy_n);
        }
        *((uint8_t *)(uintptr_t)dst + copy_n) = 0u;
        *ok_out = 1u;
        return ASPF_CRT_STRUNCATE;
    }
    return 0u;
}

__attribute__((noinline)) static uint64_t plain_wcsncpy_s(
    uint64_t dst,
    uint64_t dst_sz,
    uint64_t src,
    uint64_t count,
    uint64_t *ok_out
) {
    if (count == 0u && dst == 0u && dst_sz == 0u) {
        *ok_out = 1u;
        return 0u;
    }
    if (dst_sz == 0u || dst_sz > ASPF_CRT_MAX_WCHARS || !plain_ptr_range_ok(dst, dst_sz * 2ULL)) {
        return 0u;
    }
    if (count == 0u) {
        uint8_t *dp = (uint8_t *)(uintptr_t)dst;
        dp[0] = 0u;
        dp[1] = 0u;
        *ok_out = 1u;
        return 0u;
    }
    int trunc = (count == ASPF_CRT_TRUNCATE);
    uint64_t limit = trunc ? dst_sz : ((count < dst_sz) ? count : dst_sz);
    if (!plain_ptr_range_ok(src, limit * 2ULL)) {
        return 0u;
    }
    uint64_t slen = plain_wcs16_nlen(src, limit);
    if (slen < dst_sz) {
        uint64_t nb = slen * 2ULL;
        if (nb != 0u) {
            memmove((void *)(uintptr_t)dst, (const void *)(uintptr_t)src, (size_t)nb);
        }
        uint8_t *dp = (uint8_t *)(uintptr_t)dst + nb;
        dp[0] = 0u;
        dp[1] = 0u;
        *ok_out = 1u;
        return 0u;
    }
    if (trunc) {
        uint64_t nb = (dst_sz - 1u) * 2ULL;
        if (nb != 0u) {
            memmove((void *)(uintptr_t)dst, (const void *)(uintptr_t)src, (size_t)nb);
        }
        uint8_t *dp = (uint8_t *)(uintptr_t)dst + nb;
        dp[0] = 0u;
        dp[1] = 0u;
        *ok_out = 1u;
        return ASPF_CRT_STRUNCATE;
    }
    return 0u;
}

__attribute__((noinline)) static uint64_t plain_wcscpy_s(
    uint64_t dst,
    uint64_t dst_sz,
    uint64_t src,
    uint64_t *ok_out
) {
    if (dst_sz == 0u || dst_sz > ASPF_CRT_MAX_WCHARS
        || !plain_ptr_range_ok(dst, dst_sz * 2ULL)
        || !plain_ptr_range_ok(src, dst_sz * 2ULL)) {
        return 0u;
    }
    uint64_t slen = plain_wcs16_nlen(src, dst_sz);
    if (slen >= dst_sz) {
        return 0u;
    }
    uint64_t nb = slen * 2ULL;
    if (nb != 0u) {
        memmove((void *)(uintptr_t)dst, (const void *)(uintptr_t)src, (size_t)nb);
    }
    uint8_t *dp = (uint8_t *)(uintptr_t)dst + nb;
    dp[0] = 0u;
    dp[1] = 0u;
    *ok_out = 1u;
    return 0u;
}

__attribute__((noinline)) static uint64_t plain_crt_simple(
    uint64_t kind,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t *ok_out
) {
    switch (kind) {
    case ASPF_PK_STRCMP:
        if (!plain_ptr_range_ok(rcx, 1ULL) || !plain_ptr_range_ok(rdx, 1ULL)) {
            return 0u;
        }
        *ok_out = 1u;
        return plain_norm_cmp(strcmp((const char *)(uintptr_t)rcx, (const char *)(uintptr_t)rdx));
    case ASPF_PK_STRNCMP:
        if (r8 == 0u) {
            *ok_out = 1u;
            return 0u;
        }
        if (r8 > ASPF_CRT_MAX_BYTES || !plain_ptr_range_ok(rcx, 1ULL) || !plain_ptr_range_ok(rdx, 1ULL)) {
            return 0u;
        }
        *ok_out = 1u;
        return plain_norm_cmp(strncmp((const char *)(uintptr_t)rcx, (const char *)(uintptr_t)rdx, (size_t)r8));
    case ASPF_PK_STRNCPY:
        if (r8 == 0u) {
            *ok_out = 1u;
            return rcx;
        }
        if (r8 > ASPF_CRT_MAX_BYTES || !plain_ptr_range_ok(rcx, r8) || !plain_ptr_range_ok(rdx, 1ULL)) {
            return 0u;
        }
        (void)strncpy((char *)(uintptr_t)rcx, (const char *)(uintptr_t)rdx, (size_t)r8);
        *ok_out = 1u;
        return rcx;
    case ASPF_PK_STRLEN:
        if (!plain_ptr_range_ok(rcx, 1ULL)) {
            return 0u;
        }
        *ok_out = 1u;
        return (uint64_t)strlen((const char *)(uintptr_t)rcx);
    case ASPF_PK_MEMCPY:
    case ASPF_PK_MEMMOVE:
        if (r8 == 0u) {
            *ok_out = 1u;
            return rcx;
        }
        if (r8 > ASPF_CRT_MAX_BYTES || !plain_ptr_range_ok(rcx, r8) || !plain_ptr_range_ok(rdx, r8)) {
            return 0u;
        }
        (void)memmove((void *)(uintptr_t)rcx, (const void *)(uintptr_t)rdx, (size_t)r8);
        *ok_out = 1u;
        return rcx;
    case ASPF_PK_MEMSET:
        if (r8 == 0u) {
            *ok_out = 1u;
            return rcx;
        }
        if (r8 > ASPF_CRT_MAX_BYTES || !plain_ptr_range_ok(rcx, r8)) {
            return 0u;
        }
        (void)memset((void *)(uintptr_t)rcx, (int)(uint8_t)rdx, (size_t)r8);
        *ok_out = 1u;
        return rcx;
    case ASPF_PK_MEMCMP:
        if (r8 == 0u) {
            *ok_out = 1u;
            return 0u;
        }
        if (r8 > ASPF_CRT_MAX_BYTES || !plain_ptr_range_ok(rcx, r8) || !plain_ptr_range_ok(rdx, r8)) {
            return 0u;
        }
        *ok_out = 1u;
        return plain_norm_cmp(memcmp((const void *)(uintptr_t)rcx, (const void *)(uintptr_t)rdx, (size_t)r8));
    default:
        return 0u;
    }
}

__attribute__((noinline)) static uint64_t plain_dispatch_non_d3d(
    aspf_runner_plain_ctx_t *c,
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t *ok_out
) {
    if (__builtin_expect(atomic_load_explicit(&c->inhibit_sync, memory_order_relaxed) != 0u, 0)) {
        return 0u;
    }
    uint64_t kind = plain_lookup_kind(c, target_va);
    if (__builtin_expect(kind == 0u || kind >= ASPF_PK_COUNT, 0)) {
        return 0u;
    }
    uint64_t rv = 0u;
    switch (kind) {
    case ASPF_PK_WFSO:
        rv = plain_wait_single(c, rcx, (uint32_t)rdx, ok_out);
        break;
    case ASPF_PK_WFSO_EX:
        if ((uint32_t)r8 == 0u) {
            rv = plain_wait_single(c, rcx, (uint32_t)rdx, ok_out);
        }
        break;
    case ASPF_PK_RELEASE_SEMAPHORE:
        rv = plain_release_semaphore(c, rcx, (int32_t)(uint32_t)rdx, r8, ok_out);
        break;
    case ASPF_PK_SET_EVENT:
        rv = plain_set_event(c, rcx, ok_out);
        break;
    case ASPF_PK_RESET_EVENT:
        rv = plain_reset_event(c, rcx, ok_out);
        break;
    case ASPF_PK_WAKE_CV:
        rv = plain_wake_cv(c, rcx, 1u, ok_out);
        break;
    case ASPF_PK_WAKE_ALL_CV:
        rv = plain_wake_cv(c, rcx, UINT32_MAX, ok_out);
        break;
    case ASPF_PK_GSTPFT:
        rv = plain_get_system_time_precise(rcx, ok_out);
        break;
    case ASPF_PK_SLEEP:
        rv = plain_sleep_zero(c, (uint32_t)rcx, ok_out);
        break;
    case ASPF_PK_STRNCPY_S:
        rv = plain_strncpy_s(rcx, rdx, r8, r9, ok_out);
        break;
    case ASPF_PK_WCSCPY_S:
        rv = plain_wcscpy_s(rcx, rdx, r8, ok_out);
        break;
    case ASPF_PK_WCSNCPY_S:
        rv = plain_wcsncpy_s(rcx, rdx, r8, r9, ok_out);
        break;
    default:
        rv = plain_crt_simple(kind, rcx, rdx, r8, ok_out);
        break;
    }
    if (__builtin_expect(c->stats_on != 0u, 0)) {
        if (*ok_out != 0u) {
            atomic_fetch_add_explicit(&c->stat_hit[kind], 1ULL, memory_order_relaxed);
        } else {
            atomic_fetch_add_explicit(&c->stat_bail[kind], 1ULL, memory_order_relaxed);
        }
    }
    return rv;
}

uint64_t aspf_runner_plain_dispatch(
    uint64_t target_va,
    uint64_t rcx,
    uint64_t rdx,
    uint64_t r8,
    uint64_t r9,
    uint64_t call_rsp,
    uint64_t ctx_u64,
    uint64_t *ok_out
) {
    if (__builtin_expect(ctx_u64 == 0u, 0)) {
        return 0u;
    }
    aspf_runner_plain_ctx_t *c = (aspf_runner_plain_ctx_t *)(uintptr_t)ctx_u64;
    if (c->d3d_ctx != 0u && target_va >= c->d3d_lo && target_va < c->d3d_hi) {
        return aspf_d3d_plain_dispatch(target_va, rcx, rdx, r8, r9, call_rsp, c->d3d_ctx, ok_out);
    }
    return plain_dispatch_non_d3d(c, target_va, rcx, rdx, r8, r9, ok_out);
}

uint64_t aspf_runner_plain_dispatch_addr(void) {
    return (uint64_t)(uintptr_t)&aspf_runner_plain_dispatch;
}

uint64_t aspf_runner_plain_new(
    uint64_t d3d_lo,
    uint64_t d3d_hi,
    uint64_t d3d_ctx,
    uint64_t sync_tbl,
    uint64_t cv_tbl,
    uint64_t deadline_rem_ns,
    uint32_t inhibit_sync
) {
    void *ptr = NULL;
    if (posix_memalign(&ptr, 128u, sizeof(aspf_runner_plain_ctx_t)) != 0 || ptr == NULL) {
        return 0u;
    }
    memset(ptr, 0, sizeof(aspf_runner_plain_ctx_t));
    aspf_runner_plain_ctx_t *c = (aspf_runner_plain_ctx_t *)ptr;
    atomic_init(&c->sync_close_gen, 1ULL);
    atomic_init(&c->inhibit_sync, (uint64_t)(inhibit_sync != 0u ? 1u : 0u));
    c->d3d_lo = d3d_lo;
    c->d3d_hi = d3d_hi;
    c->d3d_ctx = d3d_ctx;
    c->sync_tbl = sync_tbl;
    c->cv_tbl = cv_tbl;
    c->deadline_uptime_ns = (deadline_rem_ns != 0u) ? sat_add_u64(plain_now_ns(), deadline_rem_ns) : 0ULL;
    c->ctx_id = atomic_fetch_add_explicit(&g_plain_next_ctx_id, 1ULL, memory_order_relaxed) + 1ULL;
    const char *st = getenv("PORT_PLAIN_STATS");
    c->stats_on = (st != NULL && st[0] == '1' && st[1] == '\0') ? 1u : 0u;
    return (uint64_t)(uintptr_t)c;
}

void aspf_runner_plain_add_alias(uint64_t ctx_u64, uint64_t va, uint64_t kind) {
    if (ctx_u64 == 0u || va == 0u || kind == 0u || kind >= ASPF_PK_COUNT) {
        return;
    }
    aspf_runner_plain_ctx_t *c = (aspf_runner_plain_ctx_t *)(uintptr_t)ctx_u64;
    uint64_t cnt = atomic_load_explicit(&c->alias_count, memory_order_relaxed);
    if (cnt >= ASPF_ALIAS_MAX_FILL) {
        return;
    }
    uint64_t idx = plain_alias_hash(va);
    for (uint32_t step = 0u; step < ASPF_ALIAS_SLOTS; ++step) {
        uint64_t cur = atomic_load_explicit(&c->aliases[idx].va, memory_order_relaxed);
        if (cur == va) {
            return;
        }
        if (cur == 0u) {
            atomic_store_explicit(&c->aliases[idx].kind, kind, memory_order_relaxed);
            atomic_store_explicit(&c->aliases[idx].va, va, memory_order_release);
            atomic_store_explicit(&c->alias_count, cnt + 1ULL, memory_order_relaxed);
            return;
        }
        idx = (idx + 1ULL) & ASPF_ALIAS_MASK;
    }
}

void aspf_runner_plain_note_prio_epoch(uint64_t ctx_u64, uint64_t ep) {
    if (ctx_u64 == 0u) {
        return;
    }
    const aspf_runner_plain_ctx_t *c = (const aspf_runner_plain_ctx_t *)(uintptr_t)ctx_u64;
    tls_prio_ctx_id = c->ctx_id;
    tls_prio_epoch = ep;
}

void aspf_runner_plain_free(uint64_t ctx_u64) {
    if (ctx_u64 == 0u) {
        return;
    }
    aspf_runner_plain_ctx_t *c = (aspf_runner_plain_ctx_t *)(uintptr_t)ctx_u64;
    if (c->stats_on != 0u) {
        static const char *const names[ASPF_PK_COUNT] = {
            "none", "wfso", "wfso_ex", "rel_sem", "set_ev", "reset_ev",
            "wake_cv", "wake_all_cv", "gstpft", "sleep0", "strcmp", "strncmp",
            "strncpy", "strncpy_s", "wcscpy_s", "wcsncpy_s", "strlen",
            "memcpy", "memmove", "memset", "memcmp"
        };
        uint64_t th = 0u, tb = 0u;
        for (uint32_t i = 1u; i < ASPF_PK_COUNT; ++i) {
            th += atomic_load_explicit(&c->stat_hit[i], memory_order_relaxed);
            tb += atomic_load_explicit(&c->stat_bail[i], memory_order_relaxed);
        }
        fprintf(
            stderr,
            "[plain-stats] aliases=%llu hits=%llu bails=%llu",
            (unsigned long long)atomic_load_explicit(&c->alias_count, memory_order_relaxed),
            (unsigned long long)th,
            (unsigned long long)tb
        );
        for (uint32_t i = 1u; i < ASPF_PK_COUNT; ++i) {
            uint64_t h = atomic_load_explicit(&c->stat_hit[i], memory_order_relaxed);
            uint64_t b = atomic_load_explicit(&c->stat_bail[i], memory_order_relaxed);
            if (h != 0u || b != 0u) {
                fprintf(stderr, " %s=%llu/%llu", names[i], (unsigned long long)h, (unsigned long long)b);
            }
        }
        fprintf(
            stderr,
            " | sig_bail(multi=%llu port=%llu cache=%llu) wfso_fb=%llu/%llu\n",
            (unsigned long long)atomic_load_explicit(&c->stat_sig_bail_multi, memory_order_relaxed),
            (unsigned long long)atomic_load_explicit(&c->stat_sig_bail_port, memory_order_relaxed),
            (unsigned long long)atomic_load_explicit(&c->stat_sig_bail_cache, memory_order_relaxed),
            (unsigned long long)atomic_load_explicit(&c->stat_wfso_fb, memory_order_relaxed),
            (unsigned long long)atomic_load_explicit(&c->stat_wfso_fb_acq, memory_order_relaxed)
        );
    }
    free(c);
}
